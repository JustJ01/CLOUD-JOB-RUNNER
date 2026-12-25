mod sandbox;
use std::{env, time::Duration, time::Instant};

use cloud_job_runner_db::{database_url_from_env, migrate};
use cloud_job_runner_queue::{QueueError, RedisQueue};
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
    claim_generation: i64,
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
            claim_generation: row.try_get("claim_generation")?,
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
async fn publish_staged(db: &PgPool, queue: &RedisQueue, priority: &str, id: Uuid) {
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
async fn outbox_relay(db: PgPool, queue: RedisQueue, interval_secs: u64, age_secs: f64) {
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

// One opaque identity per process. A restart is a new worker on the timeline.
fn worker_identity() -> Uuid {
    static WORKER: std::sync::OnceLock<Uuid> = std::sync::OnceLock::new();
    *WORKER.get_or_init(Uuid::new_v4)
}

async fn claim_job(db: &PgPool, id: Uuid) -> Result<Option<Job>, sqlx::Error> {
    // Each successful claim fences off delayed writes from previous attempts.
    let result = sqlx::query_as::<_, Job>(
        "UPDATE jobs SET status='RUNNING', started_at=NOW(), claim_generation = claim_generation + 1,heartbeat_at=NOW(),stress_checked=0,stress_report=NULL,live_output='',worker_id=$2,oom_killed=NULL,passed_cases=0,program_us=NULL,peak_kib=NULL,output_truncated=FALSE
         WHERE id=$1 AND status='QUEUED'
                   RETURNING id,language,code,priority,timeout_seconds,memory_limit_mb,retry_count,claim_generation,input_text,cases,stress_spec,battle_id IS NOT NULL AS hidden",
    )
    .bind(id).bind(worker_identity())
    .fetch_optional(db)
    .await?;

    Ok(result)
}

async fn handle_job(
    db: &PgPool,
    queue: &RedisQueue,
    job: Job,
    max_retries: i32,
    prefix: &str,
) -> Result<(), sqlx::Error> {
    let started = std::time::SystemTime::now();
    let (mut result, verdicts) = if job.code.is_none() {
        // Older databases can have rows without a locally stored submission.
        (
            RunResult {
                report: None,
                usage: Usage::default(),
                oom_killed: None,
                status: "FAILED",
                exit_code: None,
                stdout: String::new(),
                stderr: "Source code is unavailable for this job".into(),
                retryable: false,
            },
            vec![],
        )
    } else if let Some(spec) = &job.stress_spec {
        (sandbox::stress(&job, db, prefix, spec).await, vec![])
    } else {
        sandbox::judge(&job, db, prefix).await
    };
    // A program may echo its input on either channel. Never persist
    // those channels for a hidden battle attempt.
    if job.hidden {
        result.stdout.clear();
        result.stderr.clear();
    }
    cloud_job_runner_db::trace_job(job.id, "worker", started, result.status);

    match decide_outcome(result.retryable, job.retry_count, max_retries) {
        JobOutcome::Requeue => {
            let mut tx = db.begin().await?;
            let updated=sqlx::query(
                "UPDATE jobs SET status='QUEUED', retry_count=retry_count+1, stderr=$2, started_at=NULL WHERE id=$1 AND status='RUNNING' AND claim_generation=$3",
            )
            .bind(job.id)
            .bind(result.stderr).bind(job.claim_generation)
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
            let updated=sqlx::query(
                "UPDATE jobs SET status='FAILED', exit_code=$2, stdout=$3, stderr=$4, completed_at=NOW(), dlq_at=NOW() WHERE id=$1 AND status='RUNNING' AND claim_generation=$5",
            )
            .bind(job.id)
            .bind(result.exit_code)
            .bind(result.stdout)
            .bind(result.stderr)
            .bind(job.claim_generation)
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
                eprintln!(
                    "ALERT job {} dead-lettered after {} retries",
                    job.id, job.retry_count
                );
            }
        }
        JobOutcome::Final => {
            sqlx::query("UPDATE jobs SET status=$2, exit_code=$3, stdout=$4, stderr=$5, completed_at=NOW(),
                verdict=$6,case_results=$7,live_output='',oom_killed=$9,program_us=$10,peak_kib=$11,
                output_truncated=$12,stress_report=$13 WHERE id=$1 AND status='RUNNING' AND claim_generation=$8")
                .bind(job.id).bind(result.status).bind(result.exit_code).bind(result.stdout).bind(result.stderr)
                .bind(verdicts.last().copied()).bind(serde_json::to_string(&verdicts).unwrap())
                .bind(job.claim_generation).bind(result.oom_killed).bind(result.usage.program_us)
                .bind(result.usage.peak_kib).bind(result.usage.truncated).bind(result.report).execute(db).await?;
        }
    }
    Ok(())
}

// Claim loss spends the same retry budget as a runner infrastructure error.
// The job transition and replacement outbox entry commit together. A second
// worker rechecks the status and heartbeat after acquiring the row lock.
async fn run_reaper(
    db: &PgPool,
    queue: &RedisQueue,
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
         WHERE status='RUNNING' AND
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
async fn renew_claim(db: &PgPool, id: Uuid, generation: i64, stale_secs: u64) {
    loop {
        tokio::time::sleep(Duration::from_millis(
            (stale_secs * 1000 / 3).clamp(200, 3000),
        ))
        .await;
        if let Err(err)=sqlx::query("UPDATE jobs SET heartbeat_at=NOW() WHERE id=$1 AND claim_generation=$2 AND status='RUNNING'")
            .bind(id).bind(generation).execute(db).await {
            eprintln!("Failed to renew job {id}: {err}");
        }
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
    let queue = RedisQueue::from_env();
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
    eprintln!("worker starting with Docker runners");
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
    sandbox::init(&prefix).await;
    match queue.recover_unacknowledged().await {
        Ok(0) => {}
        Ok(count) => eprintln!("queue recovery: restored {count} unacknowledged job(s)"),
        Err(error) => eprintln!("queue recovery failed ({error}); continuing with normal polling"),
    }
    loop {
        if let Err(err) = run_reaper(&db, &queue, reaper_stale_secs, retries).await {
            eprintln!("Reaper failed: {err}");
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
        // RUNNING). Leave the message on the processing list if the claim
        // fails, so it can be recovered when a worker starts.
        let claimed = match claim_job(&db, queued.job_id).await {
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
        let (id, generation) = (job.id, job.claim_generation);
        let result = tokio::select! {
            res=handle_job(&db,&queue,job,retries,&prefix)=>res,
            _=renew_claim(&db,id,generation,reaper_stale_secs)=>unreachable!(),
        };
        if let Err(error) = result {
            eprintln!("job {} failed: {error}", queued.job_id);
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
}
