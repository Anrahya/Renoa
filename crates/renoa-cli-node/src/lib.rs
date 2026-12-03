//! Minimal RCP execution node that bridges external agent CLIs (such as
//! Claude Code and Antigravity CLI) onto a Renoa coordinator as opaque targets.

pub mod config;
pub mod enroll;
pub mod harness;
mod runner;
mod session;
mod store;

use std::{path::Path, sync::Arc, time::Duration};

use renoa_rcp_wire::{DeviceCredentials, ErrorCode};
use thiserror::Error;
use tokio::sync::{broadcast, watch};
use tokio_tungstenite::tungstenite::{Error as WebSocketError, client::IntoClientRequest as _};
use tokio_util::sync::CancellationToken;

use crate::{
    config::NodeConfig,
    runner::CliRuntime,
    session::{SessionEnd, serve_session},
    store::CliStore,
};

const INITIAL_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
const STABLE_CONNECTION: Duration = Duration::from_secs(60);

#[derive(Debug, Error)]
pub enum NodeError {
    #[error("invalid CLI node configuration: {0}")]
    Configuration(String),
    #[error("invalid coordinator endpoint: {0}")]
    Endpoint(#[source] WebSocketError),
    #[error("node storage failed: {0}")]
    Store(String),
    #[error("RCP JSON error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("coordinator rejected the node ({code:?}): {message}")]
    Rejected { code: ErrorCode, message: String },
    #[error("RCP protocol error: {0}")]
    Protocol(String),
    #[error("RCP transport disconnected: {0}")]
    Transport(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Durable RCP execution node backed by configured external CLI harnesses.
pub struct CliNode {
    config: NodeConfig,
    credentials: DeviceCredentials,
    runtime: Arc<CliRuntime>,
    commits: watch::Receiver<u64>,
}

impl CliNode {
    /// Opens the node SQLite ledger under `state_dir` and validates `config`.
    ///
    /// # Errors
    ///
    /// Returns an error if `config` is invalid, the endpoint URL cannot form a
    /// WebSocket request, or the SQLite ledger cannot be opened.
    pub fn open(
        config: NodeConfig,
        credentials: DeviceCredentials,
        state_dir: &Path,
    ) -> Result<Self, NodeError> {
        config.validate()?;
        config
            .endpoint
            .clone()
            .into_client_request()
            .map_err(NodeError::Endpoint)?;
        let store = CliStore::open(&state_dir.join("cli-node.sqlite"))?;
        let (commit_tx, commit_rx) = watch::channel(0_u64);
        let (live_tx, _) = broadcast::channel(512);
        let runtime = Arc::new(CliRuntime::new(
            config.targets.clone(),
            store,
            commit_tx,
            live_tx,
        ));
        Ok(Self {
            config,
            credentials,
            runtime,
            commits: commit_rx,
        })
    }

    /// Runs the node until `shutdown` is cancelled or the coordinator rejects
    /// the node's credentials.
    ///
    /// # Errors
    ///
    /// Returns an error on rejected credentials or an unrecoverable protocol/storage
    /// failure. Transient transport errors reconnect with exponential backoff.
    pub async fn run(mut self, shutdown: CancellationToken) -> Result<(), NodeError> {
        let mut backoff = INITIAL_BACKOFF;
        let mut running = runner::RunningTasks::default();
        loop {
            match serve_session(
                &self.config.endpoint,
                &self.credentials,
                Arc::clone(&self.runtime),
                &shutdown,
                &mut self.commits,
                &mut running,
            )
            .await?
            {
                SessionEnd::Shutdown => {
                    running.cancel_and_drain().await;
                    return Ok(());
                }
                SessionEnd::Disconnected {
                    reason,
                    connected_for,
                } => {
                    eprintln!("renoa-cli-node disconnected: {reason}; reconnecting");
                    if connected_for.is_some_and(|dur| dur >= STABLE_CONNECTION) {
                        backoff = INITIAL_BACKOFF;
                    }
                    tokio::select! {
                        () = shutdown.cancelled() => {
                            running.cancel_and_drain().await;
                            return Ok(());
                        }
                        () = tokio::time::sleep(backoff) => {}
                    }
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                }
            }
        }
    }
}
