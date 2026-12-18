//! Inbound stdout dispatcher and child reaper for [`super::ModelWorker`].

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use renoa_agent::ModelError;
use tokio::{
    io::BufReader,
    process::{Child, ChildStdout},
    sync::mpsc,
    task::JoinHandle,
};

use super::{
    ActiveSlot, Route, RouteEntry, StreamWorkerFrame,
    protocol::{
        InboundWorkerMessage, LineRead, LineReadError, MAX_WORKER_LINE_BYTES, read_bounded_line,
    },
};
use crate::{
    model_bridge::model_error,
    process::{CapturedTail, stop_process_group_raw},
};

/// Prevents a single wedged stream consumer from stalling multiplexed stdout dispatch.
const ROUTE_SEND_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct ReaderTask {
    pub(super) slot: Weak<tokio::sync::Mutex<ActiveSlot>>,
    pub(super) generation: u64,
    pub(super) child: Child,
    pub(super) pid: u32,
    pub(super) alive: Arc<AtomicBool>,
    pub(super) kill_gate: Arc<Mutex<bool>>,
    pub(super) fatal_error: Arc<OnceLock<String>>,
    pub(super) routes: Arc<Mutex<HashMap<u64, RouteEntry>>>,
    pub(super) cancel_tx: mpsc::UnboundedSender<u64>,
    pub(super) writer: JoinHandle<()>,
    pub(super) stderr: JoinHandle<std::io::Result<CapturedTail>>,
}

pub(super) async fn run_reader(mut reader: BufReader<ChildStdout>, mut ctx: ReaderTask) {
    let mut line = Vec::new();
    let failure_reason = loop {
        line.clear();
        match read_bounded_line(&mut reader, &mut line, MAX_WORKER_LINE_BYTES).await {
            Ok(LineRead::Eof) => break "persistent model worker exited unexpectedly".to_owned(),
            Err(LineReadError::Io(error)) => {
                break format!("cannot read persistent model worker stdout: {error}");
            }
            Err(LineReadError::TooLong) => {
                break "model adapter response exceeded 16 MiB".to_owned();
            }
            Ok(LineRead::Line) => {}
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let frame_bytes = line.len();
        let message: InboundWorkerMessage = match serde_json::from_slice(&line) {
            Ok(message) => message,
            Err(error) => {
                break format!("cannot decode persistent model worker frame: {error}");
            }
        };
        dispatch_inbound(&ctx, message, frame_bytes).await;
    };

    ctx.alive.store(false, Ordering::Release);
    // Claim `kill_gate` before reaping `child` so any concurrent `kill_now`
    // either finishes its `kill_process_group(pid)` syscall first or skips it,
    // guaranteeing no signal can ever target a reaped PID.
    {
        let mut claimed = ctx
            .kill_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *claimed = true;
    }
    ctx.writer.abort();
    let _ = ctx.writer.await;
    let _ = stop_process_group_raw(&mut ctx.child, ctx.pid).await;
    if let Some(slot) = ctx.slot.upgrade() {
        let mut guard = slot.lock().await;
        if guard
            .worker
            .as_ref()
            .is_some_and(|worker| worker.generation == ctx.generation)
        {
            guard.worker = None;
        }
    }
    let detail = stderr_suffix(ctx.stderr).await;
    let message = format!("{failure_reason}{detail}");
    let _ = ctx.fatal_error.set(message.clone());
    let drained: Vec<Route> = {
        let mut routes = ctx
            .routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        routes.drain().map(|(_, entry)| entry.route).collect()
    };
    for route in drained {
        match route {
            Route::Control(tx) => {
                let _ = tx.send(Err(ModelError::new(message.clone())));
            }
            Route::Stream(tx) => {
                let _ = tx.try_send(Err(ModelError::new(message.clone())));
            }
        }
    }
}

async fn dispatch_inbound(ctx: &ReaderTask, message: InboundWorkerMessage, frame_bytes: usize) {
    match message {
        InboundWorkerMessage::Ready { .. } => {}
        InboundWorkerMessage::Envelope { id, envelope } => {
            let entry = ctx
                .routes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id);
            if let Some(RouteEntry {
                route: Route::Control(tx),
                ..
            }) = entry
            {
                let encoded = serde_json::to_vec(&envelope)
                    .map_err(|error| model_error("encode worker envelope", error));
                let _ = tx.send(encoded);
            }
        }
        InboundWorkerMessage::Record { id, record } => {
            let sender = {
                let routes = ctx
                    .routes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match routes.get(&id) {
                    Some(RouteEntry {
                        route: Route::Stream(tx),
                        ..
                    }) => Some(tx.clone()),
                    _ => None,
                }
            };
            let Some(tx) = sender else {
                return;
            };
            let item = Ok(StreamWorkerFrame::Record {
                bytes: frame_bytes,
                value: record,
            });
            let delivered = tokio::time::timeout(ROUTE_SEND_TIMEOUT, tx.send(item)).await;
            if !matches!(delivered, Ok(Ok(()))) {
                ctx.routes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&id);
                let _ = ctx.cancel_tx.send(id);
            }
        }
        InboundWorkerMessage::End { id } => {
            let entry = ctx
                .routes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id);
            if let Some(RouteEntry {
                route: Route::Stream(tx),
                ..
            }) = entry
            {
                let _ =
                    tokio::time::timeout(ROUTE_SEND_TIMEOUT, tx.send(Ok(StreamWorkerFrame::End)))
                        .await;
            }
        }
    }
}

pub(super) async fn stderr_suffix(stderr: JoinHandle<std::io::Result<CapturedTail>>) -> String {
    match stderr.await {
        Ok(Ok(tail)) if !tail.bytes.is_empty() => {
            let text = String::from_utf8_lossy(&tail.bytes);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                String::new()
            } else {
                format!(": {trimmed}")
            }
        }
        _ => String::new(),
    }
}
