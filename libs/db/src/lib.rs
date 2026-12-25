//! Shared database schema for the API and worker.
//!
//! Single source of truth for migrations. Both binaries call [`migrate`]
//! at startup; every step is idempotent (`IF NOT EXISTS`, or a harmless
//! no-op like `DROP NOT NULL` on an already-nullable column), so old and
//! new binaries can run against the same database during deploys.

use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};

/// Resolve the PostgreSQL URL. Local deployments can continue to provide a
/// single `DATABASE_URL`; ECS/Batch inject the password from Secrets Manager
/// and provide the remaining connection fields separately.
pub fn database_url_from_env() -> Result<String, String> {
    if let Ok(url) = std::env::var("DATABASE_URL") {
        if !url.trim().is_empty() {
            return Ok(url);
        }
    }
    let required = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("{name} is required when DATABASE_URL is not set"))
    };
    let host = required("DATABASE_HOST")?;
    let name = required("DATABASE_NAME")?;
    let user = required("DATABASE_USER")?;
    let password = required("DATABASE_PASSWORD")?;
    let port = std::env::var("DATABASE_PORT").unwrap_or_else(|_| "5432".to_string());
    Ok(database_url(&host, &port, &name, &user, &password))
}

pub fn database_url(host: &str, port: &str, name: &str, user: &str, password: &str) -> String {
    let encode = |value: &str| utf8_percent_encode(value, NON_ALPHANUMERIC).to_string();
    format!(
        "postgresql://{}:{}@{}:{}/{}",
        encode(user),
        encode(password),
        host,
        port,
        encode(name)
    )
}

/// Ordered migration steps. Plain strings so tests can assert on them
/// without a live database.
pub fn migration_steps() -> Vec<&'static str> {
    vec![
        // Base table. Payload columns are nullable: when an artifact lives
        // in a backend (S3), the inline column stores NULL instead of a
        // duplicate copy (see Phase 1 / libs/storage).
        "CREATE TABLE IF NOT EXISTS jobs (id UUID PRIMARY KEY, status VARCHAR(16) NOT NULL, language VARCHAR(16) NOT NULL, code TEXT, priority VARCHAR(8) NOT NULL, timeout_seconds INTEGER NOT NULL, memory_limit_mb INTEGER NOT NULL, retry_count INTEGER NOT NULL DEFAULT 0, exit_code INTEGER, stdout TEXT, stderr TEXT, created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(), started_at TIMESTAMPTZ, completed_at TIMESTAMPTZ)",
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS dlq_at TIMESTAMPTZ",
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS code_storage_key TEXT",
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS stdout_storage_key TEXT",
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS stderr_storage_key TEXT",
        // Pre-nullability databases declared `code TEXT NOT NULL`.
        "ALTER TABLE jobs ALTER COLUMN code DROP NOT NULL",
        // Claim generations for Batch submission idempotency: the worker
        // bumps batch_nonce on every claim and passes it to Batch. The
        // executor combines this generation with the token/lease columns
        // below to serialize concurrent duplicate submissions.
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS batch_nonce BIGINT NOT NULL DEFAULT 0",
        // Set when a SubmitJob succeeds. Lets a boot sweep tell
        // "claimed but never submitted" (safe to rescue) apart from
        // "submitted, Batch owns it" (must not touch).
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS batch_submitted_at TIMESTAMPTZ",
        // Batch executor lease. The token makes authorization an atomic
        // compare-and-set; the lease lets a later Batch attempt recover if
        // an executor process dies without releasing its claim.
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS executor_token UUID",
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS executor_lease_until TIMESTAMPTZ",
        // Transactional outbox for the create path: job row + outbox row
        // commit atomically, so a queue-enqueue failure can never strand a
        // QUEUED job. A relay publishes unsent rows and deletes them after
        // a successful enqueue (re-publishes collapse via the atomic claim).
        "CREATE TABLE IF NOT EXISTS outbox (job_id UUID PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE, priority VARCHAR(8) NOT NULL, created_at TIMESTAMPTZ NOT NULL DEFAULT NOW())",
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS owner TEXT NOT NULL DEFAULT 'legacy', ADD COLUMN IF NOT EXISTS request_key TEXT, ADD COLUMN IF NOT EXISTS request_hash BYTEA, ADD COLUMN IF NOT EXISTS input_text TEXT NOT NULL DEFAULT '', ADD COLUMN IF NOT EXISTS cases TEXT NOT NULL DEFAULT '[]', ADD COLUMN IF NOT EXISTS verdict TEXT, ADD COLUMN IF NOT EXISTS case_results TEXT, ADD COLUMN IF NOT EXISTS live_output TEXT NOT NULL DEFAULT '', ADD COLUMN IF NOT EXISTS local_attempt BOOLEAN NOT NULL DEFAULT false",
        "CREATE UNIQUE INDEX IF NOT EXISTS jobs_user_request ON jobs(owner,request_key) WHERE request_key IS NOT NULL",
        "CREATE TABLE IF NOT EXISTS battle_rooms (
            id UUID PRIMARY KEY, host TEXT NOT NULL, guest TEXT, winner TEXT,
            created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(), CHECK (host <> guest))",
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS battle_id UUID REFERENCES battle_rooms(id),
             ADD COLUMN IF NOT EXISTS passed_cases INT NOT NULL DEFAULT 0,
             ADD COLUMN IF NOT EXISTS program_us BIGINT,
             ADD COLUMN IF NOT EXISTS peak_kib BIGINT,
             ADD COLUMN IF NOT EXISTS output_truncated BOOLEAN NOT NULL DEFAULT FALSE",
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS heartbeat_at TIMESTAMPTZ,
            ADD COLUMN IF NOT EXISTS stress_spec TEXT,
            ADD COLUMN IF NOT EXISTS stress_checked INT NOT NULL DEFAULT 0,
            ADD COLUMN IF NOT EXISTS stress_report TEXT",
        "ALTER TABLE battle_rooms ADD COLUMN IF NOT EXISTS problem TEXT NOT NULL DEFAULT 'peak',
            ADD COLUMN IF NOT EXISTS hidden_cases TEXT",
        "CREATE INDEX IF NOT EXISTS battle_attempts ON jobs(battle_id,owner,created_at DESC) WHERE battle_id IS NOT NULL",
        "CREATE OR REPLACE FUNCTION award_battle() RETURNS TRIGGER LANGUAGE plpgsql AS $$
         BEGIN
            UPDATE battle_rooms SET winner=NEW.owner
              WHERE id=NEW.battle_id AND winner IS NULL AND NEW.owner IN (host,guest);
            RETURN NEW;
         END $$",
        "CREATE OR REPLACE TRIGGER cjr_award AFTER UPDATE OF status ON jobs FOR EACH ROW
          WHEN (NEW.battle_id IS NOT NULL AND NEW.status='COMPLETED' AND NEW.verdict='Accepted')
          EXECUTE FUNCTION award_battle()",
        "CREATE INDEX IF NOT EXISTS jobs_user_history ON jobs(owner,created_at DESC,id DESC)",
        "CREATE INDEX IF NOT EXISTS jobs_user_active ON jobs(owner,status) WHERE status IN ('QUEUED','SCHEDULED','RUNNING')",
        "CREATE TABLE IF NOT EXISTS quota_fallback(bucket TEXT PRIMARY KEY, minute BIGINT NOT NULL, used BIGINT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS deliveries(job_id UUID REFERENCES jobs(id) ON DELETE CASCADE, generation BIGINT NOT NULL, outcome TEXT NOT NULL, tries INTEGER NOT NULL DEFAULT 0, next_try TIMESTAMPTZ NOT NULL DEFAULT now(), delivered_at TIMESTAMPTZ, PRIMARY KEY(job_id,generation))",
        "CREATE OR REPLACE FUNCTION queue_completion() RETURNS TRIGGER LANGUAGE plpgsql AS $$ BEGIN IF NEW.status IN ('COMPLETED','TIMEOUT','FAILED','CANCELLED') AND NEW.status<>OLD.status THEN INSERT INTO deliveries(job_id,generation,outcome) VALUES(NEW.id,NEW.batch_nonce,NEW.status) ON CONFLICT DO NOTHING; END IF; RETURN NEW; END $$",
        "CREATE OR REPLACE TRIGGER cjr_complete AFTER UPDATE OF status ON jobs FOR EACH ROW EXECUTE FUNCTION queue_completion()",
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS worker_id UUID, ADD COLUMN IF NOT EXISTS oom_killed BOOLEAN",
        "CREATE TABLE IF NOT EXISTS job_attempts (
            job_id UUID NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
            generation BIGINT NOT NULL, worker_id UUID NOT NULL,
            started_at TIMESTAMPTZ NOT NULL, ended_at TIMESTAMPTZ,
            outcome TEXT NOT NULL DEFAULT 'RUNNING', PRIMARY KEY(job_id,generation))",
        "CREATE INDEX IF NOT EXISTS attempts_time ON job_attempts(started_at DESC)",
        "CREATE OR REPLACE FUNCTION record_attempt() RETURNS TRIGGER LANGUAGE plpgsql AS $$
         BEGIN
           IF NEW.status='RUNNING' AND OLD.status='QUEUED' AND NEW.local_attempt AND NEW.worker_id IS NOT NULL THEN
             INSERT INTO job_attempts(job_id,generation,worker_id,started_at)
             VALUES(NEW.id,NEW.batch_nonce,NEW.worker_id,NEW.started_at);
           ELSIF OLD.status='RUNNING' AND NEW.status<>'RUNNING' THEN
             UPDATE job_attempts SET ended_at=COALESCE(NEW.completed_at,clock_timestamp()),
               outcome=CASE WHEN NEW.status='QUEUED' AND NEW.stderr='Worker heartbeat expired' THEN 'RECOVERED'
                            WHEN NEW.status='QUEUED' THEN 'RETRY' ELSE NEW.status END
               WHERE job_id=NEW.id AND generation=OLD.batch_nonce AND ended_at IS NULL;
           END IF;
           RETURN NEW;
         END $$",
        "CREATE OR REPLACE TRIGGER cjr_attempt AFTER UPDATE OF status ON jobs
           FOR EACH ROW EXECUTE FUNCTION record_attempt()",
        // Operational queries used on every poll/sweep should not degrade to
        // full table scans as job history grows.
        "CREATE INDEX IF NOT EXISTS jobs_status_created_idx ON jobs (status, created_at DESC)",
        "CREATE INDEX IF NOT EXISTS jobs_running_started_idx ON jobs (started_at) WHERE status = 'RUNNING'",
        "CREATE INDEX IF NOT EXISTS jobs_dlq_at_idx ON jobs (dlq_at DESC) WHERE dlq_at IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS outbox_created_idx ON outbox (created_at)",
    ]
}

/// Apply [`migration_steps`] in order.
pub async fn migrate(db: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    // API and worker often start together. Serialize the idempotent DDL so
    // two fresh processes cannot race PostgreSQL's system catalogs.
    const MIGRATION_LOCK_ID: i64 = 0x434A_5255_4E4E_4552;
    let mut tx = db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(MIGRATION_LOCK_ID)
        .execute(&mut *tx)
        .await?;
    for step in migration_steps() {
        sqlx::query(step).execute(&mut *tx).await?;
    }
    tx.commit().await
}

/// Export an OpenTelemetry OTLP/HTTP JSON span without requiring a collector
/// during local development. A job UUID carries trace context across retries.
pub fn trace_job(
    id: uuid::Uuid,
    service: &'static str,
    start: std::time::SystemTime,
    status: &str,
) {
    use serde_json::json;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    let Ok(endpoint) = std::env::var("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT") else {
        return;
    };
    if endpoint.is_empty() {
        return;
    }
    let nanos = |t: SystemTime| {
        t.duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .to_string()
    };
    let trace = id.simple().to_string();
    let mut span = json!({"traceId":trace,"name":"POST /jobs","kind":2,"spanId":&trace[..16],"startTimeUnixNano":nanos(start),"endTimeUnixNano":nanos(SystemTime::now()),
       "attributes":[{"key":"job.id","value":{"stringValue":id.to_string()}},{"key":"job.status","value":{"stringValue":status}}]});
    if service == "worker" {
        span["parentSpanId"] = json!(&trace[..16]);
        span["spanId"] = json!(&uuid::Uuid::new_v4().simple().to_string()[..16]);
        span["name"] = json!("execute job");
        span["kind"] = json!(5);
    }
    let body = json!({"resourceSpans":[{"resource":{"attributes":[{"key":"service.name","value":{"stringValue":format!("cjr-{service}")}}]},"scopeSpans":[{"scope":{"name":"cjr"},"spans":[span]}]}]});
    tokio::spawn(async move {
        static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
        let client = CLIENT.get_or_init(reqwest::Client::new);
        if !matches!(client.post(endpoint).timeout(Duration::from_secs(3)).json(&body).send().await,Ok(r) if r.status().is_success())
        {
            eprintln!("span export failed for {id}")
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_table_declares_nullable_payloads() {
        let create = migration_steps()[0];
        assert!(create.contains("code TEXT,"));
        assert!(create.contains("stdout TEXT,"));
        assert!(!create.contains("code TEXT NOT NULL"));
    }

    #[test]
    fn additive_steps_are_idempotent() {
        // Every ADD COLUMN must carry IF NOT EXISTS so restarts and
        // mixed-version deploys never fail.
        for step in migration_steps().iter().skip(1).take(4) {
            assert!(step.contains("IF NOT EXISTS"), "not idempotent: {step}");
        }
    }

    #[test]
    fn every_known_column_is_covered() {
        let joined = migration_steps().join(" ");
        for column in [
            "dlq_at",
            "code_storage_key",
            "stdout_storage_key",
            "stderr_storage_key",
        ] {
            assert!(joined.contains(column), "missing: {column}");
        }
    }

    #[test]
    fn outbox_step_is_idempotent_and_linked() {
        let joined = migration_steps().join(" ");
        assert!(joined.contains("CREATE TABLE IF NOT EXISTS outbox"));
        assert!(joined.contains("REFERENCES jobs(id)"));
        assert!(joined.contains("PRIMARY KEY"));
    }

    #[test]
    fn batch_columns_are_backwards_compatible() {
        // NOT NULL with a DEFAULT (existing rows get 0), nullable timestamp.
        let joined = migration_steps().join(" ");
        assert!(joined.contains("batch_nonce BIGINT NOT NULL DEFAULT 0"));
        assert!(joined.contains("batch_submitted_at TIMESTAMPTZ"));
        assert!(joined.contains("executor_token UUID"));
        assert!(joined.contains("executor_lease_until TIMESTAMPTZ"));
    }

    #[test]
    fn operational_indexes_are_idempotent() {
        let joined = migration_steps().join(" ");
        assert!(joined.contains("CREATE INDEX IF NOT EXISTS jobs_status_created_idx"));
        assert!(joined.contains("CREATE INDEX IF NOT EXISTS jobs_dlq_at_idx"));
        assert!(joined.contains("CREATE INDEX IF NOT EXISTS outbox_created_idx"));
    }

    #[test]
    fn database_url_encodes_secret_components() {
        assert_eq!(
            database_url(
                "db.internal",
                "5432",
                "jobrunner",
                "job runner",
                "p@ss/word"
            ),
            "postgresql://job%20runner:p%40ss%2Fword@db.internal:5432/jobrunner"
        );
    }
}
