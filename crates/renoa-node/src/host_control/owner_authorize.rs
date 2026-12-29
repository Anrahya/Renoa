//! Owned completion watches for owner-initiated connection authorizations.
//!
//! One watch waits on the same saved OAuth flow its setup link belongs to.
//! The watch lives in the pending map and is joined when the owner retries,
//! when the node drains or when it shuts down; cancellation cleans up the
//! waiting flow and relay reservation before the watch returns.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex as StdMutex, MutexGuard},
};

use renoa_kernel::AgentId;
use renoa_local::LocalHost;
use serde_json::json;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::node_log;

struct PendingWatch {
    id: uuid::Uuid,
    stop: CancellationToken,
    handle: JoinHandle<()>,
}

#[derive(Default)]
pub(super) struct OwnerAuthorizations {
    lifecycle: StdMutex<(CancellationToken, CancellationToken)>,
    pending: Arc<StdMutex<HashMap<String, PendingWatch>>>,
}

impl Drop for OwnerAuthorizations {
    fn drop(&mut self) {
        let pending = lock_or_recover(&self.pending);
        for watch in pending.values() {
            watch.stop.cancel();
        }
    }
}

impl OwnerAuthorizations {
    /// Ties every watch to the node's shutdown and drain signals.
    pub(super) fn set_lifecycle(&self, shutdown: CancellationToken, drain: CancellationToken) {
        let mut lifecycle = lock_or_recover(&self.lifecycle);
        *lifecycle = (shutdown, drain);
    }

    /// Cancels and joins any watch waiting on `connection` before a new flow
    /// for it starts.
    pub(super) async fn replace(&self, connection: &str) {
        let pending = lock_or_recover(&self.pending).remove(connection);
        if let Some(pending) = pending {
            stop_watch(pending).await;
        }
    }

    /// Registers a watch that completes `operation_id` for `connection`,
    /// cancelling and joining any previous watch for that connection.
    pub(super) async fn watch(
        &self,
        host: Arc<LocalHost>,
        agent: AgentId,
        connection: String,
        operation_id: String,
    ) {
        let (shutdown, drain) = {
            let lifecycle = lock_or_recover(&self.lifecycle);
            lifecycle.clone()
        };
        let stop = CancellationToken::new();
        let id = uuid::Uuid::new_v4();
        let task_stop = stop.clone();
        let task_connection = connection.clone();
        let task_operation = operation_id;
        let pending = Arc::clone(&self.pending);
        let reap_connection = connection.clone();

        let previous = {
            let mut guard = lock_or_recover(&self.pending);
            let handle = tokio::spawn(async move {
                let complete = host.complete_agent_app_authorization(
                    agent,
                    &task_connection,
                    &task_operation,
                    task_stop.clone(),
                );
                tokio::pin!(complete);
                let outcome = tokio::select! {
                    biased;
                    () = lifecycle_cancelled(shutdown, drain) => {
                        task_stop.cancel();
                        complete.await
                    }
                    outcome = &mut complete => outcome,
                };
                match outcome {
                    Ok(()) => node_log::event(
                        "info",
                        "owner_authorize_completed",
                        &json!({ "connection": &task_connection }),
                    ),
                    Err(error) => node_log::event(
                        "warn",
                        "owner_authorize_failed",
                        &json!({
                            "connection": &task_connection,
                            "error": error.to_string(),
                        }),
                    ),
                }
                let mut pending = lock_or_recover(&pending);
                if pending
                    .get(&reap_connection)
                    .is_some_and(|stored| stored.id == id)
                {
                    pending.remove(&reap_connection);
                }
            });
            guard.insert(connection, PendingWatch { id, stop, handle })
        };
        if let Some(previous) = previous {
            stop_watch(previous).await;
        }
    }

    /// Cancels and joins every watch, awaiting its cleanup.
    pub(super) async fn stop(&self) {
        let pending: Vec<_> = {
            let mut guard = lock_or_recover(&self.pending);
            guard.drain().map(|(_, pending)| pending).collect()
        };
        for pending in &pending {
            pending.stop.cancel();
        }
        for pending in pending {
            join_watch(pending).await;
        }
    }
}

fn lock_or_recover<T>(mutex: &StdMutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

async fn lifecycle_cancelled(shutdown: CancellationToken, drain: CancellationToken) {
    tokio::select! {
        () = shutdown.cancelled() => {}
        () = drain.cancelled() => {}
    }
}

async fn stop_watch(pending: PendingWatch) {
    pending.stop.cancel();
    join_watch(pending).await;
}

async fn join_watch(pending: PendingWatch) {
    if let Err(error) = pending.handle.await {
        node_log::event(
            "warn",
            "owner_authorize_watch_join_failed",
            &json!({ "error": error.to_string() }),
        );
    }
}
