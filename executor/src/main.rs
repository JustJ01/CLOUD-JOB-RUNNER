//! AWS Batch executor: runs one claimed Cloud Job Runner job to completion.
//!
//! Lifecycle (see the Batch job definitions in AWS_MIGRATION_GUIDE.md):
//! ```text
//! QUEUED -> atomic claim (worker) -> SubmitJob -> RUNNING
//!   -> executor authorize (this binary) -> run toolchain -> persist -> terminal
//! ```
//!
//! Container exit codes (mapped to Batch `evaluateOnExit`):
//! - `0` - a trustworthy user result was persisted (COMPLETED/FAILED/TIMEOUT).
//!   Batch must EXIT (no retry): retrying user code never helps.
//! - `2` - deterministic refusal: missing/invalid input, job not found,
//!   nonce mismatch (stale duplicate), or already terminal. Batch must EXIT.
//! - `1` - transient infrastructure failure (DB/S3/toolchain broken, runner
//!   died without JSON). Batch must RETRY (bounded by job attempts).
//!
//! Concurrency safety comes from atomic conditional updates, never from
//! check-then-act: authorization acquires an expiring random token for the
//! `(id, status='RUNNING', batch_nonce)` generation, and finalization must
//! present the same token. Concurrent duplicates return transient while the
//! lease is active; stale generations are refused.

use std::{env, time::Duration};

use cloud_job_runner_db::database_url_from_env;
use cloud_job_runner_execution as execution;
use cloud_job_runner_storage::{build_from_config, StorageConfig};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Transient infrastructure failure: Batch should retry the whole job.
const EXIT_TRANSIENT: i32 = 1;
/// Deterministic refusal: retrying cannot help, Batch must not retry.
const EXIT_REFUSED: i32 = 2;

/// Languages the executor can run. Mirrors API validation; the database has
/// no constraint, so an unexpected value is refused (exit 2), never executed.
fn is_supported_language(language: &str) -> bool {
    matches!(language, "cpp" | "rust" | "python" | "java")
}

fn is_final_batch_attempt(attempt: Option<&str>, max_attempts: Option<&str>) -> bool {
    let Some(attempt) = attempt.and_then(|value| value.parse::<u32>().ok()) else {
        return false;
    };
    let max_attempts = max_attempts
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(3)
        .max(1);
    attempt >= max_attempts
}

/// Release an executor lease before a controlled transient exit so the next
/// Batch attempt can start immediately. A hard crash is recovered when the
/// database lease expires.
async fn release_claim(db: &PgPool, job_id: Uuid, nonce: i64, token: Uuid) {
    if let Err(error) = sqlx::query(
        "UPDATE jobs SET executor_token=NULL, executor_lease_until=NULL
         WHERE id=$1 AND status='RUNNING' AND batch_nonce=$2 AND executor_token=$3",
    )
    .bind(job_id)
    .bind(nonce)
    .bind(token)
    .execute(db)
    .await
    {
        eprintln!("executor: failed to release claim for {job_id} ({error})");
    }
}

/// Finish a controlled infrastructure failure. AWS Batch exposes the current
/// one-based attempt in `AWS_BATCH_JOB_ATTEMPT`. On the configured last
/// attempt, persist a DLQ row before returning the transient exit code;
/// otherwise release the lease so the next attempt can start immediately.
async fn transient_after_claim(
    db: &PgPool,
    job_id: Uuid,
    nonce: i64,
    token: Uuid,
    message: &str,
) -> i32 {
    let attempt = env::var("AWS_BATCH_JOB_ATTEMPT").ok();
    let max_attempts = env::var("BATCH_MAX_ATTEMPTS").ok();
    if is_final_batch_attempt(attempt.as_deref(), max_attempts.as_deref()) {
        match sqlx::query(
            "UPDATE jobs SET status='FAILED', stderr=$4, completed_at=NOW(), dlq_at=NOW(),
             executor_token=NULL, executor_lease_until=NULL
             WHERE id=$1 AND status='RUNNING' AND batch_nonce=$2 AND executor_token=$3",
        )
        .bind(job_id)
        .bind(nonce)
        .bind(token)
        .bind(message)
        .execute(db)
        .await
        {
            Ok(done) if done.rows_affected() == 1 => {
                eprintln!("executor: final Batch attempt dead-lettered {job_id}");
            }
            Ok(_) => eprintln!("executor: lost final-attempt DLQ race for {job_id}"),
            Err(error) => eprintln!("executor: final-attempt DLQ failed for {job_id} ({error})"),
        }
    } else {
        release_claim(db, job_id, nonce, token).await;
    }
    EXIT_TRANSIENT
}

#[tokio::main]
async fn main() {
    std::process::exit(run().await);
}

async fn run() -> i32 {
    let job_id: Uuid = match env::var("JOB_ID").ok().and_then(|v| v.parse().ok()) {
        Some(id) => id,
        None => {
            eprintln!("executor: refusing: missing or invalid JOB_ID");
            return EXIT_REFUSED;
        }
    };
    let nonce: i64 = match env::var("BATCH_NONCE").ok().and_then(|v| v.parse().ok()) {
        Some(nonce) => nonce,
        None => {
            eprintln!("executor: refusing {job_id}: missing or invalid BATCH_NONCE");
            return EXIT_REFUSED;
        }
    };

    let db = match database_url_from_env() {
        Err(error) => {
            eprintln!("executor: invalid database configuration ({error})");
            return EXIT_TRANSIENT;
        }
        Ok(url) => match PgPool::connect(&url).await {
            Ok(db) => db,
            Err(error) => {
                eprintln!("executor: database connection failed ({error})");
                return EXIT_TRANSIENT;
            }
        },
    };

    // Authorize: exactly one executor attempt may proceed. The random token
    // is acquired with one conditional UPDATE. Concurrent duplicates see the
    // active lease and return transient (or wait on the final Batch attempt);
    // a crashed process can be replaced once its timeout-derived lease expires.
    let executor_token = Uuid::new_v4();
    let attempt = env::var("AWS_BATCH_JOB_ATTEMPT").ok();
    let max_attempts = env::var("BATCH_MAX_ATTEMPTS").ok();
    let final_attempt = is_final_batch_attempt(attempt.as_deref(), max_attempts.as_deref());
    let row = loop {
        let row = match sqlx::query(
            "UPDATE jobs
             SET started_at=COALESCE(started_at, NOW()), executor_token=$3,
                 executor_lease_until=NOW() + make_interval(secs => (timeout_seconds + 15)::double precision)
             WHERE id=$1 AND status='RUNNING' AND batch_nonce=$2
               AND (executor_token IS NULL OR executor_lease_until < NOW())
             RETURNING language, code, code_storage_key, timeout_seconds",
        )
        .bind(job_id)
        .bind(nonce)
        .bind(executor_token)
        .fetch_optional(&db)
        .await
        {
            Ok(row) => row,
            Err(error) => {
                eprintln!("executor: authorize query failed for {job_id} ({error})");
                return EXIT_TRANSIENT;
            }
        };
        if let Some(row) = row {
            break row;
        }

        // An active lease for this generation is a transient duplicate. A
        // final Batch attempt waits for it to finish/expire so a crashed
        // previous attempt cannot consume the last retry and strand the row.
        match sqlx::query(
            "SELECT status, batch_nonce,
                    COALESCE(GREATEST(EXTRACT(EPOCH FROM (executor_lease_until - NOW())), 0), 0)::float8 AS lease_wait
             FROM jobs WHERE id=$1",
        )
        .bind(job_id)
        .fetch_optional(&db)
        .await
        {
            Ok(Some(state)) => {
                let status: String = state.try_get("status").unwrap_or_default();
                let current_nonce: i64 = state.try_get("batch_nonce").unwrap_or_default();
                if status == "RUNNING" && current_nonce == nonce {
                    if final_attempt {
                        let wait: f64 = state.try_get("lease_wait").unwrap_or(1.0);
                        let wait = (wait.ceil() as u64).saturating_add(1).clamp(1, 60);
                        eprintln!("executor: final attempt waiting {wait}s for active lease on {job_id}");
                        tokio::time::sleep(Duration::from_secs(wait)).await;
                        continue;
                    }
                    eprintln!("executor: active lease for {job_id}; retrying later");
                    return EXIT_TRANSIENT;
                }
                eprintln!("executor: refusing {job_id}: status is {status} or nonce is stale");
                return EXIT_REFUSED;
            }
            Ok(None) => {
                eprintln!("executor: refusing {job_id}: job not found");
                return EXIT_REFUSED;
            }
            Err(error) => {
                eprintln!("executor: state query failed for {job_id} ({error})");
                return EXIT_TRANSIENT;
            }
        }
    };
    let language: String = match row.try_get("language") {
        Ok(language) => language,
        Err(error) => {
            eprintln!("executor: refusing {job_id}: unreadable row ({error})");
            release_claim(&db, job_id, nonce, executor_token).await;
            return EXIT_REFUSED;
        }
    };
    if !is_supported_language(&language) {
        eprintln!("executor: refusing {job_id}: unsupported language {language:?}");
        release_claim(&db, job_id, nonce, executor_token).await;
        return EXIT_REFUSED;
    }
    let code: Option<String> = row.try_get("code").unwrap_or_default();
    let code_storage_key: Option<String> = row.try_get("code_storage_key").unwrap_or_default();
    let timeout_seconds: i32 = row.try_get("timeout_seconds").unwrap_or(5);

    let storage = build_from_config(StorageConfig::from_env(), &db).await;
    let code = match code_storage_key.as_deref() {
        Some(key) => match storage.retrieve_code(job_id, Some(key)).await {
            Ok(code) => code,
            Err(error) => {
                let message = format!("Infrastructure failure: code fetch failed ({error})");
                eprintln!("executor: {message} for {job_id}");
                return transient_after_claim(&db, job_id, nonce, executor_token, &message).await;
            }
        },
        // Inline copy (NULL only for offloaded jobs, which carry a key).
        None => code.unwrap_or_default(),
    };

    let script_dir = env::var("RUNNER_SCRIPT_DIR").unwrap_or_else(|_| "/runners".to_string());
    let script = format!("{script_dir}/{language}/runner.sh");
    // Same grace as the local worker: the job's own timeout plus kill slack.
    // (Batch attempt timeouts start at 60s minimum, so the executor enforces
    // the 1-10s job timeout itself.)
    let grace = Duration::from_secs(timeout_seconds.max(1) as u64 + 2);
    let outcome = match execution::run_runner_script(&script, &code, &job_id, grace).await {
        Err(error) => {
            let message = format!("Infrastructure failure: runner spawn failed ({error})");
            eprintln!("executor: {message} for {job_id}");
            return transient_after_claim(&db, job_id, nonce, executor_token, &message).await;
        }
        Ok(execution::ScriptRun::TimedOut) => execution::ExecOutcome {
            status: "TIMEOUT",
            exit_code: None,
            stdout: String::new(),
            stderr: "Execution timed out".to_string(),
            retryable: false,
        },
        Ok(execution::ScriptRun::Finished(output)) => {
            execution::classify_runner_output(&output, &language)
        }
    };

    // A retryable outcome means the runner died without trustworthy output
    // (no JSON to persist). Don't write a fabricated result - exit transient
    // and let Batch retry the whole job (bounded by job attempts).
    if outcome.retryable {
        let message = format!("Infrastructure failure: {}", outcome.stderr);
        eprintln!("executor: no trustworthy result for {job_id}; retryable");
        return transient_after_claim(&db, job_id, nonce, executor_token, &message).await;
    }
    let execution::ExecOutcome {
        status,
        exit_code,
        stdout: stdout_text,
        stderr: stderr_text,
        ..
    } = outcome;

    // Same NULL-inline rule as the worker: offloaded payloads live in the
    // backend only, never duplicated in Postgres.
    let (stdout_key, stderr_key) = match storage
        .store_output(job_id, &stdout_text, &stderr_text)
        .await
    {
        Ok(keys) => keys,
        Err(error) => {
            eprintln!("executor: output offload failed for {job_id} ({error}); keeping inline");
            (None, None)
        }
    };
    let inline_stdout = if stdout_key.is_some() {
        None
    } else {
        Some(stdout_text)
    };
    let inline_stderr = if stderr_key.is_some() {
        None
    } else {
        Some(stderr_text)
    };

    // Finalize conditionally: a stale duplicate that lost the authorize race
    // (or a row that moved on) matches zero rows and must change nothing.
    // Terminal rows can never match (status != RUNNING), so SUCCEEDED can
    // never become FAILED and vice versa, and nothing returns to RUNNING.
    match sqlx::query(
        "UPDATE jobs SET status=$2, exit_code=$3, stdout=$4, stderr=$5, stdout_storage_key=$6, stderr_storage_key=$7, completed_at=NOW(), executor_token=NULL, executor_lease_until=NULL
         WHERE id=$1 AND status='RUNNING' AND batch_nonce=$8 AND executor_token=$9",
    )
    .bind(job_id)
    .bind(status)
    .bind(exit_code)
    .bind(inline_stdout)
    .bind(inline_stderr)
    .bind(stdout_key)
    .bind(stderr_key)
    .bind(nonce)
    .bind(executor_token)
    .execute(&db)
    .await
    {
        Err(error) => {
            eprintln!("executor: finalize failed for {job_id} ({error})");
            release_claim(&db, job_id, nonce, executor_token).await;
            EXIT_TRANSIENT
        }
        Ok(done) if done.rows_affected() == 0 => {
            eprintln!("executor: refusing {job_id}: lost finalize race (duplicate or moved on)");
            EXIT_REFUSED
        }
        Ok(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_allowlist_is_exact() {
        for language in ["cpp", "rust", "python", "java"] {
            assert!(is_supported_language(language));
        }
        for language in ["", "Python", "javascript", "cobol"] {
            assert!(!is_supported_language(language));
        }
    }

    #[test]
    fn final_attempt_defaults_to_three() {
        assert!(!is_final_batch_attempt(Some("1"), None));
        assert!(!is_final_batch_attempt(Some("2"), None));
        assert!(is_final_batch_attempt(Some("3"), None));
    }

    #[test]
    fn final_attempt_honors_config_and_rejects_bad_metadata() {
        assert!(!is_final_batch_attempt(Some("3"), Some("4")));
        assert!(is_final_batch_attempt(Some("4"), Some("4")));
        assert!(is_final_batch_attempt(Some("5"), Some("4")));
        assert!(!is_final_batch_attempt(None, Some("3")));
        assert!(!is_final_batch_attempt(Some("bad"), Some("3")));
    }
}
