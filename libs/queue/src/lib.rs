//! Redis priority lanes with atomic transfer to processing lists.
//! Workers acknowledge messages only after attempting a database claim.
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Debug)]
pub enum QueueError {
    RedisError(String),
    UnknownPriority(String),
    InvalidJobId(String),
}

impl std::fmt::Display for QueueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QueueError::RedisError(msg) => write!(f, "Redis error: {}", msg),
            QueueError::UnknownPriority(msg) => write!(f, "Unknown priority: {}", msg),
            QueueError::InvalidJobId(msg) => write!(f, "Invalid job id in queue: {}", msg),
        }
    }
}

impl std::error::Error for QueueError {}

pub type QueueResult<T> = Result<T, QueueError>;

#[derive(Debug, Clone)]
pub struct QueuedJob {
    pub queue: String,
    pub job_id: Uuid,
}

/// Redis list names in poll order (highest priority first).
pub fn priority_queues() -> [&'static str; 3] {
    ["jobs:HIGH", "jobs:MEDIUM", "jobs:LOW"]
}

/// Redis list backing the dead-letter parking area.
pub fn dlq_queue() -> &'static str {
    "jobs:DLQ"
}

/// Redis processing list for a priority lane.
pub fn processing_queue(priority: &str) -> QueueResult<String> {
    if matches!(priority, "HIGH" | "MEDIUM" | "LOW") {
        Ok(format!("jobs:PROCESSING:{priority}"))
    } else {
        Err(QueueError::UnknownPriority(priority.to_string()))
    }
}

#[derive(Clone)]
pub struct RedisQueue {
    client: redis::Client,
}

impl RedisQueue {
    pub fn from_env() -> Self {
        let url = std::env::var("REDIS_URL").unwrap_or_else(|_| "redis://localhost:6379/0".into());
        Self {
            client: redis::Client::open(url).expect("invalid REDIS_URL"),
        }
    }

    fn lane(priority: &str) -> QueueResult<String> {
        if matches!(priority, "HIGH" | "MEDIUM" | "LOW") {
            Ok(format!("jobs:{priority}"))
        } else {
            Err(QueueError::UnknownPriority(priority.to_string()))
        }
    }
    pub async fn enqueue(&self, priority: &str, job_id: Uuid) -> QueueResult<()> {
        let mut conn = self
            .client
            .get_multiplexed_async_connection()
            .await
            .map_err(|e| QueueError::RedisError(e.to_string()))?;
        let _: usize = redis::cmd("EVAL")
            .arg("redis.call('ZADD',KEYS[2],'NX',redis.call('TIME')[1],ARGV[1]); return redis.call('LPUSH',KEYS[1],ARGV[1])")
            .arg(2).arg(Self::lane(priority)?).arg("jobs:age")
            .arg(job_id.to_string())
            .query_async(&mut conn)
            .await
            .map_err(|e| QueueError::RedisError(e.to_string()))?;
        Ok(())
    }

    pub async fn dequeue(&self, wait_secs: u64) -> QueueResult<Option<QueuedJob>> {
        let mut conn = self
            .client
            .get_multiplexed_async_connection()
            .await
            .map_err(|e| QueueError::RedisError(e.to_string()))?;
        // Redis has no blocking multi-lane RPOPLPUSH. This short Lua script
        // checks lanes in priority order and atomically moves one id into
        // the matching processing list. Polling preserves the bounded wait
        // contract while eliminating BRPOP's dequeue/claim loss window.
        const TAKE: &str = r#"
            local lane, oldest, now = nil, nil, tonumber(redis.call('TIME')[1])
            for i = 1, 3 do
                local id = redis.call('LINDEX',KEYS[i],-1)
                if id then
                    lane = lane or i
                    local t = tonumber(redis.call('ZSCORE',KEYS[7],id)) or 0
                    if now-t >= tonumber(ARGV[4]) and (not oldest or t < oldest) then
                        oldest, lane = t, i
                    end
                end
            end
            if not lane then return nil end
            local id=redis.call('RPOP',KEYS[lane])
            redis.call('ZREM',KEYS[7],id)
            redis.call('LPUSH',KEYS[lane+3],id)
            return {ARGV[lane],id}
        "#;
        let started = Instant::now();
        let limit = Duration::from_secs(wait_secs);
        let found: Option<(String, String)> = loop {
            let found: Option<(String, String)> = redis::cmd("EVAL")
                .arg(TAKE)
                .arg(7)
                .arg(priority_queues()[0])
                .arg(priority_queues()[1])
                .arg(priority_queues()[2])
                .arg(processing_queue("HIGH")?)
                .arg(processing_queue("MEDIUM")?)
                .arg(processing_queue("LOW")?)
                .arg("jobs:age")
                .arg("HIGH")
                .arg("MEDIUM")
                .arg("LOW")
                .arg(
                    std::env::var("PRIORITY_AGING_SECONDS")
                        .ok()
                        .and_then(|v| v.parse::<u64>().ok())
                        .unwrap_or(30),
                )
                .query_async(&mut conn)
                .await
                .map_err(|e| QueueError::RedisError(e.to_string()))?;
            if found.is_some() || started.elapsed() >= limit {
                break found;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        match found {
            None => Ok(None),
            Some((name, raw_id)) => {
                match raw_id.parse::<Uuid>() {
                    Ok(job_id) => Ok(Some(QueuedJob {
                        queue: name,
                        job_id,
                    })),
                    Err(_) => {
                        // The atomic move parked the poison id; remove it so
                        // it cannot be recovered on restart.
                        let _: i64 = redis::cmd("LREM")
                            .arg(processing_queue(&name)?)
                            .arg(1)
                            .arg(&raw_id)
                            .query_async(&mut conn)
                            .await
                            .map_err(|e| QueueError::RedisError(e.to_string()))?;
                        Err(QueueError::InvalidJobId(raw_id))
                    }
                }
            }
        }
    }

    pub async fn acknowledge(&self, job: &QueuedJob) -> QueueResult<()> {
        let mut conn = self
            .client
            .get_multiplexed_async_connection()
            .await
            .map_err(|e| QueueError::RedisError(e.to_string()))?;
        let _: i64 = redis::cmd("LREM")
            .arg(processing_queue(&job.queue)?)
            .arg(1)
            .arg(job.job_id.to_string())
            .query_async(&mut conn)
            .await
            .map_err(|e| QueueError::RedisError(e.to_string()))?;
        Ok(())
    }

    pub async fn recover_unacknowledged(&self) -> QueueResult<usize> {
        let mut conn = self
            .client
            .get_multiplexed_async_connection()
            .await
            .map_err(|e| QueueError::RedisError(e.to_string()))?;
        let mut recovered = 0;
        for priority in ["HIGH", "MEDIUM", "LOW"] {
            let source = processing_queue(priority)?;
            let destination = Self::lane(priority)?;
            loop {
                let moved: Option<String> = redis::cmd("RPOPLPUSH")
                    .arg(&source)
                    .arg(&destination)
                    .query_async(&mut conn)
                    .await
                    .map_err(|e| QueueError::RedisError(e.to_string()))?;
                if moved.is_none() {
                    break;
                }
                recovered += 1;
            }
        }
        Ok(recovered)
    }

    pub async fn push_dlq(&self, job_id: Uuid) -> QueueResult<()> {
        let mut conn = self
            .client
            .get_multiplexed_async_connection()
            .await
            .map_err(|e| QueueError::RedisError(e.to_string()))?;
        let _: usize = redis::cmd("LPUSH")
            .arg(dlq_queue())
            .arg(job_id.to_string())
            .query_async(&mut conn)
            .await
            .map_err(|e| QueueError::RedisError(e.to_string()))?;
        Ok(())
    }

    pub async fn remove_from_dlq(&self, job_id: Uuid) -> QueueResult<()> {
        let mut conn = self
            .client
            .get_multiplexed_async_connection()
            .await
            .map_err(|e| QueueError::RedisError(e.to_string()))?;
        let _: i64 = redis::cmd("LREM")
            .arg(dlq_queue())
            .arg(0)
            .arg(job_id.to_string())
            .query_async(&mut conn)
            .await
            .map_err(|e| QueueError::RedisError(e.to_string()))?;
        Ok(())
    }

    pub async fn health_check(&self) -> QueueResult<()> {
        let mut conn = self
            .client
            .get_multiplexed_async_connection()
            .await
            .map_err(|e| QueueError::RedisError(e.to_string()))?;
        let _: String = redis::cmd("PING")
            .query_async(&mut conn)
            .await
            .map_err(|e| QueueError::RedisError(e.to_string()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lanes_poll_high_first() {
        assert_eq!(priority_queues(), ["jobs:HIGH", "jobs:MEDIUM", "jobs:LOW"]);
        assert_eq!(dlq_queue(), "jobs:DLQ");
        assert_eq!(processing_queue("HIGH").unwrap(), "jobs:PROCESSING:HIGH");
        assert!(processing_queue("INVALID").is_err());
    }

    #[test]
    fn redis_rejects_unknown_priority_before_io() {
        assert!(RedisQueue::lane("urgent").is_err());
    }
}
