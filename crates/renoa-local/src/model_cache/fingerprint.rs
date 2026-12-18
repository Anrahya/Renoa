//! On-disk dependency fingerprinting for [`super::ModelRuntime`] caches.
//!
//! Captures file identity (`dev`, `ino`, size, `mtime`, `ctime`), SQLite's
//! header `file_change_counter` (bytes `24..28`), optional `-wal`, and optional
//! `openrouter-routing.json` inside `tokio::task::spawn_blocking` so blocking
//! filesystem syscalls never stall Tokio async executor threads.

use std::{fs::File, io::Read as _, path::Path, time::SystemTime};

use renoa_agent::ModelError;

use crate::{ModelBridgeError, ModelProvider, model_bridge::ModelBridgeConfig};

pub(super) const OPENROUTER_ROUTING_FILE: &str = "openrouter-routing.json";
const SQLITE_HEADER_PREFIX: &[u8; 16] = b"SQLite format 3\0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CatalogFingerprint {
    pub(super) bridge: BasicFileFingerprint,
    pub(super) credentials: CredentialFingerprint,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DescribeFingerprint {
    pub(super) bridge: BasicFileFingerprint,
    pub(super) credentials: CredentialFingerprint,
    pub(super) openrouter_routing: Option<BasicFileFingerprint>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BasicFileFingerprint {
    pub(super) len: u64,
    pub(super) modified: Option<SystemTime>,
    #[cfg(unix)]
    pub(super) dev: u64,
    #[cfg(unix)]
    pub(super) ino: u64,
    #[cfg(unix)]
    pub(super) ctime: i64,
    #[cfg(unix)]
    pub(super) ctime_nsec: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CredentialFingerprint {
    pub(super) file: BasicFileFingerprint,
    /// SQLite header bytes `24..28`, incremented on every committed transaction.
    pub(super) sqlite_change_counter: Option<u32>,
    pub(super) wal: Option<BasicFileFingerprint>,
}

/// Canonicalizes `bridge` and `credential_store` off the async executor,
/// optionally capturing the initial [`CatalogFingerprint`] in the same blocking hop.
pub(super) async fn resolve_provider_config(
    bridge: &Path,
    provider: ModelProvider,
    credential_store: &Path,
    capture_fingerprint: bool,
) -> Result<(ModelBridgeConfig, Option<CatalogFingerprint>), ModelBridgeError> {
    let bridge = bridge.to_path_buf();
    let credential_store = credential_store.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let config = ModelBridgeConfig::for_provider(bridge, provider.as_str(), credential_store)?;
        let fingerprint = if capture_fingerprint {
            stat_catalog_fingerprint(config.bridge(), config.credential_store())
        } else {
            None
        };
        Ok((config, fingerprint))
    })
    .await
    .map_err(|error| {
        ModelBridgeError::ModelResolution(ModelError::new(format!(
            "model bridge path resolution failed: {error}"
        )))
    })?
}

pub(super) async fn capture_catalog_fingerprint(
    bridge: &Path,
    credential_store: &Path,
) -> Option<CatalogFingerprint> {
    let bridge = bridge.to_path_buf();
    let credential_store = credential_store.to_path_buf();
    tokio::task::spawn_blocking(move || stat_catalog_fingerprint(&bridge, &credential_store))
        .await
        .ok()
        .flatten()
}

pub(super) async fn capture_describe_fingerprint(
    bridge: &Path,
    credential_store: &Path,
    check_openrouter_routing: bool,
) -> Option<DescribeFingerprint> {
    let bridge = bridge.to_path_buf();
    let credential_store = credential_store.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let openrouter_routing = if check_openrouter_routing {
            let routing_path = credential_store.parent()?.join(OPENROUTER_ROUTING_FILE);
            match stat_optional_file(&routing_path) {
                OptionalStat::Present(fp) => Some(fp),
                OptionalStat::Absent => None,
                OptionalStat::Error => return None,
            }
        } else {
            None
        };
        Some(DescribeFingerprint {
            bridge: stat_file(&bridge)?,
            credentials: stat_credential_store(&credential_store)?,
            openrouter_routing,
        })
    })
    .await
    .ok()
    .flatten()
}

fn stat_catalog_fingerprint(bridge: &Path, credential_store: &Path) -> Option<CatalogFingerprint> {
    Some(CatalogFingerprint {
        bridge: stat_file(bridge)?,
        credentials: stat_credential_store(credential_store)?,
    })
}

enum OptionalStat {
    Present(BasicFileFingerprint),
    Absent,
    Error,
}

fn stat_optional_file(path: &Path) -> OptionalStat {
    match std::fs::metadata(path) {
        Ok(meta) => OptionalStat::Present(fingerprint_from_meta(&meta)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => OptionalStat::Absent,
        Err(_) => OptionalStat::Error,
    }
}

fn stat_file(path: &Path) -> Option<BasicFileFingerprint> {
    let meta = std::fs::metadata(path).ok()?;
    Some(fingerprint_from_meta(&meta))
}

pub(super) fn stat_credential_store(path: &Path) -> Option<CredentialFingerprint> {
    let file = stat_file(path)?;
    let sqlite_change_counter = match probe_sqlite_change_counter(path, file.len) {
        SqliteHeaderProbe::Counter(counter) => Some(counter),
        SqliteHeaderProbe::NotSqlite => None,
        SqliteHeaderProbe::Unreadable => return None,
    };
    let mut wal_name = path.as_os_str().to_os_string();
    wal_name.push("-wal");
    let wal = match stat_optional_file(Path::new(&wal_name)) {
        OptionalStat::Present(fp) => Some(fp),
        OptionalStat::Absent => None,
        OptionalStat::Error => return None,
    };
    Some(CredentialFingerprint {
        file,
        sqlite_change_counter,
        wal,
    })
}

enum SqliteHeaderProbe {
    Counter(u32),
    NotSqlite,
    Unreadable,
}

fn probe_sqlite_change_counter(path: &Path, len: u64) -> SqliteHeaderProbe {
    let Ok(mut file) = File::open(path) else {
        return SqliteHeaderProbe::Unreadable;
    };
    if len < 28 {
        return SqliteHeaderProbe::NotSqlite;
    }
    let mut header = [0_u8; 28];
    if file.read_exact(&mut header).is_err() {
        return SqliteHeaderProbe::Unreadable;
    }
    if &header[..16] != SQLITE_HEADER_PREFIX {
        return SqliteHeaderProbe::NotSqlite;
    }
    SqliteHeaderProbe::Counter(u32::from_be_bytes([
        header[24], header[25], header[26], header[27],
    ]))
}

fn fingerprint_from_meta(meta: &std::fs::Metadata) -> BasicFileFingerprint {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt as _;

    BasicFileFingerprint {
        len: meta.len(),
        modified: meta.modified().ok(),
        #[cfg(unix)]
        dev: meta.dev(),
        #[cfg(unix)]
        ino: meta.ino(),
        #[cfg(unix)]
        ctime: meta.ctime(),
        #[cfg(unix)]
        ctime_nsec: meta.ctime_nsec(),
    }
}
