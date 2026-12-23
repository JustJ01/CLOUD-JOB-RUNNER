//! Shared artifact storage for the API and worker.
//!
//! Two backends, one contract:
//! - [`LocalStorage`] (default): artifacts stay inline in PostgreSQL.
//! - [`S3Storage`] (`s3` feature): payloads larger than a threshold are
//!   offloaded to S3; small payloads stay inline. A job's outputs always
//!   live together (both inline or both in S3) so readers never mix sources.

use async_trait::async_trait;
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug)]
pub enum StorageError {
    DatabaseError(String),
    S3Error(String),
    NotFound,
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StorageError::DatabaseError(msg) => write!(f, "Database error: {}", msg),
            StorageError::S3Error(msg) => write!(f, "S3 error: {}", msg),
            StorageError::NotFound => write!(f, "Not found"),
        }
    }
}

impl std::error::Error for StorageError {}

pub type StorageResult<T> = Result<T, StorageError>;

/// Storage abstraction for job artifacts.
///
/// Returning `Ok(None)` from a `store_*` call means "kept inline in
/// PostgreSQL" (no storage key). `Ok(Some(key))` means "offloaded, fetch
/// with this key".
#[async_trait]
pub trait Storage: Send + Sync {
    /// Store job source code, returns storage key.
    async fn store_code(&self, job_id: Uuid, code: &str) -> StorageResult<Option<String>>;

    /// Retrieve job source code by storage key.
    async fn retrieve_code(&self, job_id: Uuid, key: Option<&str>) -> StorageResult<String>;

    /// Remove source code that was uploaded but could not be linked to a
    /// committed job row. Local inline storage has nothing to remove.
    async fn delete_code(&self, key: Option<&str>) -> StorageResult<()>;

    /// Store job outputs (stdout/stderr), returns storage keys.
    /// Policy: both outputs live together (both inline or both offloaded).
    async fn store_output(
        &self,
        job_id: Uuid,
        stdout: &str,
        stderr: &str,
    ) -> StorageResult<(Option<String>, Option<String>)>;

    /// Retrieve job outputs by storage keys.
    async fn retrieve_output(
        &self,
        job_id: Uuid,
        stdout_key: Option<&str>,
        stderr_key: Option<&str>,
    ) -> StorageResult<(String, String)>;
}

/// Available backends, selected with `STORAGE_BACKEND` (`local` default).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    Local,
    S3,
}

/// Parse `STORAGE_BACKEND`. Anything but `s3` (case-insensitive) is local,
/// so a missing or misspelled value can never accidentally hit AWS.
pub fn backend_kind(raw: Option<&str>) -> BackendKind {
    match raw.map(str::to_ascii_lowercase).as_deref() {
        Some("s3") => BackendKind::S3,
        _ => BackendKind::Local,
    }
}

/// Payloads at or above this size are offloaded when the S3 backend is used.
pub fn should_offload(len: usize, threshold: usize) -> bool {
    len >= threshold
}

/// S3 object key for a job's source code.
pub fn code_key(job_id: &Uuid) -> String {
    format!("jobs/{job_id}/code")
}

/// S3 object key for a job's stdout.
pub fn stdout_key(job_id: &Uuid) -> String {
    format!("jobs/{job_id}/stdout")
}

/// S3 object key for a job's stderr.
pub fn stderr_key(job_id: &Uuid) -> String {
    format!("jobs/{job_id}/stderr")
}

/// Parse `S3_THRESHOLD_BYTES`, falling back to 32 KiB on missing/invalid input.
pub fn parse_threshold(raw: Option<&str>) -> usize {
    raw.and_then(|v| v.parse().ok()).unwrap_or(32 * 1024)
}

/// Backend configuration, read from the environment.
#[derive(Debug, Clone)]
pub struct StorageConfig {
    pub backend: BackendKind,
    /// Required when `backend == BackendKind::S3`.
    pub bucket: Option<String>,
    /// Offload threshold in bytes (`S3_THRESHOLD_BYTES`, default 32 KiB).
    pub threshold: usize,
}

impl StorageConfig {
    pub fn from_env() -> Self {
        Self {
            backend: backend_kind(std::env::var("STORAGE_BACKEND").ok().as_deref()),
            bucket: std::env::var("S3_BUCKET").ok(),
            threshold: parse_threshold(std::env::var("S3_THRESHOLD_BYTES").ok().as_deref()),
        }
    }
}

/// Local storage implementation (uses PostgreSQL TEXT columns).
pub struct LocalStorage {
    db: sqlx::PgPool,
}

impl LocalStorage {
    pub fn new(db: sqlx::PgPool) -> Self {
        Self { db }
    }
}

#[async_trait]
impl Storage for LocalStorage {
    async fn store_code(&self, _job_id: Uuid, _code: &str) -> StorageResult<Option<String>> {
        // Code is already stored in PostgreSQL by the API.
        Ok(None)
    }

    async fn retrieve_code(&self, job_id: Uuid, _key: Option<&str>) -> StorageResult<String> {
        let row = sqlx::query("SELECT code FROM jobs WHERE id = $1")
            .bind(job_id)
            .fetch_optional(&self.db)
            .await
            .map_err(|e| StorageError::DatabaseError(e.to_string()))?;

        match row {
            Some(row) => {
                let code: String = row
                    .try_get("code")
                    .map_err(|e| StorageError::DatabaseError(e.to_string()))?;
                Ok(code)
            }
            None => Err(StorageError::NotFound),
        }
    }

    async fn delete_code(&self, _key: Option<&str>) -> StorageResult<()> {
        Ok(())
    }

    async fn store_output(
        &self,
        _job_id: Uuid,
        _stdout: &str,
        _stderr: &str,
    ) -> StorageResult<(Option<String>, Option<String>)> {
        // Outputs are stored inline in PostgreSQL by the worker.
        Ok((None, None))
    }

    async fn retrieve_output(
        &self,
        job_id: Uuid,
        _stdout_key: Option<&str>,
        _stderr_key: Option<&str>,
    ) -> StorageResult<(String, String)> {
        let row = sqlx::query("SELECT stdout, stderr FROM jobs WHERE id = $1")
            .bind(job_id)
            .fetch_optional(&self.db)
            .await
            .map_err(|e| StorageError::DatabaseError(e.to_string()))?;

        match row {
            Some(row) => {
                let stdout: Option<String> = row
                    .try_get("stdout")
                    .map_err(|e| StorageError::DatabaseError(e.to_string()))?;
                let stderr: Option<String> = row
                    .try_get("stderr")
                    .map_err(|e| StorageError::DatabaseError(e.to_string()))?;
                Ok((stdout.unwrap_or_default(), stderr.unwrap_or_default()))
            }
            None => Err(StorageError::NotFound),
        }
    }
}

/// S3 storage implementation. Only compiled with the `s3` feature so the
/// default build stays light (the AWS SDK pulls in hundreds of crates).
#[cfg(feature = "s3")]
pub struct S3Storage {
    client: aws_sdk_s3::Client,
    bucket: String,
    threshold: usize,
}

#[cfg(feature = "s3")]
impl S3Storage {
    pub fn new(client: aws_sdk_s3::Client, bucket: String, threshold: usize) -> Self {
        Self {
            client,
            bucket,
            threshold,
        }
    }

    async fn put(&self, key: &str, body: &str) -> StorageResult<()> {
        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .body(body.as_bytes().to_vec().into())
            .send()
            .await
            .map_err(|e| StorageError::S3Error(e.to_string()))?;
        Ok(())
    }

    async fn get(&self, key: &str) -> StorageResult<String> {
        let out = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .map_err(|e| StorageError::S3Error(e.to_string()))?;
        let bytes = out
            .body
            .collect()
            .await
            .map_err(|e| StorageError::S3Error(e.to_string()))?;
        String::from_utf8(bytes.to_vec()).map_err(|e| StorageError::S3Error(e.to_string()))
    }

    async fn delete(&self, key: &str) -> StorageResult<()> {
        self.client
            .delete_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .map_err(|e| StorageError::S3Error(e.to_string()))?;
        Ok(())
    }
}

#[cfg(feature = "s3")]
#[async_trait]
impl Storage for S3Storage {
    async fn store_code(&self, job_id: Uuid, code: &str) -> StorageResult<Option<String>> {
        if !should_offload(code.len(), self.threshold) {
            return Ok(None);
        }
        let key = code_key(&job_id);
        self.put(&key, code).await?;
        Ok(Some(key))
    }

    async fn retrieve_code(&self, _job_id: Uuid, key: Option<&str>) -> StorageResult<String> {
        match key {
            Some(key) => self.get(key).await,
            None => Err(StorageError::NotFound),
        }
    }

    async fn delete_code(&self, key: Option<&str>) -> StorageResult<()> {
        match key {
            Some(key) => self.delete(key).await,
            None => Ok(()),
        }
    }

    async fn store_output(
        &self,
        job_id: Uuid,
        stdout: &str,
        stderr: &str,
    ) -> StorageResult<(Option<String>, Option<String>)> {
        // Atomic policy: offload both or neither, so readers never mix sources.
        if !should_offload(stdout.len(), self.threshold)
            && !should_offload(stderr.len(), self.threshold)
        {
            return Ok((None, None));
        }
        let out_key = stdout_key(&job_id);
        let err_key = stderr_key(&job_id);
        self.put(&out_key, stdout).await?;
        if let Err(error) = self.put(&err_key, stderr).await {
            // Keep the two-object policy atomic from the caller's point of
            // view. A best-effort rollback prevents a lone stdout object.
            let _ = self.delete(&out_key).await;
            return Err(error);
        }
        Ok((Some(out_key), Some(err_key)))
    }

    async fn retrieve_output(
        &self,
        _job_id: Uuid,
        stdout_key: Option<&str>,
        stderr_key: Option<&str>,
    ) -> StorageResult<(String, String)> {
        // Defensive defaults: under the atomic store policy both keys are
        // always present together, but tolerate a missing half.
        let stdout = match stdout_key {
            Some(key) => self.get(key).await?,
            None => String::new(),
        };
        let stderr = match stderr_key {
            Some(key) => self.get(key).await?,
            None => String::new(),
        };
        Ok((stdout, stderr))
    }
}

/// Build the configured backend. Fails fast at startup on a bad S3 setup
/// rather than silently falling back to local storage.
pub async fn build_from_config(config: StorageConfig, db: &sqlx::PgPool) -> Arc<dyn Storage> {
    match config.backend {
        BackendKind::Local => Arc::new(LocalStorage::new(db.clone())),
        #[cfg(feature = "s3")]
        BackendKind::S3 => {
            let bucket = config
                .bucket
                .clone()
                .expect("S3_BUCKET is required when STORAGE_BACKEND=s3");
            let aws_config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
            Arc::new(S3Storage::new(
                aws_sdk_s3::Client::new(&aws_config),
                bucket,
                config.threshold,
            ))
        }
        #[cfg(not(feature = "s3"))]
        BackendKind::S3 => {
            panic!("STORAGE_BACKEND=s3 requires building with --features s3")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_defaults_to_local() {
        assert_eq!(backend_kind(None), BackendKind::Local);
        assert_eq!(backend_kind(Some("")), BackendKind::Local);
        assert_eq!(backend_kind(Some("redis")), BackendKind::Local);
    }

    #[test]
    fn backend_selects_s3_case_insensitively() {
        assert_eq!(backend_kind(Some("s3")), BackendKind::S3);
        assert_eq!(backend_kind(Some("S3")), BackendKind::S3);
    }

    #[test]
    fn offload_threshold_is_inclusive() {
        assert!(!should_offload(0, 100));
        assert!(!should_offload(99, 100));
        assert!(should_offload(100, 100));
        assert!(should_offload(10_000, 100));
    }

    #[test]
    fn keys_are_namespaced_per_job() {
        let id: Uuid = "550e8400-e29b-41d4-a716-446655440000".parse().unwrap();
        assert_eq!(
            code_key(&id),
            "jobs/550e8400-e29b-41d4-a716-446655440000/code"
        );
        assert_eq!(
            stdout_key(&id),
            "jobs/550e8400-e29b-41d4-a716-446655440000/stdout"
        );
        assert_eq!(
            stderr_key(&id),
            "jobs/550e8400-e29b-41d4-a716-446655440000/stderr"
        );
    }

    #[test]
    fn threshold_parsing_falls_back() {
        assert_eq!(parse_threshold(None), 32 * 1024);
        assert_eq!(parse_threshold(Some("")), 32 * 1024);
        assert_eq!(parse_threshold(Some("not-a-number")), 32 * 1024);
        assert_eq!(parse_threshold(Some("1024")), 1024);
        assert_eq!(parse_threshold(Some("0")), 0);
    }
}
