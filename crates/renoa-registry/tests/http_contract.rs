use std::path::Path;

use renoa_registry::Registry;
use renoa_registry_protocol::{
    ARCHIVE_DIGEST_HEADER, ErrorResponse, PACKAGE_MEDIA_TYPE, PublishDisposition, PublishResult,
    RegistryChanges, RegistryStatus,
};
use reqwest::{Client, StatusCode, header};
use sha2::{Digest as _, Sha256};
use tokio::{net::TcpListener, task::JoinHandle};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn publication_is_idempotent_conflict_safe_and_durable() {
    let directory = tempfile::tempdir().expect("temporary registry");
    let server = RunningRegistry::start(directory.path()).await;
    let client = Client::new();
    let package = "a".repeat(64);
    let first_body = b"first deterministic archive";

    let first = publish(&client, server.origin(), &package, first_body, None)
        .await
        .error_for_status()
        .expect("publish package")
        .json::<PublishResult>()
        .await
        .expect("decode publication");
    assert_eq!(first.disposition(), PublishDisposition::Published);
    assert_eq!(first.revision(), 1);

    let duplicate = publish(&client, server.origin(), &package, first_body, None)
        .await
        .error_for_status()
        .expect("repeat exact package")
        .json::<PublishResult>()
        .await
        .expect("decode duplicate publication");
    assert_eq!(duplicate.disposition(), PublishDisposition::Existing);
    assert_eq!(duplicate.revision(), 1);

    let conflict = publish(
        &client,
        server.origin(),
        &package,
        b"different archive",
        None,
    )
    .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let conflict = conflict
        .json::<ErrorResponse>()
        .await
        .expect("decode conflict");
    assert_eq!(conflict.code(), "conflict");

    let bad_digest = publish(
        &client,
        server.origin(),
        &"b".repeat(64),
        b"untrusted archive",
        Some("c".repeat(64)),
    )
    .await;
    assert_eq!(bad_digest.status(), StatusCode::BAD_REQUEST);
    assert_eq!(server.status().await.current_revision(), 1);

    let changes = client
        .get(format!("{}v1/changes?after=0&limit=100", server.origin()))
        .send()
        .await
        .expect("request changes")
        .error_for_status()
        .expect("successful changes")
        .json::<RegistryChanges>()
        .await
        .expect("decode changes");
    assert_eq!(changes.packages().len(), 1);
    assert_eq!(changes.packages()[0].package_digest().as_str(), package);
    let registry_id = changes.registry_id();

    server.stop().await;
    let restarted = RunningRegistry::start(directory.path()).await;
    let status = restarted.status().await;
    assert_eq!(status.registry_id(), registry_id);
    assert_eq!(status.current_revision(), 1);
    let downloaded = client
        .get(format!("{}v1/packages/{package}", restarted.origin()))
        .send()
        .await
        .expect("download package")
        .error_for_status()
        .expect("successful download")
        .bytes()
        .await
        .expect("read package");
    assert_eq!(downloaded.as_ref(), first_body);
    restarted.stop().await;
}

#[tokio::test]
async fn head_get_and_deduplicated_publish_leave_no_staging_residue() {
    let directory = tempfile::tempdir().expect("temporary registry");
    let server = RunningRegistry::start(directory.path()).await;
    let client = Client::new();
    let package_a = "1".repeat(64);
    let package_b = "2".repeat(64);
    let unknown = "f".repeat(64);
    let payload = b"shared deterministic package archive bytes";
    let archive_digest = hex(&Sha256::digest(payload));

    let first = publish_ok(&client, server.origin(), &package_a, payload).await;
    assert_eq!(first.disposition(), PublishDisposition::Published);
    assert_eq!(first.revision(), 1);

    assert_eq!(
        client
            .head(format!("{}v1/packages/{package_a}", server.origin()))
            .send()
            .await
            .expect("HEAD existing package")
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .head(format!("{}v1/packages/{unknown}", server.origin()))
            .send()
            .await
            .expect("HEAD unknown package")
            .status(),
        StatusCode::NOT_FOUND
    );

    let get_ok = client
        .get(format!("{}v1/packages/{package_a}", server.origin()))
        .send()
        .await
        .expect("GET existing package");
    assert_eq!(get_ok.status(), StatusCode::OK);
    assert_eq!(
        get_ok
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some(PACKAGE_MEDIA_TYPE)
    );
    assert_eq!(
        get_ok
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok()),
        Some(payload.len().to_string().as_str())
    );
    assert_eq!(
        get_ok
            .headers()
            .get(ARCHIVE_DIGEST_HEADER)
            .and_then(|value| value.to_str().ok()),
        Some(archive_digest.as_str())
    );
    assert_eq!(
        get_ok.bytes().await.expect("download bytes").as_ref(),
        payload
    );

    // Publishing a second package_digest with identical archive bytes adopts
    // the deduplicated blob and leaves no staging residue.
    let second = publish_ok(&client, server.origin(), &package_b, payload).await;
    assert_eq!(second.disposition(), PublishDisposition::Published);
    assert_eq!(second.revision(), 2);

    // Conflict and bad-digest rejections also leave no staging residue.
    let conflict = publish(&client, server.origin(), &package_a, b"other bytes", None).await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let mismatch = publish(
        &client,
        server.origin(),
        &"3".repeat(64),
        b"bad digest payload",
        Some("0".repeat(64)),
    )
    .await;
    assert_eq!(mismatch.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        std::fs::read_dir(directory.path().join("staging"))
            .expect("read staging dir")
            .count(),
        0,
        "deduplicated and rejected uploads must leave staging empty"
    );

    let downloaded_b = client
        .get(format!("{}v1/packages/{package_b}", server.origin()))
        .send()
        .await
        .expect("GET deduplicated package")
        .error_for_status()
        .expect("successful GET deduplicated package")
        .bytes()
        .await
        .expect("deduplicated bytes");
    assert_eq!(downloaded_b.as_ref(), payload);
    server.stop().await;
}

#[tokio::test]
async fn runtime_metadata_guards_refuse_truncated_missing_and_symlinked_blobs() {
    let directory = tempfile::tempdir().expect("temporary registry");
    let server = RunningRegistry::start(directory.path()).await;
    let client = Client::new();
    let package = "5".repeat(64);
    let payload = b"metadata guarded package archive bytes";
    let archive_digest = hex(&Sha256::digest(payload));

    publish(&client, server.origin(), &package, payload, None)
        .await
        .error_for_status()
        .expect("publish guarded package");

    let blob_path = directory.path().join("blobs").join(&archive_digest);
    make_writable(&blob_path);
    std::fs::write(&blob_path, b"short").expect("truncate blob");
    assert_eq!(
        client
            .head(format!("{}v1/packages/{package}", server.origin()))
            .send()
            .await
            .expect("HEAD truncated blob")
            .status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        client
            .get(format!("{}v1/packages/{package}", server.origin()))
            .send()
            .await
            .expect("GET truncated blob")
            .status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );

    std::fs::remove_file(&blob_path).expect("remove blob");
    assert_eq!(
        client
            .head(format!("{}v1/packages/{package}", server.origin()))
            .send()
            .await
            .expect("HEAD missing blob")
            .status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        client
            .get(format!("{}v1/packages/{package}", server.origin()))
            .send()
            .await
            .expect("GET missing blob")
            .status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );

    #[cfg(unix)]
    {
        let external = tempfile::tempdir().expect("external symlink target");
        let target = external.path().join("decoy.tar");
        std::fs::write(&target, payload).expect("write decoy target");
        std::os::unix::fs::symlink(&target, &blob_path).expect("replace blob with symlink");
        assert_eq!(
            client
                .head(format!("{}v1/packages/{package}", server.origin()))
                .send()
                .await
                .expect("HEAD symlinked blob")
                .status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "HEAD must refuse a symlinked blob"
        );
        assert_eq!(
            client
                .get(format!("{}v1/packages/{package}", server.origin()))
                .send()
                .await
                .expect("GET symlinked blob")
                .status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "GET must refuse a symlinked blob"
        );
        server.stop().await;
        assert!(
            Registry::open(directory.path()).is_err(),
            "Registry::open must refuse a symlinked blob"
        );
        return;
    }

    #[cfg(not(unix))]
    server.stop().await;
}

#[tokio::test]
async fn open_verifies_sqlite_and_blob_integrity_on_startup() {
    let payload = b"integrity checked payload bytes";
    let package = "4".repeat(64);
    let archive_digest = hex(&Sha256::digest(payload));
    let client = Client::new();

    // Case 1: same-length bit flip in a stored blob is rejected on open.
    let blob_dir = tempfile::tempdir().expect("blob corruption tempdir");
    let server = RunningRegistry::start(blob_dir.path()).await;
    publish(&client, server.origin(), &package, payload, None)
        .await
        .error_for_status()
        .expect("publish before corruption");
    server.stop().await;

    let blob_path = blob_dir.path().join("blobs").join(&archive_digest);
    make_writable(&blob_path);
    let mut corrupted = payload.to_vec();
    corrupted[0] ^= 0xff;
    std::fs::write(&blob_path, &corrupted).expect("corrupt blob in place");
    assert!(
        Registry::open(blob_dir.path()).is_err(),
        "Registry::open must reject a same-length corrupted blob"
    );

    // Case 2: corrupted `packages` unique index page (leaving page 1's schema
    // and `registry_metadata` intact so `read_identity` succeeds) is rejected
    // specifically by `PRAGMA quick_check` on open.
    let db_dir = tempfile::tempdir().expect("db corruption tempdir");
    let server = RunningRegistry::start(db_dir.path()).await;
    publish(&client, server.origin(), &package, payload, None)
        .await
        .error_for_status()
        .expect("publish before db corruption");
    server.stop().await;

    let db_path = db_dir.path().join("registry.sqlite3");
    let (page_size, index_rootpage): (usize, usize) = {
        let connection = rusqlite::Connection::open(&db_path).expect("open sqlite for inspection");
        connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .expect("checkpoint WAL into main db file");
        let page_size: i64 = connection
            .pragma_query_value(None, "page_size", |row| row.get(0))
            .expect("read page_size");
        // Pick the PRIMARY KEY (`package_digest`) autoindex, which startup's
        // `verify_records` revision scan does not read, so only `PRAGMA quick_check`
        // detects corruption on this page during `Registry::open`.
        let rootpage: i64 = connection
            .query_row(
                "SELECT rootpage FROM sqlite_master
                 WHERE tbl_name = 'packages' AND type = 'index'
                 ORDER BY rootpage ASC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .expect("find packages primary-key index rootpage");
        (
            usize::try_from(page_size).expect("positive page_size"),
            usize::try_from(rootpage).expect("positive rootpage"),
        )
    };
    assert!(
        index_rootpage > 1,
        "index rootpage must be distinct from page 1 schema"
    );
    let mut db_bytes = std::fs::read(&db_path).expect("read sqlite file");
    let page_offset = (index_rootpage - 1) * page_size;
    assert!(
        db_bytes.len() >= page_offset + page_size,
        "database must contain index rootpage"
    );
    // Corrupt the B-tree page header type byte on the index page (0x00 is invalid).
    db_bytes[page_offset] = 0x00;
    std::fs::write(&db_path, &db_bytes).expect("corrupt packages index page");

    // Prove `registry_metadata` is still readable, so only `PRAGMA quick_check` catches it.
    let raw = rusqlite::Connection::open(&db_path).expect("open corrupted db directly");
    let raw_id: String = raw
        .query_row(
            "SELECT registry_id FROM registry_metadata WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .expect("registry_metadata remains intact");
    assert_eq!(raw_id.len(), 36);
    drop(raw);

    assert!(
        Registry::open(db_dir.path()).is_err(),
        "Registry::open must reject a corrupted packages index page via PRAGMA quick_check"
    );
}

#[cfg(unix)]
fn make_writable(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("chmod 0600");
}

#[cfg(not(unix))]
fn make_writable(path: &Path) {
    let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
    permissions.set_readonly(false);
    std::fs::set_permissions(path, permissions).expect("set writable");
}

async fn publish_ok(client: &Client, origin: &str, package: &str, body: &[u8]) -> PublishResult {
    publish(client, origin, package, body, None)
        .await
        .error_for_status()
        .expect("publish package")
        .json::<PublishResult>()
        .await
        .expect("decode publication")
}

async fn publish(
    client: &Client,
    origin: &str,
    package: &str,
    body: &[u8],
    declared_digest: Option<String>,
) -> reqwest::Response {
    let digest = declared_digest.unwrap_or_else(|| hex(&Sha256::digest(body)));
    client
        .put(format!("{origin}v1/packages/{package}"))
        .header(header::CONTENT_TYPE, PACKAGE_MEDIA_TYPE)
        .header(header::CONTENT_LENGTH, body.len())
        .header(ARCHIVE_DIGEST_HEADER, digest)
        .body(body.to_vec())
        .send()
        .await
        .expect("send publication")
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

struct RunningRegistry {
    origin: String,
    shutdown: CancellationToken,
    task: JoinHandle<()>,
}

impl RunningRegistry {
    async fn start(state: &Path) -> Self {
        let registry = Registry::open(state).expect("open registry");
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind registry listener");
        let address = listener.local_addr().expect("registry address");
        let shutdown = CancellationToken::new();
        let task_shutdown = shutdown.clone();
        let task = tokio::spawn(async move {
            registry
                .serve(listener, task_shutdown)
                .await
                .expect("serve registry");
        });
        Self {
            origin: format!("http://{address}/"),
            shutdown,
            task,
        }
    }

    fn origin(&self) -> &str {
        &self.origin
    }

    async fn status(&self) -> RegistryStatus {
        reqwest::get(format!("{}v1/status", self.origin))
            .await
            .expect("request registry status")
            .error_for_status()
            .expect("successful registry status")
            .json()
            .await
            .expect("decode registry status")
    }

    async fn stop(self) {
        self.shutdown.cancel();
        self.task.await.expect("join registry server");
    }
}
