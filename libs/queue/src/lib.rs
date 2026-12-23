//! Shared queue abstraction for the API and worker.
//!
//! Two backends, one contract:
//! - [`RedisQueue`] (default): three `jobs:{HIGH,MEDIUM,LOW}` lanes +
//!   per-lane processing lists + `jobs:DLQ`, polled HIGH-first. A dequeue
//!   atomically moves the id to a processing list; the worker acknowledges
//!   it only after its database claim, so restarts can recover deliveries.
//! - [`SqsQueue`] (`sqs` feature): one FIFO queue per priority plus a DLQ
//!   queue, polled in the same order.
//!
//! Delivery is at-least-once on both backends, so consumers must treat the
//! PostgreSQL job row as the source of truth (the worker's atomic claim
//! collapses duplicates). The worker acknowledges a message only after a
//! successful atomic claim - a crash before the claim leaves the message
//! for redelivery (SQS) instead of stranding a QUEUED row, and a crash
//! after the claim strands the job in RUNNING, which the reaper rescues.

use async_trait::async_trait;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Debug)]
pub enum QueueError {
    RedisError(String),
    SqsError(String),
    UnknownPriority(String),
    InvalidJobId(String),
}

impl std::fmt::Display for QueueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QueueError::RedisError(msg) => write!(f, "Redis error: {}", msg),
            QueueError::SqsError(msg) => write!(f, "SQS error: {}", msg),
            QueueError::UnknownPriority(msg) => write!(f, "Unknown priority: {}", msg),
            QueueError::InvalidJobId(msg) => write!(f, "Invalid job id in queue: {}", msg),
        }
    }
}

impl std::error::Error for QueueError {}

pub type QueueResult<T> = Result<T, QueueError>;

/// A message taken off the queue. The `receipt` is backend-specific
/// acknowledgement data (`None` for backends that pop atomically).
#[derive(Debug, Clone)]
pub struct QueuedJob {
    pub queue: String,
    pub job_id: Uuid,
    pub receipt: Option<String>,
}

#[async_trait]
pub trait Queue: Send + Sync {
    /// Enqueue a job on a priority lane (`HIGH`, `MEDIUM`, `LOW`).
    async fn enqueue(&self, priority: &str, job_id: Uuid) -> QueueResult<()>;

    /// Take the next job, highest priority first. `wait_secs` bounds how
    /// long an empty queue blocks. `Ok(None)` = timed out, keep polling.
    /// `Err(InvalidJobId)` = a poison message was consumed and discarded;
    /// log it and keep polling.
    async fn dequeue(&self, wait_secs: u64) -> QueueResult<Option<QueuedJob>>;

    /// Confirm a dequeued job (deletes it on backends with redelivery).
    /// Safe to call even when the backend pops atomically. Call only after
    /// the atomic claim succeeds (or fails as a duplicate) - never before
    /// the claim is attempted, so a crash cannot strand an unclaimed job.
    async fn acknowledge(&self, job: &QueuedJob) -> QueueResult<()>;

    /// Recover deliveries left unacknowledged by a previous consumer.
    /// SQS provides this through visibility timeouts, so its implementation
    /// is a no-op.
    async fn recover_unacknowledged(&self) -> QueueResult<usize>;

    /// Park an id whose retries are exhausted for operator inspection.
    async fn push_dlq(&self, job_id: Uuid) -> QueueResult<()>;

    /// Drop a redriven id from the DLQ parking area (best effort; the
    /// database row is the source of truth).
    async fn remove_from_dlq(&self, job_id: Uuid) -> QueueResult<()>;

    /// Fail if the backend is unreachable (used by `/health`).
    async fn health_check(&self) -> QueueResult<()>;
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

/// Available backends, selected with `QUEUE_BACKEND` (`redis` default).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    Redis,
    Sqs,
}

/// Parse `QUEUE_BACKEND`. Anything but `sqs` (case-insensitive) is redis,
/// so a missing or misspelled value can never accidentally hit AWS.
pub fn backend_kind(raw: Option<&str>) -> BackendKind {
    match raw.map(str::to_ascii_lowercase).as_deref() {
        Some("sqs") => BackendKind::Sqs,
        _ => BackendKind::Redis,
    }
}

/// Backend configuration, read from the environment.
#[derive(Debug, Clone)]
pub struct QueueConfig {
    pub backend: BackendKind,
    pub redis_url: String,
    /// Required when `backend == BackendKind::Sqs`.
    pub sqs_high_url: Option<String>,
    pub sqs_medium_url: Option<String>,
    pub sqs_low_url: Option<String>,
    pub sqs_dlq_url: Option<String>,
}

impl QueueConfig {
    pub fn from_env() -> Self {
        Self {
            backend: backend_kind(std::env::var("QUEUE_BACKEND").ok().as_deref()),
            redis_url: std::env::var("REDIS_URL")
                .unwrap_or_else(|_| "redis://localhost:6379/0".into()),
            sqs_high_url: std::env::var("SQS_HIGH_URL").ok(),
            sqs_medium_url: std::env::var("SQS_MEDIUM_URL").ok(),
            sqs_low_url: std::env::var("SQS_LOW_URL").ok(),
            sqs_dlq_url: std::env::var("SQS_DLQ_URL").ok(),
        }
    }
}

/// Build the configured backend. Fails fast at startup on a bad setup
/// rather than silently falling back to local queues.
pub async fn build_from_config(config: &QueueConfig) -> Arc<dyn Queue> {
    match config.backend {
        BackendKind::Redis => {
            let client = redis::Client::open(config.redis_url.as_str()).expect("invalid REDIS_URL");
            Arc::new(RedisQueue::new(client))
        }
        #[cfg(feature = "sqs")]
        BackendKind::Sqs => {
            let aws_config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
            Arc::new(SqsQueue::new(
                aws_sdk_sqs::Client::new(&aws_config),
                config
                    .sqs_high_url
                    .clone()
                    .expect("SQS_HIGH_URL is required when QUEUE_BACKEND=sqs"),
                config
                    .sqs_medium_url
                    .clone()
                    .expect("SQS_MEDIUM_URL is required when QUEUE_BACKEND=sqs"),
                config
                    .sqs_low_url
                    .clone()
                    .expect("SQS_LOW_URL is required when QUEUE_BACKEND=sqs"),
                config
                    .sqs_dlq_url
                    .clone()
                    .expect("SQS_DLQ_URL is required when QUEUE_BACKEND=sqs"),
            ))
        }
        #[cfg(not(feature = "sqs"))]
        BackendKind::Sqs => {
            panic!("QUEUE_BACKEND=sqs requires building with --features sqs")
        }
    }
}

/// Redis implementation of [`Queue`].
pub struct RedisQueue {
    client: redis::Client,
}

impl RedisQueue {
    pub fn new(client: redis::Client) -> Self {
        Self { client }
    }

    fn lane(priority: &str) -> QueueResult<String> {
        if matches!(priority, "HIGH" | "MEDIUM" | "LOW") {
            Ok(format!("jobs:{priority}"))
        } else {
            Err(QueueError::UnknownPriority(priority.to_string()))
        }
    }
}

#[async_trait]
impl Queue for RedisQueue {
    async fn enqueue(&self, priority: &str, job_id: Uuid) -> QueueResult<()> {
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

    async fn dequeue(&self, wait_secs: u64) -> QueueResult<Option<QueuedJob>> {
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
                        receipt: None,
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

    async fn acknowledge(&self, job: &QueuedJob) -> QueueResult<()> {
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

    async fn recover_unacknowledged(&self) -> QueueResult<usize> {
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

    async fn push_dlq(&self, job_id: Uuid) -> QueueResult<()> {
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

    async fn remove_from_dlq(&self, job_id: Uuid) -> QueueResult<()> {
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

    async fn health_check(&self) -> QueueResult<()> {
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

/// SQS implementation of [`Queue`]. Only compiled with the `sqs` feature.
///
/// One FIFO queue per priority lane plus a DLQ queue. FIFO sends carry the
/// job id as both body and message group (each job is its own ordering
/// group, so lanes never head-of-line-block each other). Queues must use
/// content-based deduplication (see `scripts/aws-sqs-setup.ps1`).
#[cfg(feature = "sqs")]
pub struct SqsQueue {
    client: aws_sdk_sqs::Client,
    high_url: String,
    medium_url: String,
    low_url: String,
    dlq_url: String,
}

#[cfg(feature = "sqs")]
impl SqsQueue {
    pub fn new(
        client: aws_sdk_sqs::Client,
        high_url: String,
        medium_url: String,
        low_url: String,
        dlq_url: String,
    ) -> Self {
        Self {
            client,
            high_url,
            medium_url,
            low_url,
            dlq_url,
        }
    }

    fn lane_url(&self, name: &str) -> QueueResult<&str> {
        match name {
            "HIGH" => Ok(&self.high_url),
            "MEDIUM" => Ok(&self.medium_url),
            "LOW" => Ok(&self.low_url),
            _ => Err(QueueError::UnknownPriority(name.to_string())),
        }
    }

    async fn send(&self, url: String, job_id: Uuid) -> QueueResult<()> {
        let id = job_id.to_string();
        self.client
            .send_message()
            .queue_url(url)
            .message_body(id.clone())
            .message_group_id(id)
            // Content-based FIFO deduplication would suppress a legitimate
            // retry/redrive of the same job id for five minutes.
            .message_deduplication_id(Uuid::new_v4().to_string())
            .send()
            .await
            .map_err(|e| QueueError::SqsError(e.to_string()))?;
        Ok(())
    }

    /// Long-poll one lane for a single message.
    async fn poll_lane(
        &self,
        url: &str,
        name: &str,
        wait_secs: u64,
    ) -> QueueResult<Option<QueuedJob>> {
        // SQS caps a single wait at 20s.
        let wait = wait_secs.min(20) as i32;
        let out = self
            .client
            .receive_message()
            .queue_url(url)
            .max_number_of_messages(1)
            .wait_time_seconds(wait)
            .send()
            .await
            .map_err(|e| QueueError::SqsError(e.to_string()))?;
        let mut messages = out.messages.unwrap_or_default();
        match messages.pop() {
            None => Ok(None),
            Some(message) => {
                let body = message.body.unwrap_or_default();
                match body.parse::<Uuid>() {
                    Ok(job_id) => Ok(Some(QueuedJob {
                        queue: name.to_string(),
                        job_id,
                        receipt: message.receipt_handle,
                    })),
                    Err(_) => {
                        // Poison: delete so it stops redelivering, then report.
                        if let Some(receipt) = message.receipt_handle {
                            let _ = self
                                .client
                                .delete_message()
                                .queue_url(url)
                                .receipt_handle(receipt)
                                .send()
                                .await;
                        }
                        Err(QueueError::InvalidJobId(body))
                    }
                }
            }
        }
    }
}

#[cfg(feature = "sqs")]
#[async_trait]
impl Queue for SqsQueue {
    async fn enqueue(&self, priority: &str, job_id: Uuid) -> QueueResult<()> {
        let url = self.lane_url(priority)?.to_string();
        self.send(url, job_id).await
    }

    async fn dequeue(&self, wait_secs: u64) -> QueueResult<Option<QueuedJob>> {
        // Highest priority first. The hot lane waits longest; colder lanes
        // short-poll so an idle cycle stays responsive to new HIGH jobs.
        if let Some(job) = self
            .poll_lane(&self.high_url.clone(), "HIGH", wait_secs)
            .await?
        {
            return Ok(Some(job));
        }
        if let Some(job) = self
            .poll_lane(&self.medium_url.clone(), "MEDIUM", wait_secs.min(2))
            .await?
        {
            return Ok(Some(job));
        }
        if let Some(job) = self
            .poll_lane(&self.low_url.clone(), "LOW", wait_secs.min(1))
            .await?
        {
            return Ok(Some(job));
        }
        Ok(None)
    }

    async fn acknowledge(&self, job: &QueuedJob) -> QueueResult<()> {
        let Some(receipt) = job.receipt.clone() else {
            return Ok(());
        };
        let url = self.lane_url(&job.queue)?.to_string();
        self.client
            .delete_message()
            .queue_url(url)
            .receipt_handle(receipt)
            .send()
            .await
            .map_err(|e| QueueError::SqsError(e.to_string()))?;
        Ok(())
    }

    async fn recover_unacknowledged(&self) -> QueueResult<usize> {
        // SQS returns unacknowledged messages after their visibility timeout.
        Ok(0)
    }

    async fn push_dlq(&self, job_id: Uuid) -> QueueResult<()> {
        let url = self.dlq_url.clone();
        self.send(url, job_id).await
    }

    async fn remove_from_dlq(&self, job_id: Uuid) -> QueueResult<()> {
        // SQS has no delete-by-content: bounded scan, delete matches.
        // Best effort - the database row is the source of truth.
        let target = job_id.to_string();
        for _ in 0..10 {
            let out = self
                .client
                .receive_message()
                .queue_url(self.dlq_url.clone())
                .max_number_of_messages(10)
                .wait_time_seconds(1)
                .send()
                .await
                .map_err(|e| QueueError::SqsError(e.to_string()))?;
            let messages = out.messages.unwrap_or_default();
            if messages.is_empty() {
                break;
            }
            for message in messages {
                let matches = message.body.as_deref() == Some(&target);
                if matches {
                    if let Some(receipt) = message.receipt_handle {
                        let _ = self
                            .client
                            .delete_message()
                            .queue_url(self.dlq_url.clone())
                            .receipt_handle(receipt)
                            .send()
                            .await;
                    }
                }
            }
        }
        Ok(())
    }

    async fn health_check(&self) -> QueueResult<()> {
        use aws_sdk_sqs::types::QueueAttributeName;
        self.client
            .get_queue_attributes()
            .queue_url(self.high_url.clone())
            .attribute_names(QueueAttributeName::ApproximateNumberOfMessages)
            .send()
            .await
            .map_err(|e| QueueError::SqsError(e.to_string()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_defaults_to_redis() {
        assert_eq!(backend_kind(None), BackendKind::Redis);
        assert_eq!(backend_kind(Some("")), BackendKind::Redis);
        assert_eq!(backend_kind(Some("s3")), BackendKind::Redis);
    }

    #[test]
    fn backend_selects_sqs_case_insensitively() {
        assert_eq!(backend_kind(Some("sqs")), BackendKind::Sqs);
        assert_eq!(backend_kind(Some("SQS")), BackendKind::Sqs);
    }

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

    #[test]
    fn config_defaults_to_local_redis() {
        let config = QueueConfig {
            backend: backend_kind(None),
            redis_url: "redis://localhost:6379/0".into(),
            sqs_high_url: None,
            sqs_medium_url: None,
            sqs_low_url: None,
            sqs_dlq_url: None,
        };
        assert_eq!(config.backend, BackendKind::Redis);
        assert!(config.sqs_high_url.is_none());
    }
}
