//! Local two-player rooms. Only the server selects tests and awards a win.
use super::*;
use serde_json::{json, Value};

struct Problem {
    key: &'static str,
    title: &'static str,
    statement: &'static str,
    example: [&'static str; 2],
    edges: [&'static [i32]; 2],
    solve: fn(&[i32]) -> i32,
}
const BANK: [Problem; 3] = [
    Problem {
        key: "peak",
        title: "Peak streak",
        statement: "Print the largest sum of a non-empty contiguous segment.",
        example: ["3 -2 5 -1", "6"],
        edges: [&[7], &[-8, -3, -5, -4]],
        solve: peak,
    },
    Problem {
        key: "pairs",
        title: "Zero pairs",
        statement: "Count index pairs i < j whose values sum to zero. Equal values at different indices count separately.",
        example: ["2 -2 2 0 0", "3"],
        edges: [&[0], &[0, 0, 0, 4, -4, 4]],
        solve: pairs,
    },
    Problem {
        key: "climb",
        title: "Uphill run",
        statement: "Print the length of the longest strictly increasing contiguous segment.",
        example: ["2 2 3 5 1", "3"],
        edges: [&[-1], &[-5, -5, -2, -1, -1]],
        solve: climb,
    },
];
const TOTAL: usize = 5;
fn problem(key: &str) -> Result<&'static Problem, ApiError> {
    BANK.iter()
        .find(|p| p.key == key)
        .ok_or_else(|| ApiError::BadRequest("Unknown battle problem.".into()))
}
fn peak(xs: &[i32]) -> i32 {
    let mut best = xs[0];
    let mut current = best;
    for &x in &xs[1..] {
        current = x.max(current + x);
        best = best.max(current);
    }
    best
}
fn pairs(xs: &[i32]) -> i32 {
    let mut counts = std::collections::HashMap::<i32, i32>::new();
    let mut total = 0;
    for &x in xs {
        total += counts.get(&-x).copied().unwrap_or(0);
        *counts.entry(x).or_default() += 1;
    }
    total
}
fn climb(xs: &[i32]) -> i32 {
    let (mut best, mut current) = (1, 1);
    for pair in xs.windows(2) {
        current = if pair[1] > pair[0] { current + 1 } else { 1 };
        best = best.max(current);
    }
    best
}

// Independent of the invite UUID. Generate once per room and persist so
// reconnects, retries and both players see the same challenge.
fn draw(n: usize) -> usize {
    let bytes = Uuid::new_v4().into_bytes();
    u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize % n
}
fn random_case(p: &Problem, i: usize) -> Vec<i32> {
    let n = match i {
        1 => 5 + draw(10),
        2 => 15 + draw(25),
        _ => 60 + draw(50),
    };
    let mut xs: Vec<i32> = (0..n).map(|_| draw(1999) as i32 - 999).collect();
    match p.key {
        "peak" if i == 4 => {
            xs[0] = -9999;
            xs[1] = 9999;
            xs[n - 1] = -9999;
        }
        "peak" => xs[0] = 1 + draw(999) as i32,
        "pairs" => {
            for _ in 0..1 + draw(n / 2) {
                let j = draw(n - 1);
                xs[j + 1] = -xs[j];
            }
            if i == 4 {
                for x in &mut xs {
                    *x %= 6;
                }
            }
        }
        "climb" if i == 2 => xs.sort_unstable_by(|a, b| b.cmp(a)),
        "climb" => {
            let k = 2 + draw(n - 2);
            for (j, x) in xs[..k].iter_mut().enumerate() {
                *x = j as i32 - 500;
            }
        }
        _ => unreachable!("unknown problem"),
    }
    xs
}

fn generated_cases(p: &Problem) -> String {
    let cases = (0..TOTAL)
        .map(|i| {
            let xs = match i {
                0 => p.edges[0].to_vec(),
                3 => p.edges[1].to_vec(),
                _ => random_case(p, i),
            };
            TestCase {
                stdin: xs.iter().map(i32::to_string).collect::<Vec<_>>().join(" ") + "\n",
                expected: (p.solve)(&xs).to_string(),
            }
        })
        .collect::<Vec<_>>();
    serde_json::to_string(&cases).expect("test case strings")
}

#[derive(Deserialize, ToSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct RoomRequest {
    problem: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Solution {
    language: String,
    code: String,
}

#[utoipa::path(post,path="/battles",request_body=RoomRequest,responses((status=200,description="Create a private room")))]
pub async fn create(
    State(state): State<AppState>,
    Extension(Tenant(owner)): Extension<Tenant>,
    body: Option<Json<RoomRequest>>,
) -> Result<Json<Value>, ApiError> {
    let id = Uuid::new_v4();
    let key = body.and_then(|Json(body)| body.problem);
    let p = match key.as_deref().unwrap_or("peak") {
        "random" => &BANK[draw(BANK.len())],
        other => problem(other)?,
    };
    sqlx::query("INSERT INTO battle_rooms(id,host,problem,hidden_cases) VALUES ($1,$2,$3,$4)")
        .bind(id)
        .bind(&owner)
        .bind(p.key)
        .bind(generated_cases(p))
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
    let row=sqlx::query("SELECT problem,host=$2 AS is_host, guest IS NOT NULL AS ready,
        CASE WHEN winner=host THEN 'host' WHEN winner=guest THEN 'guest' END AS winner,
        (SELECT json_build_object('passed',passed_cases,'status',COALESCE(verdict,status))::text
         FROM jobs WHERE battle_id=r.id AND owner=r.host ORDER BY created_at DESC,id DESC LIMIT 1) AS first,
        (SELECT json_build_object('passed',passed_cases,'status',COALESCE(verdict,status))::text
         FROM jobs WHERE battle_id=r.id AND owner=r.guest ORDER BY created_at DESC,id DESC LIMIT 1) AS second
        FROM battle_rooms r WHERE id=$1 AND ($2=host OR $2=guest)")
        .bind(id).bind(owner).fetch_optional(db).await?.ok_or(ApiError::NotFound)?;
    let p = problem(row.try_get("problem")?)?;
    let progress = |key: &str| -> Result<Value, ApiError> {
        Ok(row
            .try_get::<Option<String>, _>(key)?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({"status":"Ready","passed":0})))
    };
    Ok(Json(
        json!({"id":id,"key":p.key,"title":p.title,"problem":format!("Read one line of 1 to 1,000 space-separated integers between -10,000 and 10,000. {}",p.statement),"example":p.example,"total":TOTAL,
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
) -> Result<String, ApiError> {
    let room = sqlx::query(
        "SELECT problem,hidden_cases,guest IS NOT NULL AND winner IS NULL AS open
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
    if let Some(cases) = room.try_get::<Option<String>, _>("hidden_cases")? {
        return Ok(cases);
    }
    // Upgrade an unfinished room created before the problem bank.
    let cases = generated_cases(problem(room.try_get("problem")?)?);
    sqlx::query("UPDATE battle_rooms SET hidden_cases=$2 WHERE id=$1")
        .bind(id)
        .bind(&cases)
        .execute(&mut **tx)
        .await?;
    Ok(cases)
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
        tests: vec![],
    };
    enqueue(state, owner, HeaderMap::new(), request, Some(id), None).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generated_cases_and_examples_match_independent_solutions() {
        for p in &BANK {
            let mut cases = serde_json::from_str::<Vec<TestCase>>(&generated_cases(p)).unwrap();
            assert_eq!(cases.len(), TOTAL);
            cases.push(TestCase {
                stdin: p.example[0].to_owned(),
                expected: p.example[1].to_owned(),
            });
            for case in cases {
                let xs: Vec<i32> = case
                    .stdin
                    .split_whitespace()
                    .map(|v| v.parse().unwrap())
                    .collect();
                assert!((1..=1000).contains(&xs.len()));
                let mut answer = if p.key == "peak" { i32::MIN } else { 0 };
                for i in 0..xs.len() {
                    for j in i..xs.len() {
                        match p.key {
                            "peak" => answer = answer.max(xs[i..=j].iter().sum()),
                            "pairs" if j > i && xs[i] + xs[j] == 0 => answer += 1,
                            "climb" if xs[i..=j].windows(2).all(|w| w[0] < w[1]) => {
                                answer = answer.max((j - i + 1) as i32)
                            }
                            _ => {}
                        }
                    }
                }
                assert_eq!(answer.to_string(), case.expected, "{}", p.key);
            }
        }
    }
    #[test]
    fn each_room_keeps_both_edge_cases() {
        for p in &BANK {
            for _ in 0..3 {
                let cases: Vec<TestCase> = serde_json::from_str(&generated_cases(p)).unwrap();
                for (index, expected) in [(0, p.edges[0]), (3, p.edges[1])] {
                    let numbers: Vec<i32> = cases[index]
                        .stdin
                        .split_whitespace()
                        .map(|n| n.parse().unwrap())
                        .collect();
                    assert_eq!(numbers, expected);
                }
            }
            assert_eq!(p.edges[0].len(), 1);
        }
        assert!(BANK[0].edges[1].iter().all(|&n| n < 0));
        assert_eq!(peak(BANK[0].edges[1]), -3);
        assert_eq!(pairs(BANK[1].edges[1]), 5);
        assert_eq!(climb(BANK[2].edges[1]), 3);
    }

    #[test]
    fn players_cannot_choose_cases() {
        assert!(serde_json::from_value::<Solution>(
            json!({"language":"python","code":"print(1)","tests":[]})
        )
        .is_err());
    }
}
