use super::*;
use axum::{extract::Request, middleware::Next};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

#[derive(Clone)]
pub struct Tenant(pub String);
pub struct Access {
    keys: Vec<([u8; 32], String)>,
    redis: redis::Client,
    max_active: i64,
    per_minute: i64,
    writes: i64,
}

fn setting(name: &str, default: i64) -> i64 {
    env::var(name)
        .map(|v| {
            v.parse()
                .ok()
                .filter(|n| *n > 0)
                .unwrap_or_else(|| panic!("{name} must be positive"))
        })
        .unwrap_or(default)
}
fn keys(raw: &str) -> Vec<([u8; 32], String)> {
    let mut entries = Vec::new();
    for line in raw.lines().filter(|v| !v.trim().is_empty()) {
        let (name, token) = line.trim().split_once('=').expect("use tenant=key lines");
        assert!(
            !name.is_empty()
                && name.len() <= 64
                && name != "legacy"
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)),
            "invalid tenant id"
        );
        assert!(
            token.len() >= 32 && token.is_ascii() && !token.contains(char::is_whitespace),
            "API keys require at least 32 ASCII characters"
        );
        let hash: [u8; 32] = Sha256::digest(token).into();
        assert!(!entries.iter().any(|(k, _)| k == &hash), "duplicate key");
        entries.push((hash, name.to_owned()));
    }
    assert!(!entries.is_empty(), "configure at least one API key");
    entries
}

impl Access {
    pub fn load() -> Self {
        let path = env::var("API_KEYS_FILE").unwrap_or_else(|_| "/run/secrets/cjr_keys".into());
        let raw = std::fs::read_to_string(path).expect("missing keys file, run scripts/init-keys");
        Self {
            keys: keys(&raw),
            redis: redis::Client::open(
                env::var("REDIS_URL").unwrap_or_else(|_| "redis://redis:6379/0".into()),
            )
            .expect("invalid REDIS_URL"),
            max_active: setting("MAX_ACTIVE_JOBS", 8),
            per_minute: setting("REQUESTS_PER_MINUTE", 1200),
            writes: setting("SUBMISSIONS_PER_MINUTE", 60),
        }
    }
    async fn limit(&self, db: &PgPool, user: &str, write: bool) -> Result<(), ApiError> {
        let (bucket, limit) = if write {
            ("write", self.writes)
        } else {
            ("read", self.per_minute)
        };
        let key = format!("cjr:{bucket}:{user}");
        let window = Utc::now().timestamp() / 60;
        let redis = async {
            let mut conn = self.redis.get_multiplexed_async_connection().await?;
            redis::cmd("EVAL").arg("local n=redis.call('INCR',KEYS[1]); if n==1 then redis.call('EXPIRE',KEYS[1],65) end; return n")
        .arg(1).arg(format!("{key}:{window}")).query_async::<i64>(&mut conn).await
        };
        // Keep outbox admission available during a queue outage, with a separate,
        // bounded fallback window shared by API replicas.
        let count=match tokio::time::timeout(Duration::from_millis(500),redis).await {
       Ok(Ok(n))=>n,
       _=>sqlx::query_scalar::<_,i64>("INSERT INTO quota_fallback (bucket,minute,used) VALUES ($1,$2,1) ON CONFLICT(bucket) DO UPDATE SET minute=$2,used=CASE WHEN quota_fallback.minute=$2 THEN quota_fallback.used+1 ELSE 1 END RETURNING used").bind(key).bind(window).fetch_one(db).await?
    };
        if count > limit {
            return Err(ApiError::Limited("Rate limit exceeded"));
        }
        Ok(())
    }
    // Serialize admissions (including redrives) per owner across replicas.
    // Reconcile outstanding slots with SQL under the same transaction lock.
    // This releases slots after a crash, rollback or cancellation without a janitor.
    pub async fn reserve(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        user: &str,
    ) -> Result<(), ApiError> {
        let count: i64=sqlx::query_scalar("SELECT count(*) FROM jobs WHERE owner=$1 AND status IN ('QUEUED','RUNNING','SCHEDULED')").bind(user).fetch_one(&mut **tx).await?;
        let reserve = async {
            let mut conn = self.redis.get_multiplexed_async_connection().await?;
            redis::cmd("EVAL").arg("redis.call('SET',KEYS[1],ARGV[1],'EX',120); if tonumber(ARGV[1])>=tonumber(ARGV[2]) then return 0 end; return redis.call('INCR',KEYS[1])")
        .arg(1).arg(format!("cjr:active:{user}")).arg(count).arg(self.max_active).query_async::<i64>(&mut conn).await
        };
        let accepted = match tokio::time::timeout(Duration::from_millis(500), reserve).await {
            Ok(Ok(n)) => n > 0,
            _ => count < self.max_active,
        };
        if !accepted {
            return Err(ApiError::Limited("Active job quota reached"));
        }
        Ok(())
    }
}
pub async fn lock(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    user: &str,
) -> Result<(), ApiError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,42))")
        .bind(user)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
pub async fn authenticate(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let token = request
        .headers()
        .get("x-api-key")
        .ok_or(ApiError::Unauthorized)?;
    let hash: [u8; 32] = Sha256::digest(token.as_bytes()).into();
    let tenant = state
        .access
        .keys
        .iter()
        .find(|(key, _)| bool::from(key.ct_eq(&hash)))
        .map(|(_, name)| Tenant(name.clone()))
        .ok_or(ApiError::Unauthorized)?;
    let submit = request.method() == "POST"
        && (matches!(request.uri().path(), "/jobs" | "/jobs/stress")
            || request.uri().path().ends_with("/redrive")
            || request.uri().path().ends_with("/submit")
            || request.uri().path() == "/battles");
    state.access.limit(&state.db, &tenant.0, submit).await?;
    request.headers_mut().remove("x-api-key");
    request.extensions_mut().insert(tenant);
    Ok(next.run(request).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn allows_key_rotation() {
        assert_eq!(
            keys(&format!("a={}\na={}", "1".repeat(32), "2".repeat(32))).len(),
            2
        );
    }
    #[test]
    #[should_panic]
    fn duplicate_credentials_rejected() {
        keys(&format!("a={0}\nb={0}", "1".repeat(32)));
    }
    #[test]
    #[should_panic]
    fn legacy_not_an_account() {
        keys(&format!("legacy={}", "1".repeat(32)));
    }
}
