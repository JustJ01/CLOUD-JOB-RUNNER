mod access;
mod battles;
mod ops;
use access::{Access, Tenant};
use axum::{extract::Query, http::HeaderMap, Extension};
use sha2::{Digest, Sha256};
use std::{env, net::SocketAddr, sync::Arc, time::Duration};
use utoipa::ToSchema;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use cloud_job_runner_db::{database_url_from_env, migrate};
use cloud_job_runner_queue::{build_from_config as build_queue, Queue, QueueConfig};
use cloud_job_runner_storage::{build_from_config, Storage, StorageConfig};
use serde::{Deserialize, Serialize};
use sqlx::{postgres::PgRow, FromRow, PgPool, Row};
use tower_http::trace::TraceLayer;
use uuid::Uuid;

#[derive(Clone)]
struct AppState {
    access: Arc<Access>,
    db: PgPool,
    queue: Arc<dyn Queue>,
    storage: Arc<dyn Storage>,
    max_timeout: i32,
    max_memory: i32,
}

#[derive(Serialize, Deserialize, ToSchema)]
struct TestCase {
    stdin: String,
    expected: String,
}
#[derive(Serialize, Deserialize, ToSchema)]
struct JobRequest {
    #[serde(default)]
    stdin: String,
    #[serde(default)]
    tests: Vec<TestCase>,
    language: String,
    code: String,
    #[serde(default = "default_timeout")]
    timeout: i32,
    #[serde(default = "default_memory")]
    memory_limit: i32,
    #[serde(default = "default_priority")]
    priority: String,
}

fn default_timeout() -> i32 {
    5
}
fn default_memory() -> i32 {
    256
}
fn default_priority() -> String {
    "MEDIUM".to_string()
}

#[derive(Serialize, ToSchema)]
struct JobAccepted {
    job_id: Uuid,
    status: String,
}

struct OutputRow {
    hidden: bool,
    stress_checked: i32,
    stress_report: Option<String>,
    program_us: Option<i64>,
    peak_kib: Option<i64>,
    output_truncated: bool,
    oom_killed: Option<bool>,
    verdict: Option<String>,
    case_results: Option<String>,
    id: Uuid,
    status: String,
    exit_code: Option<i32>,
    stdout: Option<String>,
    stderr: Option<String>,
    stdout_storage_key: Option<String>,
    stderr_storage_key: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for OutputRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            hidden: row.try_get("hidden")?,
            stress_checked: row.try_get("stress_checked")?,
            stress_report: row.try_get("stress_report")?,
            program_us: row.try_get("program_us")?,
            peak_kib: row.try_get("peak_kib")?,
            output_truncated: row.try_get("output_truncated")?,
            oom_killed: row.try_get("oom_killed")?,
            verdict: row.try_get("verdict")?,
            case_results: row.try_get("case_results")?,
            status: row.try_get("status")?,
            exit_code: row.try_get("exit_code")?,
            stdout: row.try_get("stdout")?,
            stderr: row.try_get("stderr")?,
            stdout_storage_key: row.try_get("stdout_storage_key")?,
            stderr_storage_key: row.try_get("stderr_storage_key")?,
        })
    }
}

#[derive(Serialize, ToSchema)]
struct JobDetail {
    verdict: Option<String>,
    job_id: Uuid,
    status: String,
    language: String,
    priority: String,
    timeout: i32,
    memory_limit: i32,
    retry_count: i32,
    exit_code: Option<i32>,
    created_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
    dlq_at: Option<DateTime<Utc>>,
}

impl<'r> FromRow<'r, PgRow> for JobDetail {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            job_id: row.try_get("id")?,
            verdict: row.try_get("verdict")?,
            status: row.try_get("status")?,
            language: row.try_get("language")?,
            priority: row.try_get("priority")?,
            timeout: row.try_get("timeout_seconds")?,
            memory_limit: row.try_get("memory_limit_mb")?,
            retry_count: row.try_get("retry_count")?,
            exit_code: row.try_get("exit_code")?,
            created_at: row.try_get("created_at")?,
            started_at: row.try_get("started_at")?,
            completed_at: row.try_get("completed_at")?,
            dlq_at: row.try_get("dlq_at")?,
        })
    }
}

// Keep code, input, test data and outputs out of polling and history queries.
const METADATA: &str = "SELECT id, verdict, status, language, priority, timeout_seconds,
    memory_limit_mb, retry_count, CASE WHEN battle_id IS NULL THEN exit_code END AS exit_code, created_at, started_at, completed_at, dlq_at FROM jobs";

#[derive(Serialize, ToSchema)]
struct JobResult {
    hidden: bool,
    stress_checked: i32,
    stress_report: Option<serde_json::Value>,
    program_us: Option<i64>,
    peak_kib: Option<i64>,
    output_truncated: bool,
    oom_killed: Option<bool>,
    verdict: Option<String>,
    cases: Vec<String>,
    job_id: Uuid,
    status: String,
    exit_code: Option<i32>,
    stdout: Option<String>,
    stderr: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct JobStats {
    total_jobs: i64,
    queued: i64,
    running: i64,
    completed: i64,
    failed: i64,
    timeout: i64,
    cancelled: i64,
    dlq: i64,
    avg_completion_time_seconds: f64,
}

#[derive(Serialize, ToSchema)]
struct DlqEntry {
    job_id: Uuid,
    language: String,
    priority: String,
    retry_count: i32,
    stderr: Option<String>,
    dlq_at: Option<DateTime<Utc>>,
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        eprintln!(
            "database error: {:?}",
            e.as_database_error().and_then(|e| e.code())
        );
        Self::Internal
    }
}
enum ApiError {
    Limited(&'static str),
    Unauthorized,
    BadRequest(String),
    NotFound,
    Conflict(String),
    Internal,
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            Self::Limited(msg) => (StatusCode::TOO_MANY_REQUESTS, msg.to_owned()),
            Self::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                "Valid X-API-Key required".to_owned(),
            ),
            Self::BadRequest(msg) => (StatusCode::UNPROCESSABLE_ENTITY, msg),
            Self::NotFound => (StatusCode::NOT_FOUND, "Job not found".to_string()),
            Self::Conflict(msg) => (StatusCode::CONFLICT, msg),
            Self::Internal => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal server error".to_string(),
            ),
        };
        (status, Json(serde_json::json!({"error": message}))).into_response()
    }
}

/// Background relay for the transactional outbox: publishes rows the fast
/// path missed (enqueue failure or crash between commit and publish) and
/// deletes them after a successful enqueue. Only rows older than `age_secs`
/// are claimed, so the relay never races an in-flight fast path.
/// Duplicates are harmless - the worker's atomic claim collapses them.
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
                    } else {
                        eprintln!("outbox relay: published {job_id}");
                    }
                }
                Err(error) => {
                    eprintln!("outbox relay: enqueue failed for {job_id} ({error}); will retry");
                }
            }
        }
        if let Err(error) = tx.commit().await {
            eprintln!("outbox relay: commit failed ({error})");
        }
    }
}

async fn health(State(state): State<AppState>) -> Result<Json<serde_json::Value>, ApiError> {
    sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&state.db)
        .await
        .map_err(|_| ApiError::Internal)?;
    state
        .queue
        .health_check()
        .await
        .map_err(|_| ApiError::Internal)?;
    Ok(Json(serde_json::json!({"status": "ok"})))
}

#[utoipa::path(post,path="/jobs",request_body=JobRequest,params(("Idempotency-Key"=Option<String>,Header)),responses((status=202,body=JobAccepted),(status=401,description="Invalid credentials"),(status=429,description="Quota reached")))]
async fn create_job(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
    headers: HeaderMap,
    Json(input): Json<JobRequest>,
) -> Result<(StatusCode, Json<JobAccepted>), ApiError> {
    enqueue(state, owner, headers, input, None, None).await
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct Program {
    language: String,
    code: String,
}
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct StressRequest {
    generator: Program,
    fast: Program,
    reference: Program,
    seed: u32,
    rounds: u32,
}

#[utoipa::path(post,path="/jobs/stress",request_body=StressRequest,
    responses((status=202,body=JobAccepted),(status=409,description="Stress test already active"),(status=429,description="Quota reached")))]
async fn create_stress(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
    headers: HeaderMap,
    Json(request): Json<StressRequest>,
) -> Result<(StatusCode, Json<JobAccepted>), ApiError> {
    let StressRequest {
        generator,
        fast,
        reference,
        seed,
        rounds,
    } = request;
    if !(1..=500).contains(&rounds) || seed > 2_147_483_647 - (rounds - 1) {
        return Err(ApiError::BadRequest(
            "Use 1 to 500 iterations and seeds up to 2147483647.".into(),
        ));
    }
    for p in [&generator, &fast, &reference] {
        if !matches!(p.language.as_str(), "python" | "cpp" | "java" | "rust")
            || p.code.is_empty()
            || p.code.len() > 100_000
            || p.code.contains('\0')
        {
            return Err(ApiError::BadRequest(
                "Each program needs a supported language and 1 to 100000 source bytes.".into(),
            ));
        }
    }
    let spec=serde_json::json!({"generator":generator,"reference":reference,"seed":seed,"rounds":rounds}).to_string();
    let input = JobRequest {
        language: fast.language,
        code: fast.code,
        stdin: String::new(),
        tests: vec![],
        priority: "LOW".into(),
        timeout: 2.min(state.max_timeout),
        memory_limit: 256.min(state.max_memory),
    };
    enqueue(state, owner, headers, input, None, Some(spec)).await
}

// Both callers hold the owner lock, including when redriving a failed job.
async fn check_stress_slot(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    owner: &str,
) -> Result<(), ApiError> {
    let busy = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM jobs WHERE owner=$1 AND stress_spec IS NOT NULL
         AND status IN ('QUEUED','RUNNING','SCHEDULED'))",
    )
    .bind(owner)
    .fetch_one(&mut **tx)
    .await?;
    if busy {
        return Err(ApiError::Conflict(
            "An active stress test already exists for this account.".into(),
        ));
    }
    Ok(())
}

async fn enqueue(
    state: AppState,
    owner: String,
    headers: HeaderMap,
    input: JobRequest,
    room: Option<Uuid>,
    stress: Option<String>,
) -> Result<(StatusCode, Json<JobAccepted>), ApiError> {
    let started = std::time::SystemTime::now();
    if input.stdin.len() > 65536
        || input.tests.len() > 8
        || input
            .tests
            .iter()
            .any(|t| t.stdin.len() > 65536 || t.expected.len() > 65536 || t.stdin.contains('\0'))
        || input.stdin.contains('\0')
        || input.code.contains('\0')
        || (!input.stdin.is_empty() && !input.tests.is_empty())
    {
        return Err(ApiError::BadRequest(
            "Use stdin or up to 8 tests with at most 64 KiB per field, no null input".into(),
        ));
    }
    if (room.is_some() || stress.is_some() || !input.stdin.is_empty() || !input.tests.is_empty())
        && env::var("EXECUTION_MODE").as_deref() == Ok("batch-submit")
    {
        return Err(ApiError::BadRequest(
            "Arena, judging and stdin require local execution".into(),
        ));
    }
    if !matches!(input.language.as_str(), "cpp" | "rust" | "python" | "java") {
        return Err(ApiError::BadRequest(
            "language must be cpp, rust, python, or java".into(),
        ));
    }
    if input.code.is_empty() || input.code.len() > 100_000 {
        return Err(ApiError::BadRequest(
            "code must contain 1 to 100000 characters".into(),
        ));
    }
    if input.timeout < 1
        || input.timeout > state.max_timeout
        || input.memory_limit < 64
        || input.memory_limit > state.max_memory
    {
        return Err(ApiError::BadRequest(format!(
            "limits are timeout 1..={} seconds and memory 64..={} MB",
            state.max_timeout, state.max_memory
        )));
    }
    if !matches!(input.priority.as_str(), "HIGH" | "MEDIUM" | "LOW") {
        return Err(ApiError::BadRequest(
            "priority must be HIGH, MEDIUM, or LOW".into(),
        ));
    }
    let key = headers
        .get("idempotency-key")
        .map(|k| {
            k.to_str()
                .ok()
                .filter(|s| !s.is_empty() && s.len() <= 128 && !s.contains(char::is_whitespace))
                .ok_or_else(|| ApiError::BadRequest("Invalid Idempotency-Key".into()))
        })
        .transpose()?;
    let mut digest = Sha256::new();
    digest.update(serde_json::to_vec(&input).map_err(|_| ApiError::Internal)?);
    if let Some(spec) = &stress {
        digest.update(spec.as_bytes());
    }
    let hash = digest.finalize().to_vec();
    let mut tx = state.db.begin().await?;
    access::lock(&mut tx, &owner).await?;
    let cases = if let Some(id) = room {
        battles::reserve(&mut tx, id, &owner).await?
    } else {
        serde_json::to_string(&input.tests).map_err(|_| ApiError::Internal)?
    };
    if let Some(k) = key {
        if let Some((id, stored)) = sqlx::query_as::<_, (Uuid, Vec<u8>)>(
            "SELECT id,request_hash FROM jobs WHERE owner=$1 AND request_key=$2",
        )
        .bind(&owner)
        .bind(k)
        .fetch_optional(&mut *tx)
        .await?
        {
            if stored != hash {
                return Err(ApiError::Conflict(
                    "Idempotency-Key already used for a different request".into(),
                ));
            }
            return Ok((
                StatusCode::ACCEPTED,
                Json(JobAccepted {
                    job_id: id,
                    status: "QUEUED".into(),
                }),
            ));
        }
    }
    if stress.is_some() {
        check_stress_slot(&mut tx, &owner).await?;
    }
    state.access.reserve(&mut tx, &owner).await?;
    let id = Uuid::new_v4();
    // Offload large code to the artifact backend (None = stored inline).
    let code_storage_key = state
        .storage
        .store_code(id, &input.code)
        .await
        .map_err(|_| ApiError::Internal)?;
    // Don't duplicate large payloads: NULL inline when offloaded to S3.
    let inline_code = if code_storage_key.is_some() {
        None
    } else {
        Some(input.code.as_str())
    };
    // Transactional outbox: job row + outbox row commit atomically, so a
    // queue failure below can never strand a QUEUED job without a message.
    let staged = async {
        sqlx::query("INSERT INTO jobs (id, status, language, code, code_storage_key, priority, timeout_seconds, memory_limit_mb,owner,request_key,request_hash,input_text,cases,battle_id,stress_spec) VALUES ($1, 'QUEUED', $2, $3, $4, $5, $6, $7,$8,$9,$10,$11,$12,$13,$14)")
            .bind(id).bind(&input.language).bind(inline_code).bind(&code_storage_key).bind(&input.priority).bind(input.timeout).bind(input.memory_limit).bind(&owner).bind(key).bind(hash).bind(&input.stdin).bind(cases).bind(room).bind(stress)
            .execute(&mut *tx).await?;
        sqlx::query("INSERT INTO outbox (job_id, priority) VALUES ($1, $2)")
            .bind(id)
            .bind(&input.priority)
            .execute(&mut *tx)
            .await?;
        Ok::<(), sqlx::Error>(())
    }.await;
    if let Err(error) = staged {
        // The transaction has not committed, so deleting the upload is safe.
        let _ = tx.rollback().await;
        if let Err(cleanup_error) = state.storage.delete_code(code_storage_key.as_deref()).await {
            eprintln!(
                "job {id} insert failed ({error}); uploaded code cleanup failed ({cleanup_error})"
            );
        }
        return Err(ApiError::Internal);
    }
    // A commit error is ambiguous (the server may have committed before the
    // connection failed), so never delete the object here: doing so could
    // corrupt a committed job. Bucket lifecycle handles the rare orphan.
    if let Err(error) = tx.commit().await {
        eprintln!("job {id} commit outcome is unknown ({error})");
        return Err(ApiError::Internal);
    }
    cloud_job_runner_db::trace_job(id, "api", started, "QUEUED");
    // Fast path: enqueue now and clear the outbox row. On failure the relay
    // recovers it - either way the client gets 202 and the job will run.
    // (A crash between enqueue and delete just yields a harmless duplicate
    // that collapses via the atomic claim.)
    match state.queue.enqueue(&input.priority, id).await {
        Ok(()) => {
            if let Err(error) = sqlx::query("DELETE FROM outbox WHERE job_id=$1")
                .bind(id)
                .execute(&state.db)
                .await
            {
                eprintln!("job {id} enqueued but outbox cleanup failed ({error})");
            }
        }
        Err(error) => {
            eprintln!("job {id} committed but enqueue failed ({error}); relay will recover");
        }
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(JobAccepted {
            job_id: id,
            status: "QUEUED".into(),
        }),
    ))
}

#[utoipa::path(get,path="/jobs/{id}",params(("id"=Uuid,Path)),responses((status=200,body=JobDetail),(status=401,description="Invalid credentials"),(status=429,description="Quota reached")))]
async fn get_job(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
    Path(id): Path<Uuid>,
) -> Result<Json<JobDetail>, ApiError> {
    let job = sqlx::query_as::<_, JobDetail>(&format!("{METADATA} WHERE id=$1 AND owner=$2"))
        .bind(id)
        .bind(&owner)
        .fetch_optional(&state.db)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(job))
}

/// Return the original request only after confirming the caller owns the job.
#[utoipa::path(get,path="/jobs/{id}/submission",params(("id"=Uuid,Path)),responses(
    (status=200,body=JobRequest),(status=401,description="Missing API key"),
    (status=404,description="Unknown or inaccessible job")))]
async fn get_submission(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
    Path(id): Path<Uuid>,
) -> Result<Response, ApiError> {
    let row = sqlx::query(
        "SELECT language,priority,timeout_seconds,memory_limit_mb,
        code,code_storage_key,input_text,CASE WHEN battle_id IS NULL THEN cases ELSE '[]' END AS cases FROM jobs WHERE id=$1 AND owner=$2",
    )
    .bind(id)
    .bind(&owner)
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound)?;
    let code = match row.try_get::<Option<String>, _>("code")? {
        Some(code) => code,
        None => {
            let key: String = row.try_get("code_storage_key")?;
            state
                .storage
                .retrieve_code(id, Some(&key))
                .await
                .map_err(|_| ApiError::Internal)?
        }
    };
    let submission = JobRequest {
        code,
        stdin: row.try_get("input_text")?,
        tests: serde_json::from_str(row.try_get("cases")?).map_err(|_| ApiError::Internal)?,
        priority: row.try_get("priority")?,
        language: row.try_get("language")?,
        memory_limit: row.try_get("memory_limit_mb")?,
        timeout: row.try_get("timeout_seconds")?,
    };
    Ok((
        [(axum::http::header::CACHE_CONTROL, "private, no-store")],
        Json(submission),
    )
        .into_response())
}

#[derive(Deserialize)]
struct Page {
    limit: Option<i64>,
    offset: Option<i64>,
}
impl Page {
    fn parse(self) -> Result<(i64, i64), ApiError> {
        let v = (self.limit.unwrap_or(100), self.offset.unwrap_or(0));
        if !(1..=100).contains(&v.0) || v.1 < 0 {
            return Err(ApiError::BadRequest(
                "Use limit 1..100 and offset >= 0".into(),
            ));
        }
        Ok(v)
    }
}
#[derive(Deserialize)]
struct JobSearch {
    limit: Option<i64>,
    offset: Option<i64>,
    q: Option<String>,
    language: Option<String>,
    status: Option<String>,
    verdict: Option<String>,
}

#[utoipa::path(get,path="/jobs",params(("limit"=Option<i64>,Query),("offset"=Option<i64>,Query),
    ("q"=Option<String>,Query,description="Literal substring of the job UUID"),
    ("language"=Option<String>,Query),("status"=Option<String>,Query,description="Job status or DLQ"),
    ("verdict"=Option<String>,Query)),responses((status=200,body=[JobDetail]),(status=401,description="Invalid credentials"),(status=429,description="Quota reached")))]
async fn list_jobs(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
    Query(search): Query<JobSearch>,
) -> Result<Json<Vec<JobDetail>>, ApiError> {
    let (limit, offset) = Page {
        limit: search.limit,
        offset: search.offset,
    }
    .parse()?;
    let query = format!(
        "{METADATA} WHERE owner=$1
        AND ($2::text IS NULL OR strpos(id::text,$2)>0)
        AND ($3::text IS NULL OR language=$3)
        AND ($4::text IS NULL OR status=$4 OR ($4='DLQ' AND dlq_at IS NOT NULL))
        AND ($5::text IS NULL OR verdict=$5)
        ORDER BY created_at DESC,id DESC LIMIT $6 OFFSET $7"
    );
    let jobs = sqlx::query_as::<_, JobDetail>(&query)
        .bind(owner)
        .bind(search.q.map(|q| q.trim().to_ascii_lowercase()))
        .bind(search.language)
        .bind(search.status)
        .bind(search.verdict)
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.db)
        .await?;
    Ok(Json(jobs))
}

#[utoipa::path(post,path="/jobs/{id}/cancel",params(("id"=Uuid,Path)),responses((status=200,body=JobAccepted),(status=401,description="Invalid credentials"),(status=429,description="Quota reached")))]
async fn cancel_job(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
    Path(id): Path<Uuid>,
) -> Result<Json<JobAccepted>, ApiError> {
    let mut tx = state.db.begin().await.map_err(|_| ApiError::Internal)?;
    let changed = sqlx::query("UPDATE jobs SET status='CANCELLED', completed_at=NOW() WHERE id=$1 AND owner=$2 AND (status IN ('QUEUED','SCHEDULED') OR (status='RUNNING' AND local_attempt))")
        .bind(id).bind(&owner).execute(&mut *tx).await.map_err(|_| ApiError::Internal)?.rows_affected();
    if changed == 0 {
        tx.rollback().await.map_err(|_| ApiError::Internal)?;
        let exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE id=$1 AND owner=$2)",
        )
        .bind(id)
        .bind(&owner)
        .fetch_one(&state.db)
        .await
        .map_err(|_| ApiError::Internal)?;
        return if exists {
            Err(ApiError::Conflict(
                "Job is already terminal or running externally".into(),
            ))
        } else {
            Err(ApiError::NotFound)
        };
    }
    sqlx::query("DELETE FROM outbox WHERE job_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::Internal)?;
    tx.commit().await.map_err(|_| ApiError::Internal)?;
    Ok(Json(JobAccepted {
        job_id: id,
        status: "CANCELLED".into(),
    }))
}

#[utoipa::path(get,path="/jobs/{id}/result",params(("id"=Uuid,Path)),responses((status=200,body=JobResult),(status=401,description="Invalid credentials"),(status=429,description="Quota reached")))]
async fn get_result(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
    Path(id): Path<Uuid>,
) -> Result<Response, ApiError> {
    let job = sqlx::query_as::<_, OutputRow>("SELECT id,battle_id IS NOT NULL AS hidden,stress_checked,stress_report,program_us,peak_kib,output_truncated,oom_killed,verdict,case_results,status,exit_code,stdout,stderr,stdout_storage_key,stderr_storage_key FROM jobs WHERE id=$1 AND owner=$2")
        .bind(id).bind(&owner).fetch_optional(&state.db).await.map_err(|_| ApiError::Internal)?.ok_or(ApiError::NotFound)?;
    let terminal = matches!(
        job.status.as_str(),
        "COMPLETED" | "FAILED" | "TIMEOUT" | "CANCELLED"
    );
    // Outputs live together: if either key is set, both came from the backend.
    let (stdout, stderr) = if job.hidden {
        (String::new(), String::new())
    } else if job.stdout_storage_key.is_some() || job.stderr_storage_key.is_some() {
        state
            .storage
            .retrieve_output(
                job.id,
                job.stdout_storage_key.as_deref(),
                job.stderr_storage_key.as_deref(),
            )
            .await
            .map_err(|_| ApiError::Internal)?
    } else {
        (
            job.stdout.unwrap_or_default(),
            job.stderr.unwrap_or_default(),
        )
    };
    Ok((
        (if terminal {
            StatusCode::OK
        } else {
            StatusCode::ACCEPTED
        }),
        Json(JobResult {
            hidden: job.hidden,
            stress_checked: job.stress_checked,
            stress_report: job
                .stress_report
                .and_then(|s| serde_json::from_str(&s).ok()),
            program_us: if job.hidden { None } else { job.program_us },
            peak_kib: if job.hidden { None } else { job.peak_kib },
            output_truncated: !job.hidden && job.output_truncated,
            oom_killed: job.oom_killed,
            verdict: job.verdict,
            cases: job
                .case_results
                .and_then(|v| serde_json::from_str(&v).ok())
                .unwrap_or_default(),
            job_id: job.id,
            status: job.status,
            exit_code: if job.hidden { None } else { job.exit_code },
            stdout: Some(stdout),
            stderr: Some(stderr),
        }),
    )
        .into_response())
}

#[utoipa::path(get,path="/stats",responses((status=200,body=JobStats),(status=401,description="Invalid credentials"),(status=429,description="Quota reached")))]
async fn get_stats(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
) -> Result<Json<JobStats>, ApiError> {
    let row = sqlx::query(
        "SELECT
            COUNT(*)::bigint AS total,
            COUNT(*) FILTER (WHERE status='QUEUED')::bigint AS queued,
            COUNT(*) FILTER (WHERE status='RUNNING')::bigint AS running,
            COUNT(*) FILTER (WHERE status='COMPLETED')::bigint AS completed,
            COUNT(*) FILTER (WHERE status='FAILED')::bigint AS failed,
            COUNT(*) FILTER (WHERE status='TIMEOUT')::bigint AS timeout,
            COUNT(*) FILTER (WHERE status='CANCELLED')::bigint AS cancelled,
            COUNT(*) FILTER (WHERE dlq_at IS NOT NULL)::bigint AS dlq,
            COALESCE(AVG(EXTRACT(EPOCH FROM (completed_at - started_at))) FILTER (
                WHERE status IN ('COMPLETED', 'FAILED', 'TIMEOUT')
                  AND started_at IS NOT NULL
                  AND completed_at IS NOT NULL
                  AND completed_at > started_at
            ), 0)::float8 AS avg_time
         FROM jobs WHERE owner=$1",
    )
    .bind(&owner)
    .fetch_one(&state.db)
    .await
    .map_err(|_| ApiError::Internal)?;

    Ok(Json(JobStats {
        total_jobs: row.try_get("total").map_err(|_| ApiError::Internal)?,
        queued: row.try_get("queued").map_err(|_| ApiError::Internal)?,
        running: row.try_get("running").map_err(|_| ApiError::Internal)?,
        completed: row.try_get("completed").map_err(|_| ApiError::Internal)?,
        failed: row.try_get("failed").map_err(|_| ApiError::Internal)?,
        timeout: row.try_get("timeout").map_err(|_| ApiError::Internal)?,
        cancelled: row.try_get("cancelled").map_err(|_| ApiError::Internal)?,
        dlq: row.try_get("dlq").map_err(|_| ApiError::Internal)?,
        avg_completion_time_seconds: row.try_get("avg_time").map_err(|_| ApiError::Internal)?,
    }))
}

#[utoipa::path(get,path="/dlq",params(("limit"=Option<i64>,Query),("offset"=Option<i64>,Query)),responses((status=200,body=[DlqEntry]),(status=401,description="Invalid credentials"),(status=429,description="Quota reached")))]
async fn list_dlq(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
    Query(page): Query<Page>,
) -> Result<Json<Vec<DlqEntry>>, ApiError> {
    let (limit, offset) = page.parse()?;
    let rows = sqlx::query("SELECT id, language, priority, retry_count,
        CASE WHEN battle_id IS NULL THEN stderr END AS stderr,
        CASE WHEN battle_id IS NULL THEN stdout_storage_key END AS stdout_storage_key,
        CASE WHEN battle_id IS NULL THEN stderr_storage_key END AS stderr_storage_key, dlq_at FROM jobs WHERE owner=$1 AND dlq_at IS NOT NULL ORDER BY dlq_at DESC,id DESC LIMIT $2 OFFSET $3").bind(&owner).bind(limit).bind(offset)
        .fetch_all(&state.db)
        .await
        .map_err(|_| ApiError::Internal)?;
    let mut entries = Vec::with_capacity(rows.len());
    for row in rows {
        let job_id: Uuid = row.try_get("id").map_err(|_| ApiError::Internal)?;
        let stdout_key: Option<String> = row
            .try_get("stdout_storage_key")
            .map_err(|_| ApiError::Internal)?;
        let stderr_key: Option<String> = row
            .try_get("stderr_storage_key")
            .map_err(|_| ApiError::Internal)?;
        let stderr = if stdout_key.is_some() || stderr_key.is_some() {
            Some(
                state
                    .storage
                    .retrieve_output(job_id, stdout_key.as_deref(), stderr_key.as_deref())
                    .await
                    .map_err(|_| ApiError::Internal)?
                    .1,
            )
        } else {
            row.try_get("stderr").map_err(|_| ApiError::Internal)?
        };
        entries.push(DlqEntry {
            job_id,
            language: row.try_get("language").map_err(|_| ApiError::Internal)?,
            priority: row.try_get("priority").map_err(|_| ApiError::Internal)?,
            retry_count: row.try_get("retry_count").map_err(|_| ApiError::Internal)?,
            stderr,
            dlq_at: row.try_get("dlq_at").map_err(|_| ApiError::Internal)?,
        });
    }
    Ok(Json(entries))
}

#[utoipa::path(post,path="/dlq/{id}/redrive",params(("id"=Uuid,Path)),responses((status=200,body=JobAccepted),(status=401,description="Invalid credentials"),(status=429,description="Quota reached")))]
async fn redrive_job(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
    Path(id): Path<Uuid>,
) -> Result<Json<JobAccepted>, ApiError> {
    // The conditional update is the authorization step: concurrent redrive
    // requests cannot both reset the same DLQ row.
    let mut tx = state.db.begin().await.map_err(|_| ApiError::Internal)?;
    access::lock(&mut tx, &owner).await?;
    if let Some((stress,battle))=sqlx::query_as::<_,(bool,Option<Uuid>)>(
        "SELECT stress_spec IS NOT NULL,battle_id FROM jobs WHERE id=$1 AND owner=$2 AND dlq_at IS NOT NULL",
    ).bind(id).bind(&owner).fetch_optional(&mut *tx).await? {
        if stress {check_stress_slot(&mut tx,&owner).await?;}
        if let Some(room)=battle {battles::reserve(&mut tx,room,&owner).await?;}
        state.access.reserve(&mut tx, &owner).await?;
    }
    let row = sqlx::query(
        "UPDATE jobs SET status='QUEUED', retry_count=0, exit_code=NULL, passed_cases=0, stress_checked=0, stress_report=NULL,
         stdout=NULL, stderr=NULL, live_output='', oom_killed=NULL, verdict=NULL, case_results=NULL, stdout_storage_key=NULL, stderr_storage_key=NULL,
         started_at=NULL, completed_at=NULL, dlq_at=NULL,
         batch_submitted_at=NULL, executor_token=NULL, executor_lease_until=NULL
         WHERE id=$1 AND owner=$2 AND dlq_at IS NOT NULL RETURNING priority",
    )
    .bind(id).bind(&owner)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| ApiError::Internal)?;
    let Some(row) = row else {
        tx.rollback().await.map_err(|_| ApiError::Internal)?;
        let exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE id=$1 AND owner=$2)",
        )
        .bind(id)
        .bind(&owner)
        .fetch_one(&state.db)
        .await
        .map_err(|_| ApiError::Internal)?;
        return if exists {
            Err(ApiError::Conflict(
                "Only dead-lettered jobs can be redriven".into(),
            ))
        } else {
            Err(ApiError::NotFound)
        };
    };
    let priority: String = row.try_get("priority").map_err(|_| ApiError::Internal)?;
    // Same outbox pattern as create: reset + outbox row commit atomically.
    sqlx::query(
        "INSERT INTO outbox (job_id, priority) VALUES ($1, $2) ON CONFLICT (job_id) DO NOTHING",
    )
    .bind(id)
    .bind(&priority)
    .execute(&mut *tx)
    .await
    .map_err(|_| ApiError::Internal)?;
    tx.commit().await.map_err(|_| ApiError::Internal)?;
    // Best effort: drop the stale DLQ notification (the DB is source of truth).
    if let Err(error) = state.queue.remove_from_dlq(id).await {
        eprintln!("job {id} redriven but stale DLQ notification cleanup failed ({error})");
    }
    match state.queue.enqueue(&priority, id).await {
        Ok(()) => {
            if let Err(error) = sqlx::query("DELETE FROM outbox WHERE job_id=$1")
                .bind(id)
                .execute(&state.db)
                .await
            {
                eprintln!("job {id} redriven but outbox cleanup failed ({error})");
            }
        }
        Err(error) => {
            eprintln!("job {id} redriven but enqueue failed ({error}); relay will recover");
        }
    }
    Ok(Json(JobAccepted {
        job_id: id,
        status: "QUEUED".into(),
    }))
}

#[tokio::main]
async fn main() {
    let db = PgPool::connect(&database_url_from_env().expect("database configuration is required"))
        .await
        .expect("database connection failed");
    migrate(&db).await.expect("database migration failed");
    let storage = build_from_config(StorageConfig::from_env(), &db).await;
    let queue = build_queue(&QueueConfig::from_env()).await;
    let max_timeout = env::var("MAX_TIMEOUT_SECONDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10);
    let max_memory = env::var("MAX_MEMORY_MB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(512);
    assert!(max_timeout >= 1, "MAX_TIMEOUT_SECONDS must be at least 1");
    assert!(max_memory >= 64, "MAX_MEMORY_MB must be at least 64");
    let state = AppState {
        access: Arc::new(Access::load()),
        db,
        queue,
        storage,
        max_timeout,
        max_memory,
    };
    let outbox_interval: u64 = env::var("OUTBOX_RELAY_INTERVAL_SECONDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);
    let outbox_age: f64 = env::var("OUTBOX_RELAY_AGE_SECONDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10.0);
    tokio::spawn(outbox_relay(
        state.db.clone(),
        state.queue.clone(),
        outbox_interval,
        outbox_age,
    ));
    let app = Router::new()
        .route("/jobs", post(create_job).get(list_jobs))
        .route("/jobs/:id", get(get_job))
        .route("/jobs/:id/submission", get(get_submission))
        .route("/jobs/:id/cancel", post(cancel_job))
        .route("/jobs/:id/result", get(get_result))
        .route("/stats", get(get_stats))
        .route("/dlq", get(list_dlq))
        .route("/dlq/:id/redrive", post(redrive_job))
        .route("/jobs/:id/events", get(ops::events))
        .route("/timeline", get(ops::timeline))
        .route("/jobs/stress", post(create_stress))
        .route("/battles", post(battles::create))
        .route("/battles/:id", get(battles::status))
        .route("/battles/:id/join", post(battles::join))
        .route("/battles/:id/submit", post(battles::submit))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            access::authenticate,
        ))
        .route("/health", get(health))
        .route("/openapi.json", get(ops::schema))
        .with_state(state.clone())
        .layer(TraceLayer::new_for_http());
    ops::start(state.db.clone());
    let address: SocketAddr = env::var("SERVER_ADDR")
        .unwrap_or_else(|_| "0.0.0.0:8000".to_string())
        .parse()
        .expect("SERVER_ADDR must be a valid socket address");
    axum::serve(tokio::net::TcpListener::bind(address).await.unwrap(), app)
        .await
        .unwrap();
}
