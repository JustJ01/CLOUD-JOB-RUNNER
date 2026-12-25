mod sandbox;
use std::{env, sync::Arc, time::Duration, time::Instant};

use cloud_job_runner_db::{database_url_from_env, migrate};
use cloud_job_runner_queue::{build_from_config as build_queue, Queue, QueueConfig, QueueError};
use cloud_job_runner_storage::{build_from_config, Storage, StorageConfig};
use sqlx::{postgres::PgRow, FromRow, PgPool, Row};
use tokio::{process::Command, time::timeout};
use uuid::Uuid;

#[derive(Clone)]
struct Job {
    stress_spec: Option<String>,
    hidden: bool,
    input: String,
    cases: String,
    id: Uuid,
    language: String,
    code: Option<String>,
    priority: String,
    timeout_seconds: i32,
    memory_limit_mb: i32,
    retry_count: i32,
    code_storage_key: Option<String>,
    // Claim generation for Batch submission idempotency. Only read on the
    // Batch path (or tests); the allow keeps default builds warning-free.
    #[cfg_attr(not(feature = "batch"), allow(dead_code))]
    batch_nonce: i64,
}

impl<'r> FromRow<'r, PgRow> for Job {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            stress_spec: row.try_get("stress_spec")?,
            hidden: row.try_get("hidden")?,
            input: row.try_get("input_text")?,
            cases: row.try_get("cases")?,
            language: row.try_get("language")?,
            code: row.try_get("code")?,
            priority: row.try_get("priority")?,
            timeout_seconds: row.try_get("timeout_seconds")?,
            memory_limit_mb: row.try_get("memory_limit_mb")?,
            retry_count: row.try_get("retry_count")?,
            code_storage_key: row.try_get("code_storage_key")?,
            batch_nonce: row.try_get("batch_nonce")?,
        })
    }
}

#[derive(Default)]
struct Usage {
    program_us: Option<i64>,
    peak_kib: Option<i64>,
    truncated: bool,
}
struct RunResult {
    report: Option<String>,
    usage: Usage,
    oom_killed: Option<bool>,
    status: &'static str,
    exit_code: Option<i32>,
    stdout: String,
    stderr: String,
    retryable: bool,
}

/// What to do with a job after one execution attempt.
#[derive(Debug, PartialEq, Eq)]
enum JobOutcome {
    /// Infrastructure failure with retries left: requeue.
    Requeue,
    /// Infrastructure failure with no retries left: dead-letter.
    DeadLetter,
    /// User failure (or success): store the final result.
    Final,
}

/// Pure decision function so the retry/DLQ policy is unit-testable.
fn decide_outcome(retryable: bool, retry_count: i32, max_retries: i32) -> JobOutcome {
    if !retryable {
        JobOutcome::Final
    } else if retry_count < max_retries {
        JobOutcome::Requeue
    } else {
        JobOutcome::DeadLetter
    }
}

/// Fast-path a row already committed to the transactional outbox. Failure is
/// safe: either this worker's relay or the API relay will publish it later.
async fn publish_staged(db: &PgPool, queue: &Arc<dyn Queue>, priority: &str, id: Uuid) {
    match queue.enqueue(priority, id).await {
        Ok(()) => {
            if let Err(error) = sqlx::query("DELETE FROM outbox WHERE job_id=$1")
                .bind(id)
                .execute(db)
                .await
            {
                eprintln!("job {id} published but outbox cleanup failed ({error})");
            }
        }
        Err(error) => eprintln!("job {id} staged but queue publish failed ({error})"),
    }
}

/// Worker-side outbox relay. Keeping a relay in both long-running services
/// means retries and orphan recovery do not depend on the API being alive.
async fn outbox_relay(db: PgPool, queue: Arc<dyn Queue>, interval_secs: u64, age_secs: f64) {
    loop {
        tokio::time::sleep(Duration::from_secs(interval_secs.max(1))).await;
        let mut tx = match db.begin().await {
            Ok(tx) => tx,
            Err(error) => {
                eprintln!("outbox relay: begin failed ({error})");
                continue;
            }
        };
        let rows = match sqlx::query_as::<_, (Uuid, String)>(
            "SELECT job_id, priority FROM outbox WHERE created_at < NOW() - make_interval(secs => $1) ORDER BY created_at LIMIT 100 FOR UPDATE SKIP LOCKED",
        )
        .bind(age_secs.max(0.0))
        .fetch_all(&mut *tx)
        .await
        {
            Ok(rows) => rows,
            Err(error) => {
                eprintln!("outbox relay: select failed ({error})");
                continue;
            }
        };
        for (job_id, priority) in rows {
            match queue.enqueue(&priority, job_id).await {
                Ok(()) => {
                    if let Err(error) = sqlx::query("DELETE FROM outbox WHERE job_id=$1")
                        .bind(job_id)
                        .execute(&mut *tx)
                        .await
                    {
                        eprintln!("outbox relay: delete failed for {job_id} ({error})");
                    }
                }
                Err(error) => {
                    eprintln!("outbox relay: enqueue failed for {job_id} ({error})");
                }
            }
        }
        if let Err(error) = tx.commit().await {
            eprintln!("outbox relay: commit failed ({error})");
        }
    }
}

/// Offload terminal outputs, returning
/// (inline_stdout, inline_stderr, stdout_key, stderr_key).
/// Inline is NULL wherever the backend offloaded, so large payloads are
/// never duplicated in Postgres. Terminal-only: the requeue path keeps
/// `result` intact, so it must not call this.
async fn split_outputs(
    storage: &Arc<dyn Storage>,
    id: Uuid,
    result: &mut RunResult,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let (stdout_key, stderr_key) = match storage
        .store_output(id, &result.stdout, &result.stderr)
        .await
    {
        Ok(keys) => keys,
        Err(error) => {
            eprintln!("job {id} output offload failed ({error}); keeping inline");
            (None, None)
        }
    };
    let inline_stdout = if stdout_key.is_some() {
        None
    } else {
        Some(std::mem::take(&mut result.stdout))
    };
    let inline_stderr = if stderr_key.is_some() {
        None
    } else {
        Some(std::mem::take(&mut result.stderr))
    };
    (inline_stdout, inline_stderr, stdout_key, stderr_key)
}

/// Worker execution path. `Local` runs the Docker runner inline with the
/// existing retry/failure/reaper semantics. `BatchSubmit` hands the claimed
/// job to AWS Batch, which then owns execution retries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExecutionMode {
    Local,
    BatchSubmit,
}

/// Parse `EXECUTION_MODE`. Missing means `local`; anything else unknown is
/// an error so a typo can never silently pick an execution path.
fn parse_execution_mode(raw: Option<&str>) -> Result<ExecutionMode, String> {
    match raw.map(str::to_ascii_lowercase).as_deref() {
        None | Some("local") => Ok(ExecutionMode::Local),
        Some("batch-submit") => Ok(ExecutionMode::BatchSubmit),
        Some(other) => Err(format!(
            "unknown EXECUTION_MODE {other:?}; expected local|batch-submit"
        )),
    }
}

/// Batch submission parameters. All values come from the environment -
// nothing AWS-specific is hardcoded.
//
// Only *used* with `--features batch` (or tests); the allow keeps default
// builds warning-free without hiding real dead code elsewhere.
#[cfg_attr(not(feature = "batch"), allow(dead_code))]
#[derive(Debug, Clone)]
struct BatchConfig {
    job_queue: String,
    job_definition_prefix: String,
}

/// Validate the Batch environment. Both values are required; blank counts
/// as missing so `BATCH_JOB_QUEUE=` cannot slip through.
#[cfg_attr(not(feature = "batch"), allow(dead_code))]
fn validate_batch_config(queue: Option<&str>, prefix: Option<&str>) -> Result<BatchConfig, String> {
    let job_queue = queue
        .filter(|s| !s.trim().is_empty())
        .ok_or("BATCH_JOB_QUEUE is required when EXECUTION_MODE=batch-submit")?
        .to_string();
    let job_definition_prefix = prefix
        .filter(|s| !s.trim().is_empty())
        .ok_or("BATCH_JOB_DEFINITION_PREFIX is required when EXECUTION_MODE=batch-submit")?
        .to_string();
    Ok(BatchConfig {
        job_queue,
        job_definition_prefix,
    })
}

/// Batch jobName for our job. Batch names allow [a-zA-Z0-9-_] up to 128
/// chars; "job-" + 32 lowercase hex = 36 chars, always valid.
#[cfg_attr(not(feature = "batch"), allow(dead_code))]
fn batch_job_name(job_id: &Uuid) -> String {
    format!("job-{}", job_id.simple())
}

/// Per-language Batch job definition selected by prefix + language.
#[cfg_attr(not(feature = "batch"), allow(dead_code))]
fn batch_job_definition(prefix: &str, language: &str) -> String {
    format!("{prefix}-{language}")
}

/// Thin AWS Batch submitter. Exists only with `--features batch`.
#[cfg(feature = "batch")]
struct BatchSubmitter {
    client: aws_sdk_batch::Client,
    config: BatchConfig,
}

#[cfg(feature = "batch")]
impl BatchSubmitter {
    async fn from_env() -> Self {
        let config = validate_batch_config(
            env::var("BATCH_JOB_QUEUE").ok().as_deref(),
            env::var("BATCH_JOB_DEFINITION_PREFIX").ok().as_deref(),
        )
        .unwrap_or_else(|e| panic!("invalid Batch configuration: {e}"));
        let aws_config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
        Self {
            client: aws_sdk_batch::Client::new(&aws_config),
            config,
        }
    }

    /// Submit an already-claimed job. Returns the Batch job id on success.
    /// A failure leaves our row RUNNING for the reaper - it does NOT requeue
    /// inline, so Batch stays the sole owner of execution retries.
    async fn submit(&self, job: &Job) -> Result<String, String> {
        let response = self
            .client
            .submit_job()
            .job_name(batch_job_name(&job.id))
            .job_queue(&self.config.job_queue)
            .job_definition(batch_job_definition(
                &self.config.job_definition_prefix,
                &job.language,
            ))
            .parameters("JOB_ID", job.id.to_string())
            .parameters("BATCH_NONCE", job.batch_nonce.to_string())
            .send()
            .await
            .map_err(|e| e.to_string())?;
        response
            .job_id
            .filter(|id| !id.is_empty())
            .ok_or_else(|| "Batch SubmitJob returned no job id".to_string())
    }
}

/// Atomically claim a job for execution. Returns `None` when another worker
/// (or a duplicate delivery) already moved the row out of QUEUED - the
/// caller must then skip execution but still drain the message.
/// Submission recovery: a failed SubmitJob means nothing is running in
/// Batch, so reset the row to QUEUED through the outbox pattern (same as the
/// API fast path) for a later attempt. This is submission recovery, NOT an
/// execution retry - Batch still owns execution retries.
/// Only reachable from the Batch path (or tests in any build).
#[cfg_attr(not(feature = "batch"), allow(dead_code))]
async fn reset_for_resubmission(db: &PgPool, queue: &Arc<dyn Queue>, job: &Job) {
    let mut tx = match db.begin().await {
        Ok(tx) => tx,
        Err(error) => {
            eprintln!("job {} resubmit reset failed: begin ({error})", job.id);
            return;
        }
    };
    let reset = sqlx::query(
        "UPDATE jobs SET status='QUEUED', started_at=NULL WHERE id=$1 AND status='RUNNING'",
    )
    .bind(job.id)
    .execute(&mut *tx)
    .await;
    let reset = match reset {
        Ok(done) => done,
        Err(error) => {
            eprintln!("job {} resubmit reset failed: update ({error})", job.id);
            return;
        }
    };
    if reset.rows_affected() == 0 {
        eprintln!("job {} already moved on; skipping resubmission", job.id);
        return;
    }
    if let Err(error) = sqlx::query(
        "INSERT INTO outbox (job_id, priority) VALUES ($1, $2) ON CONFLICT (job_id) DO NOTHING",
    )
    .bind(job.id)
    .bind(&job.priority)
    .execute(&mut *tx)
    .await
    {
        eprintln!("job {} resubmit reset failed: outbox ({error})", job.id);
        return;
    }
    if let Err(error) = tx.commit().await {
        eprintln!("job {} resubmit reset failed: commit ({error})", job.id);
        return;
    }
    publish_staged(db, queue, &job.priority, job.id).await;
}

// One opaque identity per process. A restart is a new worker on the timeline.
fn worker_identity() -> Uuid {
    static WORKER: std::sync::OnceLock<Uuid> = std::sync::OnceLock::new();
    *WORKER.get_or_init(Uuid::new_v4)
}

async fn claim_job(db: &PgPool, id: Uuid, local: bool) -> Result<Option<Job>, sqlx::Error> {
    // Only the worker whose UPDATE matches a QUEUED row may proceed. The
    // nonce bump mints a fresh claim generation for Batch submission
    // idempotency (see batch_nonce in libs/db).
    let result = sqlx::query_as::<_, Job>(
        "UPDATE jobs SET status='RUNNING', started_at=NOW(), batch_nonce = batch_nonce + 1,local_attempt=$2,heartbeat_at=NOW(),stress_checked=0,stress_report=NULL,live_output='',worker_id=$3,oom_killed=NULL,passed_cases=0,program_us=NULL,peak_kib=NULL,output_truncated=FALSE,
         batch_submitted_at=NULL, executor_token=NULL, executor_lease_until=NULL
         WHERE id=$1 AND status='QUEUED'
                   RETURNING id,language,code,priority,timeout_seconds,memory_limit_mb,retry_count,code_storage_key,batch_nonce,input_text,cases,stress_spec,battle_id IS NOT NULL AS hidden",
    )
    .bind(id).bind(local).bind(worker_identity())
    .fetch_optional(db)
    .await?;

    Ok(result)
}

async fn handle_job(
    db: &PgPool,
    queue: &Arc<dyn Queue>,
    storage: &Arc<dyn Storage>,
    job: Job,
    max_retries: i32,
    prefix: &str,
) -> Result<(), sqlx::Error> {
    // Fetch code from the artifact backend when offloaded (S3 key present),
    // otherwise use the inline copy. A fetch failure flows through the
    // standard outcome path as a retryable infrastructure failure.
    let fetched = if job.code_storage_key.is_some() {
        storage
            .retrieve_code(job.id, job.code_storage_key.as_deref())
            .await
    } else {
        // Inline copy (NULL only for offloaded jobs, which always carry a key).
        Ok(job.code.clone().unwrap_or_default())
    };
    let started = std::time::SystemTime::now();
    let (mut result, verdicts) = match fetched {
        Ok(code) => {
            let exec_job = Job {
                code: Some(code),
                ..job.clone()
            };
            if let Some(spec) = &exec_job.stress_spec {
                (sandbox::stress(&exec_job, db, prefix, spec).await, vec![])
            } else {
                sandbox::judge(&exec_job, db, prefix).await
            }
        }
        Err(error) => (
            RunResult {
                report: None,
                usage: Usage::default(),
                oom_killed: None,
                status: "FAILED",
                exit_code: None,
                stdout: String::new(),
                stderr: format!("Storage failure: {error}"),
                retryable: true,
            },
            vec![],
        ),
    };
    // A program may echo its input on either channel. Never persist or
    // offload those channels for a hidden battle attempt.
    if job.hidden {
        result.stdout.clear();
        result.stderr.clear();
    }
    cloud_job_runner_db::trace_job(job.id, "worker", started, result.status);

    // Terminal outputs are offloaded per-arm via split_outputs (NULL inline
    // when the backend takes them); the requeue path keeps `result` intact.

    // RETRY SEMANTICS:
    // - Infrastructure failures (retryable=true): Docker errors, image pull failures
    //   These are retried up to max_retries by requeueing the job.
    //   Once retries are exhausted the job is dead-lettered (dlq_at set +
    //   pushed to the jobs:DLQ list) instead of silently staying FAILED.
    // - User failures (retryable=false): compilation errors, runtime errors, timeouts
    //   These are NOT retried - they're final application results
    //
    // This matches AWS Batch behavior: infrastructure retries are automatic,
    // but user code failures are not retried
    match decide_outcome(result.retryable, job.retry_count, max_retries) {
        JobOutcome::Requeue => {
            let mut tx = db.begin().await?;
            let updated=sqlx::query(
                "UPDATE jobs SET status='QUEUED', retry_count=retry_count+1, stderr=$2, started_at=NULL WHERE id=$1 AND status='RUNNING' AND batch_nonce=$3",
            )
            .bind(job.id)
            .bind(result.stderr).bind(job.batch_nonce)
            .execute(&mut *tx)
            .await?;
            if updated.rows_affected() == 0 {
                return Ok(());
            }
            sqlx::query(
                "INSERT INTO outbox (job_id, priority) VALUES ($1, $2) ON CONFLICT (job_id) DO UPDATE SET priority=EXCLUDED.priority, created_at=NOW()",
            )
            .bind(job.id)
            .bind(&job.priority)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            publish_staged(db, queue, &job.priority, job.id).await;
        }
        JobOutcome::DeadLetter => {
            // Retries exhausted: keep the FAILED status but record DLQ entry.
            // The DB row (dlq_at) is the source of truth; the backend DLQ
            // push is a secondary notification channel, so its failure is
            // non-fatal.
            let (inline_stdout, inline_stderr, stdout_key, stderr_key) =
                split_outputs(storage, job.id, &mut result).await;
            let updated=sqlx::query(
                "UPDATE jobs SET status='FAILED', exit_code=$2, stdout=$3, stderr=$4, completed_at=NOW(), dlq_at=NOW(), stdout_storage_key=$5, stderr_storage_key=$6 WHERE id=$1 AND status='RUNNING' AND batch_nonce=$7",
            )
            .bind(job.id)
            .bind(result.exit_code)
            .bind(inline_stdout)
            .bind(inline_stderr)
            .bind(stdout_key)
            .bind(stderr_key).bind(job.batch_nonce)
            .execute(db)
            .await?;
            if updated.rows_affected() == 0 {
                return Ok(());
            }
            if let Err(error) = queue.push_dlq(job.id).await {
                eprintln!(
                    "job {} dead-lettered in db but DLQ push failed ({error})",
                    job.id
                );
            } else {
                // Alert hook: surfaces in docker logs now, CloudWatch later.
                eprintln!(
                    "ALERT job {} dead-lettered after {} retries",
                    job.id, job.retry_count
                );
            }
        }
        JobOutcome::Final => {
            let (inline_stdout, inline_stderr, stdout_key, stderr_key) =
                split_outputs(storage, job.id, &mut result).await;
            sqlx::query("UPDATE jobs SET status=$2, exit_code=$3, stdout=$4, stderr=$5, completed_at=NOW(), stdout_storage_key=$6, stderr_storage_key=$7,verdict=$8,case_results=$9,live_output='',oom_killed=$11,program_us=$12,peak_kib=$13,output_truncated=$14,stress_report=$15 WHERE id=$1 AND status='RUNNING' AND batch_nonce=$10").bind(job.id).bind(result.status).bind(result.exit_code).bind(inline_stdout).bind(inline_stderr).bind(stdout_key).bind(stderr_key).bind(verdicts.last().copied()).bind(serde_json::to_string(&verdicts).unwrap()).bind(job.batch_nonce).bind(result.oom_killed).bind(result.usage.program_us).bind(result.usage.peak_kib).bind(result.usage.truncated).bind(result.report).execute(db).await?;
        }
    }
    Ok(())
}

// Claim loss spends the same retry budget as a runner infrastructure error.
// The job transition and replacement outbox entry commit together. A second
// worker rechecks the status and heartbeat after acquiring the row lock.
async fn run_reaper(
    db: &PgPool,
    queue: &Arc<dyn Queue>,
    stale_secs: u64,
    retries: i32,
) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;
    let rows = sqlx::query_as::<_, (Uuid, String, bool)>(
        "UPDATE jobs SET
            status=CASE WHEN retry_count < $2 THEN 'QUEUED' ELSE 'FAILED' END,
            retry_count=CASE WHEN retry_count < $2 THEN retry_count+1 ELSE retry_count END,
            started_at=CASE WHEN retry_count < $2 THEN NULL ELSE started_at END,
            completed_at=CASE WHEN retry_count < $2 THEN NULL ELSE NOW() END,
            dlq_at=CASE WHEN retry_count < $2 THEN NULL ELSE NOW() END,
            stderr='Worker heartbeat expired', live_output='', heartbeat_at=NULL
         WHERE status='RUNNING' AND local_attempt AND
           COALESCE(heartbeat_at,started_at) < NOW() - make_interval(secs => $1)
         RETURNING id, priority, dlq_at IS NOT NULL",
    )
    .bind(stale_secs as f64)
    .bind(retries)
    .fetch_all(&mut *tx)
    .await?;
    for (id, priority, dead) in &rows {
        if *dead {
            sqlx::query("DELETE FROM outbox WHERE job_id=$1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query(
                "INSERT INTO outbox (job_id,priority) VALUES ($1,$2)
                 ON CONFLICT (job_id) DO UPDATE SET priority=EXCLUDED.priority, created_at=NOW()",
            )
            .bind(id)
            .bind(priority)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    for (id, priority, dead) in rows {
        if dead {
            if let Err(error) = queue.push_dlq(id).await {
                eprintln!("Dead-lettered stale job {id} in database, notification failed: {error}");
            }
        } else {
            publish_staged(db, queue, &priority, id).await;
        }
    }
    Ok(())
}

// A long judge or stress run can be healthy well past the stale window.
// Tie renewal to the actual future, including its generation and status.
async fn renew_claim(db: &PgPool, id: Uuid, nonce: i64, stale_secs: u64) {
    loop {
        tokio::time::sleep(Duration::from_millis(
            (stale_secs * 1000 / 3).clamp(200, 3000),
        ))
        .await;
        if let Err(err)=sqlx::query("UPDATE jobs SET heartbeat_at=NOW() WHERE id=$1 AND batch_nonce=$2 AND status='RUNNING'")
            .bind(id).bind(nonce).execute(db).await {
            eprintln!("Failed to renew job {id}: {err}");
        }
    }
}

/// One-shot boot sweep (batch-submit mode only): rescue claims that never
/// reached Batch (crash between claim and SubmitJob). Rows already submitted
/// (batch_submitted_at set) are Batch's property and are never touched:
/// resetting one would launch a duplicate execution. Assumes a single
/// submitter (see docker-compose: exactly one worker).
async fn sweep_unsubmitted(db: &PgPool, queue: &Arc<dyn Queue>, stale_secs: u64) {
    let mut tx = match db.begin().await {
        Ok(tx) => tx,
        Err(error) => {
            eprintln!("batch boot sweep begin failed ({error})");
            return;
        }
    };
    let rows = match sqlx::query(
        "UPDATE jobs SET status='QUEUED', started_at=NULL
         WHERE status='RUNNING' AND batch_submitted_at IS NULL
           AND started_at < NOW() - make_interval(secs => $1)
         RETURNING id, priority",
    )
    .bind(stale_secs as f64)
    .fetch_all(&mut *tx)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            eprintln!("batch boot sweep failed ({error})");
            return;
        }
    };
    let mut rescued = Vec::with_capacity(rows.len());
    for row in rows {
        let (id, priority): (Uuid, String) = match (row.try_get("id"), row.try_get("priority")) {
            (Ok(id), Ok(priority)) => (id, priority),
            _ => {
                eprintln!("batch boot sweep: skipping row with unexpected shape");
                continue;
            }
        };
        if let Err(error) = sqlx::query(
            "INSERT INTO outbox (job_id, priority) VALUES ($1, $2) ON CONFLICT (job_id) DO UPDATE SET priority=EXCLUDED.priority, created_at=NOW()",
        )
        .bind(id)
        .bind(&priority)
        .execute(&mut *tx)
        .await
        {
            eprintln!("batch boot sweep: failed to stage {id} ({error})");
            return;
        }
        rescued.push((id, priority));
    }
    if let Err(error) = tx.commit().await {
        eprintln!("batch boot sweep commit failed ({error})");
        return;
    }
    for (id, priority) in rescued {
        publish_staged(db, queue, &priority, id).await;
        eprintln!("batch boot sweep: rescued unsubmitted job {id} back to QUEUED");
    }
}

#[tokio::main]
async fn main() {
    let db = PgPool::connect(&database_url_from_env().expect("database configuration is required"))
        .await
        .expect("database connection failed");
    migrate(&db).await.expect("database migration failed");
    let prefix = env::var("RUNNER_PREFIX").unwrap_or_else(|_| "cloud-job-runner-".into());
    let retries = env::var("MAX_RETRIES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let queue = build_queue(&QueueConfig::from_env()).await;
    let storage = build_from_config(StorageConfig::from_env(), &db).await;
    let outbox_interval: u64 = env::var("OUTBOX_RELAY_INTERVAL_SECONDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);
    let outbox_age: f64 = env::var("OUTBOX_RELAY_AGE_SECONDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10.0);
    tokio::spawn(outbox_relay(
        db.clone(),
        queue.clone(),
        outbox_interval,
        outbox_age,
    ));
    let mode = parse_execution_mode(env::var("EXECUTION_MODE").ok().as_deref())
        .unwrap_or_else(|error| panic!("{error}"));
    // Fail fast: batch-submit without the feature (or a valid config) can
    // never work, and must never silently fall back to local execution.
    #[cfg(not(feature = "batch"))]
    if mode == ExecutionMode::BatchSubmit {
        panic!("EXECUTION_MODE=batch-submit requires building with --features batch");
    }
    #[cfg(feature = "batch")]
    let batch = if mode == ExecutionMode::BatchSubmit {
        Some(BatchSubmitter::from_env().await)
    } else {
        None
    };
    eprintln!("worker starting in {mode:?} mode");
    let reaper_stale_secs = env::var("REAPER_STALE_SECONDS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(60)
        .clamp(1, 86400);
    // DLQ retention janitor. FAILED jobs parked in the DLQ older than
    // DLQ_RETENTION_DAYS are purged (0 = disabled). Runs at most once per
    // DLQ_PURGE_INTERVAL_SECONDS - it is a slow janitor, not policy.
    let dlq_retention_days: u64 = env::var("DLQ_RETENTION_DAYS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);
    let dlq_purge_interval: u64 = env::var("DLQ_PURGE_INTERVAL_SECONDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3600);
    let mut last_purge: Option<Instant> = None;
    let mut reaper_warned = false;
    if mode == ExecutionMode::Local {
        sandbox::init(&prefix).await;
    }
    match queue.recover_unacknowledged().await {
        Ok(0) => {}
        Ok(count) => eprintln!("queue recovery: restored {count} unacknowledged job(s)"),
        Err(error) => eprintln!("queue recovery failed ({error}); continuing with normal polling"),
    }
    if mode == ExecutionMode::BatchSubmit {
        sweep_unsubmitted(&db, &queue, reaper_stale_secs).await;
    }
    loop {
        // The orphan reaper is a local-mode mechanism: Batch jobs
        // legitimately sit in RUNNING for minutes, and yanking one back to
        // QUEUED would double-execute it. Batch mode relies on the boot
        // sweep above plus Batch's own retries instead.
        if mode == ExecutionMode::Local {
            if let Err(err) = run_reaper(&db, &queue, reaper_stale_secs, retries).await {
                eprintln!("Reaper failed: {err}");
            }
        } else if !reaper_warned {
            eprintln!("reaper disabled in batch-submit mode; Batch owns execution");
            reaper_warned = true;
        }
        // Retention sweep (see env knobs above). Scoped to DLQ rows only -
        // user FAILED / COMPLETED history is a separate concern.
        let purge_due = last_purge
            .map(|t| t.elapsed() >= Duration::from_secs(dlq_purge_interval))
            .unwrap_or(true);
        if dlq_retention_days > 0 && purge_due {
            last_purge = Some(Instant::now());
            match sqlx::query(
                "DELETE FROM jobs WHERE status='FAILED' AND dlq_at IS NOT NULL AND dlq_at < NOW() - make_interval(secs => $1)",
            )
            .bind(dlq_retention_days as f64 * 86400.0)
            .execute(&db)
            .await
            {
                Ok(done) => {
                    if done.rows_affected() > 0 {
                        eprintln!(
                            "dlq purge: removed {} expired job(s)",
                            done.rows_affected()
                        );
                    }
                }
                Err(error) => eprintln!("dlq purge failed ({error})"),
            }
        }
        // Never panic on transient queue errors (e.g. startup race while
        // the backend is still becoming healthy). Back off and retry instead
        // so a single blip doesn't kill the worker.
        let next = match queue.dequeue(5).await {
            Ok(next) => next,
            Err(QueueError::InvalidJobId(raw)) => {
                eprintln!("discarding invalid job id {raw}");
                continue;
            }
            Err(error) => {
                eprintln!("queue dequeue failed ({error}); retrying in 5s");
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };
        let Some(queued) = next else {
            continue;
        };
        // Claim BEFORE acknowledging: a crash between ack and claim would
        // strand a QUEUED row with no message (the reaper only covers
        // RUNNING). On claim-DB-error we deliberately skip the ack so SQS
        // redelivers; Redis pops destructively, so that residual remains.
        let claimed = match claim_job(&db, queued.job_id, mode == ExecutionMode::Local).await {
            Err(error) => {
                eprintln!(
                    "claim query failed for {} ({error}); leaving message for redelivery",
                    queued.job_id
                );
                continue;
            }
            Ok(claimed) => claimed,
        };
        // Drain the message in both remaining cases: claimed jobs proceed,
        // duplicates (already RUNNING/COMPLETED/CANCELLED) are just dropped.
        if let Err(error) = queue.acknowledge(&queued).await {
            eprintln!(
                "acknowledge failed for {} ({error}); continuing anyway",
                queued.job_id
            );
        }
        let Some(job) = claimed else {
            continue;
        };
        match mode {
            ExecutionMode::Local => {
                let (id, nonce) = (job.id, job.batch_nonce);
                let result = tokio::select! {
                    res=handle_job(&db,&queue,&storage,job,retries,&prefix)=>res,
                    _=renew_claim(&db,id,nonce,reaper_stale_secs)=>unreachable!(),
                };
                if let Err(error) = result {
                    eprintln!("job {} failed: {error}", queued.job_id);
                }
            }
            ExecutionMode::BatchSubmit => {
                #[cfg(feature = "batch")]
                {
                    match batch.as_ref() {
                        Some(submitter) => match submitter.submit(&job).await {
                            Ok(batch_id) => {
                                eprintln!("job {} submitted to Batch as {batch_id}", job.id);
                                // Mark submitted so the boot sweep below can
                                // tell "Batch owns it" from "never submitted".
                                if let Err(error) = sqlx::query(
                                    "UPDATE jobs SET batch_submitted_at=NOW() WHERE id=$1 AND status='RUNNING' AND batch_nonce=$2",
                                )
                                .bind(job.id)
                                .bind(job.batch_nonce)
                                .execute(&db)
                                .await
                                {
                                    eprintln!(
                                        "job {} submitted but submitted_at update failed ({error})",
                                        job.id
                                    );
                                }
                            }
                            Err(error) => {
                                reset_for_resubmission(&db, &queue, &job).await;
                                eprintln!("job {} SubmitJob failed ({error})", job.id);
                            }
                        },
                        None => eprintln!(
                            "job {} needs Batch submit but no submitter is configured; leaving RUNNING",
                            job.id
                        ),
                    }
                }
                #[cfg(not(feature = "batch"))]
                {
                    eprintln!(
                        "job {} needs Batch submit but this build lacks --features batch; leaving RUNNING",
                        job.id
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_failure_is_final_even_with_retries_left() {
        assert_eq!(decide_outcome(false, 0, 2), JobOutcome::Final);
    }

    #[test]
    fn infra_failure_requeues_while_retries_remain() {
        assert_eq!(decide_outcome(true, 0, 2), JobOutcome::Requeue);
        assert_eq!(decide_outcome(true, 1, 2), JobOutcome::Requeue);
    }

    #[test]
    fn infra_failure_dead_letters_once_retries_exhausted() {
        assert_eq!(decide_outcome(true, 2, 2), JobOutcome::DeadLetter);
        assert_eq!(decide_outcome(true, 5, 2), JobOutcome::DeadLetter);
    }

    #[test]
    fn zero_max_retries_dead_letters_immediately() {
        assert_eq!(decide_outcome(true, 0, 0), JobOutcome::DeadLetter);
    }

    #[test]
    fn execution_mode_defaults_to_local() {
        assert_eq!(parse_execution_mode(None), Ok(ExecutionMode::Local));
        assert_eq!(
            parse_execution_mode(Some("local")),
            Ok(ExecutionMode::Local)
        );
        assert_eq!(
            parse_execution_mode(Some("LOCAL")),
            Ok(ExecutionMode::Local)
        );
    }

    #[test]
    fn execution_mode_selects_batch_submit() {
        assert_eq!(
            parse_execution_mode(Some("batch-submit")),
            Ok(ExecutionMode::BatchSubmit)
        );
        assert_eq!(
            parse_execution_mode(Some("BATCH-SUBMIT")),
            Ok(ExecutionMode::BatchSubmit)
        );
    }

    #[test]
    fn execution_mode_rejects_unknown() {
        for raw in ["", "ec2", "batch", "lambda", "sqs", "redis"] {
            let error = parse_execution_mode(Some(raw)).expect_err("must reject");
            assert!(
                error.contains("local|batch-submit"),
                "unhelpful error for {raw:?}: {error}"
            );
        }
    }

    #[test]
    fn batch_job_name_is_valid() {
        let id: Uuid = "550e8400-e29b-41d4-a716-446655440000".parse().unwrap();
        let name = batch_job_name(&id);
        assert_eq!(name, "job-550e8400e29b41d4a716446655440000");
        assert!(name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    }

    #[test]
    fn batch_job_definition_namespaces_language() {
        assert_eq!(
            batch_job_definition("cloud-job-runner", "python"),
            "cloud-job-runner-python"
        );
    }

    #[test]
    fn batch_config_validation() {
        assert!(validate_batch_config(None, None).is_err());
        assert!(validate_batch_config(Some("q"), None).is_err());
        assert!(validate_batch_config(None, Some("p")).is_err());
        assert!(validate_batch_config(Some(""), Some("p")).is_err());
        assert!(validate_batch_config(Some("q"), Some("  ")).is_err());
        let config = validate_batch_config(Some("my-queue"), Some("my-prefix")).expect("valid");
        assert_eq!(config.job_queue, "my-queue");
        assert_eq!(config.job_definition_prefix, "my-prefix");
    }
}
