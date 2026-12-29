//! Host-owned Network Secrets, its vault, ephemeral CA, and loopback egress proxy.

mod certs;
mod proxy;
mod scrub;
mod snapshot;
mod store;
mod validation;

use std::{
    ffi::OsString,
    path::PathBuf,
    sync::{Arc, RwLock},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::RenoaHome;
use snapshot::{SecretRecord, SecretSnapshot};
use store::SecretStore;

pub(crate) use scrub::SecretScrubber;

pub use validation::{
    CreateNetworkSecret, NetworkSecretAuthFormat, RedactedSecret, host_matches_rule,
};

/// Metadata for one configured Network Secret. Secret and placeholder values
/// are write-only and never returned in this view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkSecretMeta {
    pub id: Uuid,
    pub name: String,
    pub allowed_hosts: Vec<String>,
    pub auth_format: NetworkSecretAuthFormat,
    pub placeholder_env_var: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// A refused or failed Network Secrets operation. No error text includes a
/// secret or placeholder value.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NetworkSecretError {
    #[error("{0}")]
    Validation(String),
    #[error("{message}")]
    Conflict { code: &'static str, message: String },
    #[error("network secret storage failed: {0}")]
    Storage(String),
    #[error("network secret certificate failed: {0}")]
    Certificate(String),
    #[error("network secret proxy failed: {0}")]
    Proxy(String),
    #[error("network secret operation failed: {0}")]
    Internal(String),
}

impl NetworkSecretError {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Validation(_) => "invalid_secret",
            Self::Conflict { code, .. } => code,
            Self::Storage(_) => "secrets_storage_failed",
            Self::Certificate(_) => "secrets_certificate_failed",
            Self::Proxy(_) => "secrets_proxy_failed",
            Self::Internal(_) => "internal",
        }
    }

    #[must_use]
    pub const fn is_conflict(&self) -> bool {
        matches!(self, Self::Conflict { .. })
    }

    #[must_use]
    pub const fn is_validation(&self) -> bool {
        matches!(self, Self::Validation(_))
    }
}

pub(crate) struct ChildEnvironment {
    vars: Vec<(String, OsString)>,
    scrubber: scrub::SecretScrubber,
}

impl ChildEnvironment {
    pub(crate) fn vars(&self) -> &[(String, OsString)] {
        &self.vars
    }

    pub(crate) fn scrubber(&self) -> &scrub::SecretScrubber {
        &self.scrubber
    }
}

/// Host-owned Network Secrets coordinator: the private vault, the live
/// snapshot read by the egress proxy, and the owned loopback proxy lifetime.
pub struct NetworkSecrets {
    store: SecretStore,
    snapshot: Arc<RwLock<Arc<SecretSnapshot>>>,
    lifecycle: Mutex<LifecycleState>,
    state_directory: PathBuf,
}

struct LifecycleState {
    closed: bool,
    proxy: Option<proxy::ProxyHandle>,
}

fn shutdown_error() -> NetworkSecretError {
    NetworkSecretError::Proxy("network secrets have been shut down".to_owned())
}

impl NetworkSecrets {
    pub(crate) fn initialize(home: &RenoaHome) -> Result<Self, NetworkSecretError> {
        let store =
            SecretStore::initialize(home.path().join("credentials").join("network-secrets.json"))?;
        let records = store.load_records()?;
        let snapshot = Arc::new(SecretSnapshot::from_records(records));
        Ok(Self {
            store,
            snapshot: Arc::new(RwLock::new(snapshot)),
            lifecycle: Mutex::new(LifecycleState {
                closed: false,
                proxy: None,
            }),
            state_directory: home.path().join("state"),
        })
    }

    /// Lists configured secrets' metadata only.
    ///
    /// # Errors
    ///
    /// Returns when the private vault cannot be read or parsed.
    pub async fn list(&self) -> Result<Vec<NetworkSecretMeta>, NetworkSecretError> {
        let _state = self.lifecycle.lock().await;
        let store = self.store.clone();
        let records = tokio::task::spawn_blocking(move || store.list_records())
            .await
            .map_err(|error| {
                NetworkSecretError::Internal(format!("secret list task failed: {error}"))
            })??;
        Ok(records.iter().map(SecretRecord::meta).collect())
    }

    /// Validates and durably creates one Network Secret, idempotently by
    /// `operation_id`.
    ///
    /// # Errors
    ///
    /// Returns validation, conflict, storage, certificate, or proxy failures.
    pub async fn create(
        &self,
        request: CreateNetworkSecret,
    ) -> Result<NetworkSecretMeta, NetworkSecretError> {
        let mut state = self.lifecycle.lock().await;
        if state.closed {
            return Err(shutdown_error());
        }
        let store = self.store.clone();
        let (meta, records, created) = tokio::task::spawn_blocking(move || store.create(&request))
            .await
            .map_err(|error| {
                NetworkSecretError::Internal(format!("secret create task failed: {error}"))
            })??;
        self.publish(records)?;
        let snapshot = self.current_snapshot()?;
        if let Err(error) = self.ensure_proxy_started_locked(&mut state, &snapshot) {
            if created {
                let store = self.store.clone();
                let id = meta.id;
                let rollback = tokio::task::spawn_blocking(move || store.delete(id)).await;
                match rollback {
                    Ok(Ok((_, records))) => self.publish(records)?,
                    _ => {
                        return Err(NetworkSecretError::Proxy(format!(
                            "{error}; the newly created secret could not be rolled back"
                        )));
                    }
                }
            }
            return Err(error);
        }
        Ok(meta)
    }

    /// Deletes one Network Secret by id; returns whether it existed.
    ///
    /// # Errors
    ///
    /// Returns storage failures before any mutation is visible.
    pub async fn delete(&self, id: Uuid) -> Result<bool, NetworkSecretError> {
        let mut state = self.lifecycle.lock().await;
        if state.closed {
            return Err(shutdown_error());
        }
        let store = self.store.clone();
        let (deleted, records) = tokio::task::spawn_blocking(move || store.delete(id))
            .await
            .map_err(|error| {
                NetworkSecretError::Internal(format!("secret delete task failed: {error}"))
            })??;
        if deleted {
            self.publish(records)?;
            let snapshot = self.current_snapshot()?;
            if snapshot.is_empty() {
                if let Some(handle) = state.proxy.take() {
                    handle.shutdown().await;
                }
            } else {
                self.ensure_proxy_started_locked(&mut state, &snapshot)?;
            }
        }
        Ok(deleted)
    }

    /// Child process environment and output scrubber for the current secrets.
    ///
    /// # Errors
    ///
    /// Returns when the snapshot, CA bundle, or loopback proxy cannot start.
    pub(crate) async fn child_environment(
        &self,
    ) -> Result<Option<ChildEnvironment>, NetworkSecretError> {
        let mut state = self.lifecycle.lock().await;
        if state.closed {
            return Err(shutdown_error());
        }
        let snapshot = self.current_snapshot()?;
        if snapshot.is_empty() {
            return Ok(None);
        }
        let Some(info) = self.ensure_proxy_started_locked(&mut state, &snapshot)? else {
            return Ok(None);
        };
        let mut vars = Vec::with_capacity(snapshot.secrets.len() + 14);
        for record in &snapshot.secrets {
            vars.push((
                record.placeholder_env_var.clone(),
                OsString::from(record.placeholder_value.clone()),
            ));
        }
        let proxy_url = format!("http://127.0.0.1:{}", info.address.port());
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
            vars.push((key.to_owned(), OsString::from(proxy_url.clone())));
        }
        let no_proxy = "127.0.0.1,localhost,::1";
        for key in ["NO_PROXY", "no_proxy"] {
            vars.push((key.to_owned(), OsString::from(no_proxy)));
        }
        let ca_path = info.ca_bundle_path.as_os_str().to_os_string();
        for key in [
            "SSL_CERT_FILE",
            "NODE_EXTRA_CA_CERTS",
            "REQUESTS_CA_BUNDLE",
            "CURL_CA_BUNDLE",
        ] {
            vars.push((key.to_owned(), ca_path.clone()));
        }
        Ok(Some(ChildEnvironment {
            vars,
            scrubber: snapshot.scrubber(),
        }))
    }

    /// Gracefully stops the owned proxy and removes its CA bundle.
    pub async fn shutdown(&self) {
        let mut state = self.lifecycle.lock().await;
        state.closed = true;
        if let Some(handle) = state.proxy.take() {
            handle.shutdown().await;
        }
    }

    fn current_snapshot(&self) -> Result<Arc<SecretSnapshot>, NetworkSecretError> {
        self.snapshot
            .read()
            .map(|guard| Arc::clone(&guard))
            .map_err(|_| {
                NetworkSecretError::Storage("network secrets snapshot lock was poisoned".to_owned())
            })
    }

    fn publish(&self, records: Vec<SecretRecord>) -> Result<(), NetworkSecretError> {
        let snapshot = Arc::new(SecretSnapshot::from_records(records));
        let mut guard = self.snapshot.write().map_err(|_| {
            NetworkSecretError::Storage("network secrets snapshot lock was poisoned".to_owned())
        })?;
        *guard = snapshot;
        Ok(())
    }

    fn ensure_proxy_started_locked(
        &self,
        state: &mut LifecycleState,
        snapshot: &SecretSnapshot,
    ) -> Result<Option<proxy::ProxyInfo>, NetworkSecretError> {
        if state.closed {
            return Err(shutdown_error());
        }
        if let Some(handle) = state.proxy.as_ref() {
            return Ok(Some(handle.info()));
        }
        if snapshot.is_empty() {
            return Ok(None);
        }
        let handle = proxy::start(Arc::clone(&self.snapshot), &self.state_directory)?;
        let info = handle.info();
        state.proxy = Some(handle);
        Ok(Some(info))
    }
}

impl Drop for NetworkSecrets {
    fn drop(&mut self) {
        if let Some(handle) = self.lifecycle.get_mut().proxy.take() {
            handle.abort_and_cleanup();
        }
    }
}

pub(crate) fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
        .unwrap_or(0)
}

pub(crate) fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod bash_tests;
#[cfg(test)]
mod tests;
