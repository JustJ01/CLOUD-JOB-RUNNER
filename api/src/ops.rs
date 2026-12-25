use super::*;
use axum::response::sse::{Event, KeepAlive, Sse};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use tokio_stream::wrappers::ReceiverStream;
use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(
    paths(
        super::create_stress,
        super::battles::create,
        super::battles::status,
        super::battles::join,
        super::battles::submit,
        super::list_jobs,
        super::get_job,
        super::get_submission,
        super::create_job,
        super::get_result,
        super::cancel_job,
        super::get_stats,
        super::list_dlq,
        super::redrive_job,
        events,
        timeline
    ),
    components(schemas(
        super::Program,
        super::StressRequest,
        super::battles::RoomRequest,
        super::battles::Solution,
        JobDetail,
        JobResult,
        JobRequest,
        TestCase,
        JobStats,
        DlqEntry,
        JobAccepted
    ))
)]
struct Docs;
pub async fn schema() -> Json<Value> {
    let mut doc = json!(Docs::openapi());
    doc["components"]["securitySchemes"] =
        json!({"apiKey":{"type":"apiKey","name":"X-API-Key","in":"header"}});
    doc["security"] = json!([{"apiKey":[]}]);
    doc["paths"]["/health"] = json!({"get":{"security":[],"responses":{"200":{"description":"PostgreSQL and queue healthy"}}}});
    Json(doc)
}

#[utoipa::path(get,path="/jobs/{id}/events",params(("id"=Uuid,Path)),responses((status=200,description="Bounded stdout snapshots until the job ends",content_type="text/event-stream")))]
pub async fn events(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
    Path(id): Path<Uuid>,
) -> Result<Response, ApiError> {
    if !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM jobs WHERE id=$1 AND owner=$2)")
        .bind(id)
        .bind(&owner)
        .fetch_one(&state.db)
        .await?
    {
        return Err(ApiError::NotFound);
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, std::convert::Infallible>>(2);
    tokio::spawn(async move {
        let mut previous = None;
        for _ in 0..900 {
            if tx.is_closed() {
                break;
            }
            let Ok((status, stdout)) = sqlx::query_as::<_, (String, String)>(
                "SELECT status, CASE WHEN battle_id IS NULL THEN COALESCE(stdout,live_output) ELSE '' END FROM jobs WHERE id=$1 AND owner=$2",
            )
            .bind(id)
            .bind(&owner)
            .fetch_one(&state.db)
            .await
            else {
                break;
            };
            let terminal = !matches!(status.as_str(), "QUEUED" | "SCHEDULED" | "RUNNING");
            let data = json!({"status":status,"stdout":stdout}).to_string();
            if previous.as_ref() != Some(&data) {
                if tx
                    .send(Ok(Event::default()
                        .event(if terminal { "done" } else { "output" })
                        .data(data.clone())))
                    .await
                    .is_err()
                {
                    break;
                }
                previous = Some(data);
            }
            if terminal {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
    Ok(Sse::new(ReceiverStream::new(rx))
        .keep_alive(KeepAlive::default())
        .into_response())
}

// Aggregate only on the internal monitoring port, with no per-tenant labels.
async fn metrics(State(db): State<PgPool>) -> Result<String, ApiError> {
    let (wait,runtime,age,depth):(f64,f64,f64,i64)=sqlx::query_as(
    "SELECT COALESCE(percentile_cont(0.95) WITHIN GROUP(ORDER BY EXTRACT(EPOCH FROM started_at-created_at)::float8) FILTER (WHERE started_at>NOW()-interval '15 minutes'),0),
    COALESCE(percentile_cont(0.95) WITHIN GROUP(ORDER BY EXTRACT(EPOCH FROM completed_at-started_at)::float8) FILTER (WHERE completed_at>NOW()-interval '15 minutes' AND started_at IS NOT NULL),0),
    COALESCE((SELECT EXTRACT(EPOCH FROM NOW()-MIN(created_at))::float8 FROM outbox),0),count(*) FILTER (WHERE dlq_at IS NOT NULL) FROM jobs").fetch_one(&db).await?;
    Ok(format!("# TYPE cjr_queue_wait_p95_seconds gauge\ncjr_queue_wait_p95_seconds {wait}\n# TYPE cjr_execution_p95_seconds gauge\ncjr_execution_p95_seconds {runtime}\n# TYPE cjr_outbox_lag_seconds gauge\ncjr_outbox_lag_seconds {age}\n# TYPE cjr_dlq_depth gauge\ncjr_dlq_depth {depth}\n"))
}

fn signature(secret: &[u8], ts: i64, body: &str) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret).expect("HMAC supports arbitrary length keys");
    mac.update(format!("{ts}.{body}").as_bytes());
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}
async fn deliver(
    db: &PgPool,
    client: &reqwest::Client,
    owner: &str,
    url: &str,
    secret: &str,
) -> Result<bool, sqlx::Error> {
    // Claim and lease one event atomically. A replica crash leaves it eligible for retry.
    let Some((id,generation,status,tries))=sqlx::query_as::<_,(Uuid,i64,String,i32)>(
 "WITH candidate AS (SELECT d.job_id,d.generation FROM deliveries d JOIN jobs j ON j.id=d.job_id
 WHERE j.owner=$1 AND d.next_try<=NOW() AND d.delivered_at IS NULL AND d.tries<6 ORDER BY d.next_try LIMIT 1 FOR UPDATE OF d SKIP LOCKED)
 UPDATE deliveries d SET tries=tries+1,next_try=NOW()+make_interval(secs=>5*power(2,d.tries)) FROM candidate c WHERE d.job_id=c.job_id AND d.generation=c.generation RETURNING d.job_id,d.generation,d.outcome,d.tries")
 .bind(owner).fetch_optional(db).await? else{return Ok(false)};
    let ts = Utc::now().timestamp();
    let body =
        json!({"event_id":format!("{id}:{generation}"),"job_id":id,"status":status}).to_string();
    let res = client
        .post(url)
        .header("Content-Type", "application/json")
        .header("X-CJR-Timestamp", ts)
        .header("X-CJR-Signature", signature(secret.as_bytes(), ts, &body))
        .body(body)
        .send()
        .await;
    if matches!(res,Ok(r) if r.status().is_success()) {
        sqlx::query("UPDATE deliveries SET delivered_at=NOW() WHERE job_id=$1 AND generation=$2")
            .bind(id)
            .bind(generation)
            .execute(db)
            .await?;
    } else {
        eprintln!("hook failed for job {id}, attempt {tries}")
    }
    Ok(true)
}

pub fn start(db: PgPool) {
    let pool = db.clone();
    tokio::spawn(async move {
        let server = Router::new()
            .route("/metrics", get(metrics))
            .with_state(pool);
        axum::serve(
            tokio::net::TcpListener::bind("0.0.0.0:9091")
                .await
                .expect("metrics port"),
            server,
        )
        .await
        .expect("metrics server");
    });
    let Ok(url) = env::var("WEBHOOK_URL") else {
        return;
    };
    if url.is_empty() {
        return;
    }
    let owner = env::var("WEBHOOK_OWNER").expect("configure webhook owner");
    let secret = std::fs::read_to_string(
        env::var("WEBHOOK_SECRET_FILE").expect("configure webhook signing key"),
    )
    .expect("missing webhook secret");
    assert!(secret.trim().len() >= 32 && !owner.is_empty() && owner != "legacy");
    let target = reqwest::Url::parse(&url).expect("invalid webhook url");
    assert!(
        target.scheme() == "https"
            || (target.scheme() == "http"
                && target.host_str() == Some("hook-test")
                && env::var("CJR_TEST_HOOK").as_deref() == Ok("1")),
        "webhooks require HTTPS"
    );
    tokio::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(4))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        loop {
            if !matches!(
                deliver(&db, &client, &owner, &url, secret.trim()).await,
                Ok(true)
            ) {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    });
}

/// The caller sees only their own work. Never send container names or source.
#[utoipa::path(get,path="/timeline",responses((status=200,description="Recent local attempts for this API key")))]
pub async fn timeline(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
) -> Result<Json<Value>, ApiError> {
    let rows=sqlx::query("SELECT a.job_id,a.generation,a.worker_id,a.started_at,a.ended_at,a.outcome,j.language,j.priority,j.created_at
        FROM job_attempts a JOIN jobs j ON j.id=a.job_id
        WHERE j.owner=$1 ORDER BY a.started_at DESC,a.job_id LIMIT 180")
        .bind(owner).fetch_all(&state.db).await?;
    let mut attempts = Vec::with_capacity(rows.len());
    for r in rows {
        attempts.push(json!({
            "job_id":r.try_get::<Uuid,_>("job_id")?,
            "attempt":r.try_get::<i64,_>("generation")?,
            "worker":r.try_get::<Uuid,_>("worker_id")?,
            "start":r.try_get::<DateTime<Utc>,_>("started_at")?,
            "end":r.try_get::<Option<DateTime<Utc>>,_>("ended_at")?,
            "queued":r.try_get::<DateTime<Utc>,_>("created_at")?,
            "status":r.try_get::<&str,_>("outcome")?,
            "language":r.try_get::<&str,_>("language")?,
            "priority":r.try_get::<&str,_>("priority")?
        }));
    }
    Ok(Json(json!({"now":Utc::now(),"attempts":attempts})))
}
