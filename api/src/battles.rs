//! Local two-player rooms. Only the server selects tests and awards a win.
use super::*;
use serde_json::{json, Value};

const PROBLEM: &str = "Read one line of space-separated integers. Print the largest sum of a non-empty contiguous segment. There are 1 to 1,000 integers between -10,000 and 10,000.";
const CASES: [(&str, &str); 5] = [
    ("3 -2 5 -1", "6"),
    ("8", "8"),
    ("1 2 3 4", "10"),
    ("-8 -3 -5", "-3"),
    ("-4 2 -1 2 1 -5 4 2", "6"),
];

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Solution {
    language: String,
    code: String,
}

#[utoipa::path(post,path="/battles",responses((status=200,description="Create a private room")))]
pub async fn create(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
) -> Result<Json<Value>, ApiError> {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO battle_rooms(id,host) VALUES ($1,$2)")
        .bind(id)
        .bind(&owner)
        .execute(&state.db)
        .await?;
    view(&state.db, id, &owner).await
}

#[utoipa::path(post,path="/battles/{id}/join",params(("id"=Uuid,Path)),responses((status=200,description="Claim the second seat or reconnect"),(status=404,description="Room missing or full")))]
pub async fn join(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    // A concurrent joiner rechecks guest IS NULL after the row lock is released.
    sqlx::query("UPDATE battle_rooms SET guest=$2 WHERE id=$1 AND host<>$2 AND guest IS NULL")
        .bind(id)
        .bind(&owner)
        .execute(&state.db)
        .await?;
    view(&state.db, id, &owner).await
}

#[utoipa::path(get,path="/battles/{id}",params(("id"=Uuid,Path)),responses((status=200,description="Member-only progress. No source, account names, job IDs or outputs.")))]
pub async fn status(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    view(&state.db, id, &owner).await
}

async fn view(db: &PgPool, id: Uuid, owner: &str) -> Result<Json<Value>, ApiError> {
    let row=sqlx::query("SELECT host=$2 AS is_host, guest IS NOT NULL AS ready,
        CASE WHEN winner=host THEN 'host' WHEN winner=guest THEN 'guest' END AS winner,
        (SELECT json_build_object('passed',passed_cases,'status',COALESCE(verdict,status))::text
         FROM jobs WHERE battle_id=r.id AND owner=r.host ORDER BY created_at DESC,id DESC LIMIT 1) AS first,
        (SELECT json_build_object('passed',passed_cases,'status',COALESCE(verdict,status))::text
         FROM jobs WHERE battle_id=r.id AND owner=r.guest ORDER BY created_at DESC,id DESC LIMIT 1) AS second
        FROM battle_rooms r WHERE id=$1 AND ($2=host OR $2=guest)")
        .bind(id).bind(owner).fetch_optional(db).await?.ok_or(ApiError::NotFound)?;
    let progress = |key: &str| -> Result<Value, ApiError> {
        Ok(row
            .try_get::<Option<String>, _>(key)?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({"status":"Ready","passed":0})))
    };
    Ok(Json(
        json!({"id":id,"problem":PROBLEM,"example":CASES[0],"total":CASES.len(),
        "side":if row.try_get::<bool,_>("is_host")? {"host"} else {"guest"},
        "ready":row.try_get::<bool,_>("ready")?,"winner":row.try_get::<Option<String>,_>("winner")?,
        "host":progress("first")?,"guest":progress("second")?}),
    ))
}

// Called inside the normal job admission transaction, after the owner lock.
pub async fn reserve(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    owner: &str,
) -> Result<(), ApiError> {
    let room = sqlx::query(
        "SELECT guest IS NOT NULL AND winner IS NULL AS open
        FROM battle_rooms WHERE id=$1 AND (host=$2 OR guest=$2) FOR UPDATE",
    )
    .bind(id)
    .bind(owner)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if !room.try_get::<bool, _>("open")? {
        return Err(ApiError::Conflict(
            "Wait for both players or start a new room after a win.".into(),
        ));
    }
    let busy:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM jobs WHERE battle_id=$1 AND owner=$2 AND status IN ('QUEUED','RUNNING','SCHEDULED'))")
        .bind(id).bind(owner).fetch_one(&mut **tx).await?;
    if busy {
        return Err(ApiError::Conflict(
            "Your previous attempt is still running.".into(),
        ));
    }
    Ok(())
}

#[utoipa::path(post,path="/battles/{id}/submit",params(("id"=Uuid,Path)),request_body=Solution,
    responses((status=202,body=JobAccepted),(status=409,description="Wait for a player or an active attempt"),(status=429,description="Quota reached")))]
pub async fn submit(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
    Path(id): Path<Uuid>,
    Json(solution): Json<Solution>,
) -> Result<(StatusCode, Json<JobAccepted>), ApiError> {
    let request = JobRequest {
        language: solution.language,
        code: solution.code,
        priority: "MEDIUM".into(),
        timeout: 5,
        memory_limit: 256,
        stdin: String::new(),
        tests: CASES
            .iter()
            .map(|(input, output)| TestCase {
                stdin: format!("{input}\n"),
                expected: output.to_string(),
            })
            .collect(),
    };
    enqueue(state, owner, HeaderMap::new(), request, Some(id)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reference_answers_cover_all_negative_inputs() {
        for (input, answer) in CASES {
            let nums: Vec<i32> = input
                .split_whitespace()
                .map(|v| v.parse().unwrap())
                .collect();
            let mut best = i32::MIN;
            for i in 0..nums.len() {
                for j in i + 1..=nums.len() {
                    best = best.max(nums[i..j].iter().sum());
                }
            }
            assert_eq!(best.to_string(), answer);
        }
    }
    #[test]
    fn players_cannot_choose_cases() {
        assert!(serde_json::from_value::<Solution>(
            json!({"language":"python","code":"print(1)","tests":[]})
        )
        .is_err());
    }
}
