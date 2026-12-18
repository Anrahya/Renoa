//! Persistent multiplexed supervisor for the compiled `model-provider-node`
//! worker (`dist/src/worker.js`).
//!
//! One warm Node.js process per [`ModelWorker`] serves concurrent `catalog`,
//! `describe`, and `stream` invocations over newline-delimited JSON on
//! stdin/stdout, eliminating cold V8 startup and keeping HTTP/TLS pools warm.
//! Custom or test bridges without a sibling `worker.js` keep using one-shot
//! invocations.

mod protocol;
mod reader;
mod stream;
#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    ffi::OsStr,
    num::NonZeroU32,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use renoa_agent::ModelError;
use tokio::{
    io::{AsyncWriteExt as _, BufReader},
    process::{ChildStdin, Command},
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

pub(crate) use self::stream::{StreamWorkerFrame, WorkerStream};
use self::{
    protocol::{
        MAX_WORKER_LINE_BYTES, cancel_line, encode_control_request, encode_stream_request,
        read_bounded_line, validate_ready,
    },
    reader::{ReaderTask, run_reader, stderr_suffix},
    stream::{ActiveSlot, ActiveWorker, DispatchState, Route, RouteEntry, RouteGuard, SendError},
};
#[cfg(test)]
use crate::process::kill_process_group;
use crate::{
    model_bridge::{CONTROL_ACTION_TIMEOUT, ControlAction, ModelBridgeConfig, model_error},
    process::{child_pid_raw, configure_process_group, drain_tail, stop_process_group_raw},
};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
/// Bounded stdin request queue; sufficient for concurrent catalog/describe/stream bursts.
const STDIN_QUEUE_CAPACITY: usize = 64;
/// Bounded per-stream frame buffer absorbing delta bursts without blocking other routes.
const STREAM_CHANNEL_CAPACITY: usize = 256;

/// A lazily started, auto-restarting persistent `model-provider-node` worker.
pub(crate) struct ModelWorker {
    script: PathBuf,
    #[cfg(test)]
    allow_loopback: bool,
    next_id: AtomicU64,
    /// Shared via `Weak` with the active reader task so reader teardown can
    /// clear the slot without keeping `ModelWorker` alive (dropping
    /// `ModelWorker` drops the last strong reference and kills the child);
    /// the inner `Arc<ActiveWorker>` keeps a live worker handle valid for
    /// in-flight `RouteGuard`s after eviction. Never held across in-flight I/O.
    active: Arc<tokio::sync::Mutex<ActiveSlot>>,
}

impl ModelWorker {
    /// Returns a persistent worker when `bridge` is the compiled `main.js`
    /// entrypoint with a sibling `worker.js` file; otherwise returns `None` so
    /// custom or test bridges keep using one-shot process launches.
    pub(crate) fn for_bridge(bridge: &Path) -> Option<Arc<Self>> {
        let canonical = std::fs::canonicalize(bridge).ok()?;
        if canonical.file_name() != Some(OsStr::new("main.js")) {
            return None;
        }
        let worker = canonical.with_file_name("worker.js");
        if !worker.is_file() {
            return None;
        }
        Some(Arc::new(Self::new(worker)))
    }

    fn new(script: PathBuf) -> Self {
        Self {
            script,
            #[cfg(test)]
            allow_loopback: false,
            next_id: AtomicU64::new(1),
            active: Arc::new(tokio::sync::Mutex::new(ActiveSlot::new())),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_script_with_loopback(script: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            script,
            allow_loopback: true,
            next_id: AtomicU64::new(1),
            active: Arc::new(tokio::sync::Mutex::new(ActiveSlot::new())),
        })
    }

    #[cfg(test)]
    async fn active_generation(&self) -> Option<u64> {
        self.active
            .lock()
            .await
            .worker
            .as_ref()
            .map(|worker| worker.generation)
    }

    #[cfg(test)]
    async fn kill_active_for_test(&self) {
        let pid = self
            .active
            .lock()
            .await
            .worker
            .as_ref()
            .map(|worker| worker.pid);
        if let Some(pid) = pid {
            kill_process_group(pid);
        }
    }

    /// Runs one control action (`catalog` or `describe`) over the warm worker.
    pub(crate) async fn run_control(
        &self,
        config: &ModelBridgeConfig,
        action: ControlAction,
        cancellation: CancellationToken,
    ) -> Result<Vec<u8>, ModelError> {
        let (rx, mut guard) = self
            .dispatch_route(
                &cancellation,
                "control",
                |id| encode_control_request(id, action, config),
                || {
                    let (tx, rx) = oneshot::channel();
                    (Route::Control(tx), rx)
                },
            )
            .await?;

        tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                Err(ModelError::cancelled("model request was cancelled"))
            }
            response = rx => {
                guard.disarm();
                match response {
                    Ok(result) => result,
                    Err(_) => Err(ModelError::new(
                        "persistent model worker closed before answering control request",
                    )),
                }
            }
            () = tokio::time::sleep(CONTROL_ACTION_TIMEOUT) => {
                Err(ModelError::timeout(
                    "model adapter control action exceeded its 30-second deadline",
                ))
            }
        }
    }

    /// Opens one multiplexed `stream` request over the warm worker.
    pub(crate) async fn open_stream(
        &self,
        config: &ModelBridgeConfig,
        max_output_tokens: NonZeroU32,
        request_json: &[u8],
        cancellation: &CancellationToken,
    ) -> Result<WorkerStream, ModelError> {
        let (receiver, guard) = self
            .dispatch_route(
                cancellation,
                "stream",
                |id| encode_stream_request(id, config, max_output_tokens, request_json),
                || {
                    let (tx, rx) = mpsc::channel(STREAM_CHANNEL_CAPACITY);
                    (Route::Stream(tx), rx)
                },
            )
            .await?;
        Ok(WorkerStream::new(receiver, guard))
    }

    /// Registers a route and writes one request line, retrying once on a fresh
    /// worker only when the previous worker's stdin channel was already closed
    /// before accepting the line (so nothing was dispatched).
    async fn dispatch_route<Rx>(
        &self,
        cancellation: &CancellationToken,
        label: &'static str,
        encode: impl Fn(u64) -> Result<Vec<u8>, ModelError>,
        make_route: impl Fn() -> (Route, Rx),
    ) -> Result<(Rx, RouteGuard), ModelError> {
        if cancellation.is_cancelled() {
            return Err(ModelError::cancelled("model request was cancelled"));
        }
        let mut retried = false;
        loop {
            let active = self.ensure_started(cancellation).await?;
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let line = encode(id)?;
            let (route, rx) = make_route();
            active.insert_route(id, route);
            let mut guard = RouteGuard::new(Arc::clone(&active), id);
            match active.send_line(id, line, cancellation).await {
                Ok(()) => return Ok((rx, guard)),
                Err(SendError::Cancelled) => {
                    guard.disarm();
                    return Err(ModelError::cancelled("model request was cancelled"));
                }
                Err(SendError::Closed) if !retried => {
                    retried = true;
                    guard.disarm();
                    self.evict(active.generation).await;
                }
                Err(SendError::Closed) => {
                    guard.disarm();
                    return Err(ModelError::new(format!(
                        "persistent model worker closed before accepting {label} request"
                    )));
                }
            }
        }
    }

    async fn ensure_started(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<Arc<ActiveWorker>, ModelError> {
        let mut slot = self.active.lock().await;
        if let Some(worker) = slot.worker.as_ref()
            && worker.is_alive()
        {
            return Ok(Arc::clone(worker));
        }
        let generation = slot.next_generation;
        slot.next_generation = slot.next_generation.wrapping_add(1);
        // Boxed: cold-path worker startup is rare; keeping it off the parent
        // future's inline frame avoids bloating every turn future across crates.
        let spawned = Box::pin(self.spawn_worker(generation, cancellation)).await?;
        slot.worker = Some(Arc::clone(&spawned));
        Ok(spawned)
    }

    async fn evict(&self, generation: u64) {
        let mut slot = self.active.lock().await;
        if slot
            .worker
            .as_ref()
            .is_some_and(|worker| worker.generation == generation)
        {
            slot.worker = None;
        }
    }

    async fn spawn_worker(
        &self,
        generation: u64,
        cancellation: &CancellationToken,
    ) -> Result<Arc<ActiveWorker>, ModelError> {
        let mut command = Command::new("node");
        command
            .arg("--dns-result-order=ipv4first")
            .arg(&self.script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(test)]
        if self.allow_loopback {
            command.env("RENOA_MODEL_ALLOW_LOOPBACK", "1");
        }
        configure_process_group(&mut command);
        let mut child = command
            .spawn()
            .map_err(|error| model_error("start persistent model worker", error))?;
        let pid = child_pid_raw(&child)
            .map_err(|error| ModelError::new(format!("model worker ownership failed: {error}")))?;
        let (Some(stdin), Some(stdout), Some(stderr_pipe)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = stop_process_group_raw(&mut child, pid).await;
            return Err(ModelError::new(
                "persistent model worker standard I/O pipes are unavailable",
            ));
        };
        let stderr = drain_tail(stderr_pipe);
        let mut reader = BufReader::new(stdout);
        let mut line = Vec::new();
        let ready = tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                let _ = stop_process_group_raw(&mut child, pid).await;
                return Err(ModelError::cancelled("model request was cancelled"));
            }
            () = tokio::time::sleep(STARTUP_TIMEOUT) => {
                let _ = stop_process_group_raw(&mut child, pid).await;
                return Err(ModelError::timeout(
                    "persistent model worker did not become ready within 15 seconds",
                ));
            }
            read = read_bounded_line(&mut reader, &mut line, MAX_WORKER_LINE_BYTES) => read,
        };
        if let Err(error) = validate_ready(ready, &line) {
            let _ = stop_process_group_raw(&mut child, pid).await;
            let detail = stderr_suffix(stderr).await;
            return Err(ModelError::new(format!("{error}{detail}")));
        }

        let (stdin_tx, stdin_rx) = mpsc::channel::<(u64, Vec<u8>)>(STDIN_QUEUE_CAPACITY);
        // Priority cancel channel: bounded by at most one cancel per dispatched
        // request ID, ensuring cancels are never dropped when `stdin_tx` is full.
        // Only requests already transitioned to `DispatchState::Written` are sent
        // here, so a cancel can never overtake its own request on the stdin pipe.
        let (cancel_tx, cancel_rx) = mpsc::unbounded_channel::<u64>();
        let alive = Arc::new(AtomicBool::new(true));
        let kill_gate = Arc::new(Mutex::new(false));
        let fatal_error = Arc::new(OnceLock::new());
        let routes = Arc::new(Mutex::new(HashMap::<u64, RouteEntry>::new()));

        let writer = spawn_writer_task(
            stdin,
            stdin_rx,
            cancel_rx,
            Arc::clone(&alive),
            Arc::clone(&routes),
        );

        let reader_ctx = ReaderTask {
            slot: Arc::downgrade(&self.active),
            generation,
            child,
            pid,
            alive: Arc::clone(&alive),
            kill_gate: Arc::clone(&kill_gate),
            fatal_error: Arc::clone(&fatal_error),
            routes: Arc::clone(&routes),
            cancel_tx: cancel_tx.clone(),
            writer,
            stderr,
        };
        // Owned by the child process lifetime: terminates when stdout closes on
        // worker exit or ActiveWorker::drop kills the process group.
        drop(tokio::spawn(run_reader(reader, reader_ctx)));

        Ok(Arc::new(ActiveWorker {
            generation,
            pid,
            alive,
            kill_gate,
            fatal_error,
            stdin_tx,
            cancel_tx,
            routes,
        }))
    }
}

fn spawn_writer_task(
    mut stdin: ChildStdin,
    mut stdin_rx: mpsc::Receiver<(u64, Vec<u8>)>,
    mut cancel_rx: mpsc::UnboundedReceiver<u64>,
    alive: Arc<AtomicBool>,
    routes: Arc<Mutex<HashMap<u64, RouteEntry>>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let bytes = tokio::select! {
                biased;
                cancel_id = cancel_rx.recv() => match cancel_id {
                    Some(id) => cancel_line(id),
                    None => break,
                },
                request = stdin_rx.recv() => match request {
                    Some((id, bytes)) => {
                        let should_write = {
                            let mut map = routes
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            match map.get_mut(&id) {
                                Some(entry) if entry.state == DispatchState::Queued => {
                                    entry.state = DispatchState::Written;
                                    true
                                }
                                _ => false,
                            }
                        };
                        if !should_write {
                            continue;
                        }
                        bytes
                    }
                    None => break,
                },
            };
            if stdin.write_all(&bytes).await.is_err() || stdin.flush().await.is_err() {
                alive.store(false, Ordering::Release);
                break;
            }
        }
        let _ = stdin.shutdown().await;
    })
}
