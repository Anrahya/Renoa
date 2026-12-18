//! Active worker handle, per-request dispatch state machine, multiplexed stream
//! handle, and RAII route lifecycle guard for [`super::ModelWorker`].

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use renoa_agent::ModelError;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::process::kill_process_group;

/// Grace window for the worker to abort a cancelled stream and emit `end`
/// before the supervisor kills the worker process group.
const CANCEL_CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

/// One live stream channel multiplexed over a [`super::ModelWorker`].
pub(crate) struct WorkerStream {
    receiver: mpsc::Receiver<Result<StreamWorkerFrame, ModelError>>,
    guard: RouteGuard,
    saw_end: bool,
}

impl WorkerStream {
    pub(super) const fn new(
        receiver: mpsc::Receiver<Result<StreamWorkerFrame, ModelError>>,
        guard: RouteGuard,
    ) -> Self {
        Self {
            receiver,
            guard,
            saw_end: false,
        }
    }

    pub(crate) async fn next_frame(&mut self) -> Option<Result<StreamWorkerFrame, ModelError>> {
        match self.receiver.recv().await {
            Some(Ok(StreamWorkerFrame::Record { bytes, value })) => {
                Some(Ok(StreamWorkerFrame::Record { bytes, value }))
            }
            Some(Ok(StreamWorkerFrame::End)) => {
                self.saw_end = true;
                self.guard.disarm();
                Some(Ok(StreamWorkerFrame::End))
            }
            Some(Err(error)) => {
                self.saw_end = true;
                self.guard.disarm();
                Some(Err(error))
            }
            None => {
                self.guard.disarm();
                if !self.saw_end
                    && let Some(fatal) = self.guard.active.fatal_error()
                {
                    self.saw_end = true;
                    return Some(Err(ModelError::new(fatal.to_owned())));
                }
                None
            }
        }
    }

    /// Signals cancellation and waits for the worker to emit `end` (proving
    /// fetch abort and credential-store close completed) within
    /// [`CANCEL_CLEANUP_TIMEOUT`]; kills the worker process group if it fails
    /// to settle in time.
    pub(crate) async fn cancel_and_wait(&mut self) {
        if self.saw_end || !self.guard.armed {
            self.guard.disarm();
            return;
        }
        // If the request is still queued and has not been written to stdin yet,
        // `cancel_for_wait` removes it before the writer touches it, so nothing
        // was dispatched and no worker round-trip is needed.
        if !self.guard.active.cancel_for_wait(self.guard.id) {
            self.saw_end = true;
            self.guard.disarm();
            return;
        }
        let settled = tokio::time::timeout(CANCEL_CLEANUP_TIMEOUT, async {
            loop {
                match self.receiver.recv().await {
                    Some(Ok(StreamWorkerFrame::Record { .. })) => {}
                    Some(Ok(StreamWorkerFrame::End) | Err(_)) | None => {
                        self.saw_end = true;
                        break;
                    }
                }
            }
        })
        .await;
        self.guard.disarm();
        if settled.is_err() {
            self.guard.active.kill_now();
        }
    }

    pub(crate) fn finish(&mut self) {
        self.saw_end = true;
        self.guard.disarm();
    }
}

pub(crate) enum StreamWorkerFrame {
    Record {
        bytes: usize,
        value: serde_json::Value,
    },
    End,
}

pub(super) struct ActiveSlot {
    pub(super) next_generation: u64,
    pub(super) worker: Option<Arc<ActiveWorker>>,
}

impl ActiveSlot {
    pub(super) const fn new() -> Self {
        Self {
            next_generation: 1,
            worker: None,
        }
    }
}

pub(super) struct ActiveWorker {
    pub(super) generation: u64,
    pub(super) pid: u32,
    pub(super) alive: Arc<AtomicBool>,
    /// Serializes `kill_process_group(pid)` strictly ahead of `child` reaping
    /// in `run_reader`: `false` while `pid` is live and signalable, `true` once
    /// killed or claimed for reaping so `kill_now` can never signal a reaped PID.
    pub(super) kill_gate: Arc<Mutex<bool>>,
    pub(super) fatal_error: Arc<OnceLock<String>>,
    pub(super) stdin_tx: mpsc::Sender<(u64, Vec<u8>)>,
    pub(super) cancel_tx: mpsc::UnboundedSender<u64>,
    /// Maps active request IDs to their dispatch state and response channels;
    /// short critical sections only.
    pub(super) routes: Arc<Mutex<HashMap<u64, RouteEntry>>>,
}

impl ActiveWorker {
    pub(super) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire) && !self.stdin_tx.is_closed()
    }

    pub(super) fn insert_route(&self, id: u64, route: Route) {
        self.routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                id,
                RouteEntry {
                    state: DispatchState::Queued,
                    route,
                },
            );
    }

    pub(super) fn remove_route(&self, id: u64) {
        self.routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id);
    }

    pub(super) async fn send_line(
        &self,
        id: u64,
        line: Vec<u8>,
        cancellation: &CancellationToken,
    ) -> Result<(), SendError> {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(SendError::Cancelled),
            result = self.stdin_tx.send((id, line)) => result.map_err(|_| SendError::Closed),
        }
    }

    /// Cancels `id` while keeping its route armed when it was already written
    /// to stdin so the caller can await `End`. Returns `true` if a cancel was
    /// sent to the worker, or `false` if `id` was still queued (removed before
    /// the writer ever wrote it to stdin).
    pub(super) fn cancel_for_wait(&self, id: u64) -> bool {
        let mut routes = self
            .routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match routes.get(&id).map(|entry| entry.state) {
            Some(DispatchState::Queued) => {
                routes.remove(&id);
                false
            }
            Some(DispatchState::Written) => {
                drop(routes);
                let _ = self.cancel_tx.send(id);
                true
            }
            None => false,
        }
    }

    /// Removes `id` from `routes`, sending a worker cancel only if `id` had
    /// already been written to stdin.
    pub(super) fn cancel_and_remove(&self, id: u64) {
        let removed = self
            .routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id);
        if matches!(
            removed,
            Some(RouteEntry {
                state: DispatchState::Written,
                ..
            })
        ) {
            let _ = self.cancel_tx.send(id);
        }
    }

    pub(super) fn fatal_error(&self) -> Option<&str> {
        self.fatal_error.get().map(String::as_str)
    }

    pub(super) fn kill_now(&self) {
        self.alive.store(false, Ordering::Release);
        let mut claimed = self
            .kill_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !*claimed {
            kill_process_group(self.pid);
            *claimed = true;
        }
    }
}

impl Drop for ActiveWorker {
    fn drop(&mut self) {
        self.kill_now();
    }
}

pub(super) struct RouteGuard {
    active: Arc<ActiveWorker>,
    id: u64,
    armed: bool,
}

impl RouteGuard {
    pub(super) const fn new(active: Arc<ActiveWorker>, id: u64) -> Self {
        Self {
            active,
            id,
            armed: true,
        }
    }

    pub(super) fn disarm(&mut self) {
        if self.armed {
            self.armed = false;
            self.active.remove_route(self.id);
        }
    }

    fn cancel_now(&mut self) {
        if self.armed {
            self.armed = false;
            self.active.cancel_and_remove(self.id);
        }
    }
}

impl Drop for RouteGuard {
    fn drop(&mut self) {
        self.cancel_now();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DispatchState {
    Queued,
    Written,
}

pub(super) struct RouteEntry {
    pub(super) state: DispatchState,
    pub(super) route: Route,
}

pub(super) enum Route {
    Control(oneshot::Sender<Result<Vec<u8>, ModelError>>),
    Stream(mpsc::Sender<Result<StreamWorkerFrame, ModelError>>),
}

pub(super) enum SendError {
    Cancelled,
    Closed,
}
