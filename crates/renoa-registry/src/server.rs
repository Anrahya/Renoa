use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use axum::{
    Json, Router,
    body::Body,
    extract::{Path as RoutePath, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::StreamExt as _;
use renoa_registry_protocol::{
    ARCHIVE_DIGEST_HEADER, ErrorResponse, MAX_PACKAGE_ARCHIVE_BYTES, PACKAGE_MEDIA_TYPE,
    PublishResult, RegistryChanges, RegistryStatus, Sha256Digest,
};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio::{io::AsyncWriteExt as _, net::TcpListener};
use tokio_util::{io::ReaderStream, sync::CancellationToken};

use crate::store::{RegistryError, RegistryStore, VerifiedStagingFile};

const STREAM_BUFFER_BYTES: usize = 64 * 1_024;

#[derive(Clone)]
pub struct Registry {
    store: RegistryStore,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangesQuery {
    #[serde(default)]
    after: u64,
    #[serde(default = "default_change_limit")]
    limit: usize,
}

impl Registry {
    /// Opens or creates one durable registry state directory.
    ///
    /// # Errors
    ///
    /// Returns when its owner-only directories, `SQLite` state, or package blobs are invalid.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, RegistryError> {
        Ok(Self {
            store: RegistryStore::open(root.as_ref())?,
        })
    }

    /// Serves the registry API on an already-bound listener until cancellation.
    ///
    /// # Errors
    ///
    /// Returns when the HTTP server cannot serve or shut down cleanly.
    pub async fn serve(
        self,
        listener: TcpListener,
        shutdown: CancellationToken,
    ) -> Result<(), RegistryError> {
        let router = Router::new()
            .route("/v1/status", get(status))
            .route("/v1/changes", get(changes))
            .route(
                "/v1/packages/{digest}",
                get(download).head(package_exists).put(upload),
            )
            .with_state(Arc::new(self.store));
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
            .map_err(RegistryError::Io)
    }
}

async fn status(State(store): State<Arc<RegistryStore>>) -> Result<Json<RegistryStatus>, ApiError> {
    blocking(move || store.status()).await.map(Json)
}

async fn changes(
    State(store): State<Arc<RegistryStore>>,
    Query(query): Query<ChangesQuery>,
) -> Result<Json<RegistryChanges>, ApiError> {
    blocking(move || store.changes(query.after, query.limit))
        .await
        .map(Json)
}

async fn package_exists(
    State(store): State<Arc<RegistryStore>>,
    RoutePath(digest): RoutePath<String>,
) -> Result<StatusCode, ApiError> {
    let digest =
        Sha256Digest::parse(digest).map_err(|error| ApiError::invalid(error.to_string()))?;
    blocking(move || store.verify_package_exists(&digest)).await?;
    Ok(StatusCode::OK)
}

async fn download(
    State(store): State<Arc<RegistryStore>>,
    RoutePath(digest): RoutePath<String>,
) -> Result<Response, ApiError> {
    let digest =
        Sha256Digest::parse(digest).map_err(|error| ApiError::invalid(error.to_string()))?;
    let (record, file) = blocking(move || store.open_package_blob(&digest)).await?;
    let file = tokio::fs::File::from_std(file);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, PACKAGE_MEDIA_TYPE)
        .header(header::CONTENT_LENGTH, record.archive_bytes())
        .header(ARCHIVE_DIGEST_HEADER, record.archive_digest().as_str())
        .body(Body::from_stream(ReaderStream::with_capacity(
            file,
            STREAM_BUFFER_BYTES,
        )))
        .map_err(ApiError::internal)
}

async fn upload(
    State(store): State<Arc<RegistryStore>>,
    RoutePath(package): RoutePath<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<PublishResult>, ApiError> {
    let package =
        Sha256Digest::parse(package).map_err(|error| ApiError::invalid(error.to_string()))?;
    require_media_type(&headers)?;
    let expected_bytes = content_length(&headers)?;
    let expected_archive = header_digest(&headers)?;
    let mut staging = StagingCleanup::new(store.staging_path());
    let staging_path = staging.path().to_path_buf();
    let Ok(received) = tokio::time::timeout(
        Duration::from_mins(5),
        receive_archive(body, staging_path, &expected_archive, expected_bytes),
    )
    .await
    else {
        staging.discard_now().await;
        return Err(ApiError::timeout());
    };
    let staged = match received {
        Ok(staged) => {
            // Ownership of the staging file transfers to `VerifiedStagingFile`,
            // which deletes any unconsumed file on drop.
            staging.disarm();
            staged
        }
        Err(error) => {
            staging.discard_now().await;
            return Err(error);
        }
    };
    blocking(move || store.publish(&package, staged))
        .await
        .map(Json)
}

/// Removes an in-progress upload's staging file if `receive_archive` fails,
/// times out, or is cancelled by a dropped HTTP request future.
struct StagingCleanup {
    path: Option<PathBuf>,
}

impl StagingCleanup {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn path(&self) -> &Path {
        self.path.as_deref().unwrap_or_else(|| Path::new(""))
    }

    fn disarm(&mut self) {
        self.path = None;
    }

    async fn discard_now(mut self) {
        if let Some(path) = self.path.take() {
            discard(&path).await;
        }
    }
}

impl Drop for StagingCleanup {
    fn drop(&mut self) {
        if let Some(path) = self.path.take()
            && let Err(error) = RegistryStore::discard_staging(&path)
        {
            eprintln!("renoa-registry: staging cleanup on cancel failed: {error}");
        }
    }
}

async fn receive_archive(
    body: Body,
    path: PathBuf,
    expected_digest: &Sha256Digest,
    expected_bytes: u64,
) -> Result<VerifiedStagingFile, ApiError> {
    let file = tokio::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .await
        .map_err(ApiError::internal)?;
    let mut writer = tokio::io::BufWriter::with_capacity(STREAM_BUFFER_BYTES, file);
    let mut stream = body.into_data_stream();
    let mut bytes = 0_u64;
    let mut hasher = Sha256::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(ApiError::invalid)?;
        bytes = bytes
            .checked_add(u64::try_from(chunk.len()).map_err(ApiError::invalid)?)
            .ok_or_else(|| ApiError::invalid("archive byte count overflowed"))?;
        if bytes > MAX_PACKAGE_ARCHIVE_BYTES {
            return Err(ApiError::invalid(format!(
                "archive exceeds {MAX_PACKAGE_ARCHIVE_BYTES} bytes"
            )));
        }
        if bytes > expected_bytes {
            return Err(ApiError::invalid(
                "archive body differs from its declared length or digest",
            ));
        }
        hasher.update(&chunk);
        writer.write_all(&chunk).await.map_err(ApiError::internal)?;
    }
    if bytes == 0 {
        return Err(ApiError::invalid("archive body must not be empty"));
    }
    let observed_digest = Sha256Digest::parse(hex(&hasher.finalize()))
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if bytes != expected_bytes || &observed_digest != expected_digest {
        return Err(ApiError::invalid(
            "archive body differs from its declared length or digest",
        ));
    }
    writer.flush().await.map_err(ApiError::internal)?;
    let file = writer.into_inner();
    file.sync_all().await.map_err(ApiError::internal)?;
    drop(file);
    VerifiedStagingFile::from_verified_upload(path, observed_digest, bytes).map_err(ApiError::from)
}

fn require_media_type(headers: &HeaderMap) -> Result<(), ApiError> {
    let media_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    if media_type == Some(PACKAGE_MEDIA_TYPE) {
        Ok(())
    } else {
        Err(ApiError::invalid(format!(
            "content-type must be {PACKAGE_MEDIA_TYPE}"
        )))
    }
}

fn content_length(headers: &HeaderMap) -> Result<u64, ApiError> {
    let length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or_else(|| ApiError::invalid("a valid content-length header is required"))?;
    if (1..=MAX_PACKAGE_ARCHIVE_BYTES).contains(&length) {
        Ok(length)
    } else {
        Err(ApiError::invalid(format!(
            "content-length must be between 1 and {MAX_PACKAGE_ARCHIVE_BYTES}"
        )))
    }
}

fn header_digest(headers: &HeaderMap) -> Result<Sha256Digest, ApiError> {
    let value = headers
        .get(ARCHIVE_DIGEST_HEADER)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| ApiError::invalid(format!("{ARCHIVE_DIGEST_HEADER} is required")))?;
    Sha256Digest::parse(value.to_owned()).map_err(|error| ApiError::invalid(error.to_string()))
}

async fn discard(path: &Path) {
    let path = path.to_path_buf();
    match tokio::task::spawn_blocking(move || RegistryStore::discard_staging(&path)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => eprintln!("renoa-registry: staging cleanup failed: {error}"),
        Err(error) => eprintln!("renoa-registry: failed to join staging cleanup: {error}"),
    }
}

async fn blocking<T, F>(operation: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, RegistryError> + Send + 'static,
{
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(RegistryError::from)?
        .map_err(ApiError::from)
}

const fn default_change_limit() -> usize {
    100
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(char::from(HEX[(byte >> 4) as usize]));
        output.push(char::from(HEX[(byte & 0x0f) as usize]));
    }
    output
}

struct ApiError {
    status: StatusCode,
    code: &'static str,
    public: String,
    internal: Option<String>,
}

impl ApiError {
    fn invalid(error: impl std::fmt::Display) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_request",
            public: error.to_string(),
            internal: None,
        }
    }

    fn internal(error: impl std::fmt::Display) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal",
            public: "registry storage failed".to_owned(),
            internal: Some(error.to_string()),
        }
    }

    fn timeout() -> Self {
        Self {
            status: StatusCode::REQUEST_TIMEOUT,
            code: "timeout",
            public: "package upload exceeded five minutes".to_owned(),
            internal: None,
        }
    }
}

impl From<RegistryError> for ApiError {
    fn from(error: RegistryError) -> Self {
        match error {
            RegistryError::InvalidRequest(message) => Self::invalid(message),
            RegistryError::NotFound => Self {
                status: StatusCode::NOT_FOUND,
                code: "not_found",
                public: "package was not found".to_owned(),
                internal: None,
            },
            RegistryError::Conflict(message) => Self {
                status: StatusCode::CONFLICT,
                code: "conflict",
                public: message,
                internal: None,
            },
            other => Self::internal(other),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if let Some(internal) = self.internal {
            eprintln!("renoa-registry: {internal}");
        }
        (
            self.status,
            Json(ErrorResponse::new(self.code, self.public)),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::StatusCode};
    use renoa_registry_protocol::Sha256Digest;
    use sha2::{Digest as _, Sha256};

    use super::{Registry, hex, receive_archive};

    #[test]
    fn registry_identity_survives_reopen() {
        let directory = tempfile::tempdir().expect("temporary registry");
        let first = Registry::open(directory.path()).expect("create registry");
        let first_id = first.store.status().expect("first status").registry_id();
        assert!(Registry::open(directory.path()).is_err());
        drop(first);

        let stale = directory
            .path()
            .join("staging")
            .join("upload-9b2aa6e3-30e6-497c-bcd9-e658324504fb.tar");
        std::fs::write(&stale, b"interrupted upload").expect("write stale upload");
        let orphan = directory.path().join("blobs").join("a".repeat(64));
        std::fs::write(&orphan, b"unacknowledged blob").expect("write orphan blob");

        let second = Registry::open(directory.path()).expect("reopen registry");
        assert!(!stale.exists());
        assert!(!orphan.exists());
        assert_eq!(
            second.store.status().expect("second status").registry_id(),
            first_id
        );
    }

    #[tokio::test]
    async fn receive_archive_rejects_body_exceeding_declared_length() {
        let directory = tempfile::tempdir().expect("temporary staging");
        let staging = directory.path().join("upload-oversized.tar");
        let chunks = vec![
            Ok::<_, std::io::Error>(vec![b'x'; 64 * 1_024]),
            Ok(vec![b'y'; 64 * 1_024]),
            Ok(vec![b'z'; 64 * 1_024]),
        ];
        let mut full = Vec::with_capacity(192 * 1_024);
        for byte in *b"xyz" {
            full.extend(std::iter::repeat_n(byte, 64 * 1_024));
        }
        let expected_digest =
            Sha256Digest::parse(hex(&Sha256::digest(&full))).expect("valid digest");

        let Err(error) = receive_archive(
            Body::from_stream(futures_util::stream::iter(chunks)),
            staging.clone(),
            &expected_digest,
            4,
        )
        .await
        else {
            panic!("receive_archive must fail fast when body exceeds declared Content-Length");
        };
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            std::fs::metadata(&staging).expect("staging file").len(),
            0,
            "receive_archive must reject oversized chunks before writing them"
        );
    }

    #[test]
    fn staging_cleanup_removes_file_when_dropped_without_disarm() {
        let directory = tempfile::tempdir().expect("temporary staging");
        let path = directory.path().join("upload-cancelled.tar");
        std::fs::write(&path, b"partial upload").expect("write partial staging file");
        let guard = super::StagingCleanup::new(path.clone());
        drop(guard);
        assert!(
            !path.exists(),
            "dropping StagingCleanup on cancelled upload must delete the staging file"
        );
    }
}
