//! Supervised single-connection Upstox WebSocket V3 worker.
//!
//! Authorizes a fresh single-use `wss://` URI on every connect/reconnect,
//! bounds WebSocket frame sizes, enforces ping/pong zombie-socket timeouts,
//! dynamically converges `sub`/`unsub` frames, and exits cleanly when all
//! subscriptions go idle or on Host shutdown.

use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::json;
use tokio::{net::TcpStream, sync::Notify};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Bytes, Message, protocol::WebSocketConfig},
};
use tokio_util::sync::CancellationToken;

use super::{
    auth::{AuthOutcome, authorize_ws, scrub_url_from_error},
    proto::{self, FeedType},
    state::{HubShared, StreamTiming, now_unix_ms},
};
use crate::{mcp::McpAuthorizationResolver, plugins::host::upstox::client::UpstoxClient};

const BACKOFF_SCHEDULE_MS: [u64; 5] = [500, 1_000, 2_000, 5_000, 10_000];
const MAX_WS_MESSAGE_BYTES: usize = 4 * 1024 * 1024;

pub(super) struct WorkerContext {
    pub(super) shared: Arc<HubShared>,
    pub(super) client: UpstoxClient,
    pub(super) authorizations: McpAuthorizationResolver,
    pub(super) timing: StreamTiming,
    pub(super) generation: u64,
}

struct WorkerAliveGuard {
    shared: Arc<HubShared>,
    generation: u64,
}

impl Drop for WorkerAliveGuard {
    fn drop(&mut self) {
        self.shared.mark_worker_stopped(self.generation);
    }
}

/// Runs the supervised WebSocket loop until cancelled, auth-failed, or idle.
pub(super) async fn run_worker(ctx: WorkerContext, sync: Arc<Notify>, cancel: CancellationToken) {
    let _alive = WorkerAliveGuard {
        shared: Arc::clone(&ctx.shared),
        generation: ctx.generation,
    };
    let mut attempt: u32 = 0;
    let mut reconnect_count: u32 = 0;
    let mut sub_seq: u64 = 0;

    loop {
        if ctx
            .shared
            .try_exit_if_idle(ctx.generation, cancel.is_cancelled())
        {
            break;
        }
        ctx.shared.mark_connecting(ctx.generation, reconnect_count);
        let ConnectedSession {
            mut socket,
            mut subscribed,
            ws_url,
            scrubbed_url,
        } = match establish_session(&ctx, &cancel, &mut sub_seq, reconnect_count).await {
            ConnectOutcome::Connected(session) => {
                attempt = 0;
                *session
            }
            ConnectOutcome::Cancelled => break,
            ConnectOutcome::AuthFailed { reason, token_hash } => {
                ctx.shared
                    .mark_auth_failed(ctx.generation, reason, token_hash);
                break;
            }
            ConnectOutcome::Retryable(reason) => {
                reconnect_count = reconnect_count.saturating_add(1);
                ctx.shared
                    .mark_reconnecting(ctx.generation, reason, reconnect_count);
                if !backoff_wait(&cancel, &ctx, &mut attempt).await {
                    break;
                }
                continue;
            }
        };

        let end = drive_connected(
            &ctx,
            &mut socket,
            &sync,
            &cancel,
            &mut subscribed,
            &mut sub_seq,
            &ConnectedMeta {
                raw: &ws_url,
                scrubbed: &scrubbed_url,
                reconnect_count,
            },
        )
        .await;
        match end {
            SessionEnd::Stopped => {
                let _ = tokio::time::timeout(
                    Duration::from_millis(500),
                    socket.send(Message::Close(None)),
                )
                .await;
                if ctx
                    .shared
                    .try_exit_if_idle(ctx.generation, cancel.is_cancelled())
                {
                    break;
                }
            }
            SessionEnd::Disconnected(reason) => {
                reconnect_count = reconnect_count.saturating_add(1);
                ctx.shared
                    .mark_reconnecting(ctx.generation, reason, reconnect_count);
                if !backoff_wait(&cancel, &ctx, &mut attempt).await {
                    break;
                }
            }
        }
    }
}

struct ConnectedSession {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    subscribed: BTreeSet<String>,
    ws_url: String,
    scrubbed_url: String,
}

enum ConnectOutcome {
    Connected(Box<ConnectedSession>),
    Cancelled,
    AuthFailed {
        reason: String,
        token_hash: Option<[u8; 32]>,
    },
    Retryable(String),
}

async fn establish_session(
    ctx: &WorkerContext,
    cancel: &CancellationToken,
    sub_seq: &mut u64,
    reconnect_count: u32,
) -> ConnectOutcome {
    let (ws_url, scrubbed_url) = match authorize_ws(&ctx.client, &ctx.authorizations, cancel).await
    {
        Ok(pair) => pair,
        Err(AuthOutcome::Cancelled) => return ConnectOutcome::Cancelled,
        Err(AuthOutcome::AuthFailed { reason, token_hash }) => {
            return ConnectOutcome::AuthFailed { reason, token_hash };
        }
        Err(AuthOutcome::Retryable(reason)) => return ConnectOutcome::Retryable(reason),
    };

    let ws_config = WebSocketConfig::default()
        .max_message_size(Some(MAX_WS_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_WS_MESSAGE_BYTES));
    let connect_fut = connect_async_with_config(&ws_url, Some(ws_config), false);
    let connected = tokio::select! {
        biased;
        () = cancel.cancelled() => return ConnectOutcome::Cancelled,
        res = tokio::time::timeout(ctx.timing.connect_timeout, connect_fut) => res,
    };
    let (mut socket, _) = match connected {
        Ok(Ok(pair)) => pair,
        Ok(Err(error)) => {
            let msg = scrub_url_from_error(&error.to_string(), &ws_url, &scrubbed_url);
            return ConnectOutcome::Retryable(format!("WebSocket connect failed: {msg}"));
        }
        Err(_) => {
            return ConnectOutcome::Retryable(format!(
                "WebSocket connect to {scrubbed_url} timed out after {}ms",
                ctx.timing.connect_timeout.as_millis()
            ));
        }
    };

    ctx.shared
        .mark_live(ctx.generation, Instant::now(), reconnect_count);
    let initial_keys = ctx.shared.active_keys();
    if !initial_keys.is_empty() {
        *sub_seq = sub_seq.saturating_add(1);
        let sub_fut = send_sub_command(&mut socket, "sub", &initial_keys, *sub_seq);
        let sent = tokio::select! {
            biased;
            () = cancel.cancelled() => return ConnectOutcome::Cancelled,
            res = tokio::time::timeout(ctx.timing.connect_timeout, sub_fut) => res,
        };
        match sent {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                let msg = scrub_url_from_error(&error.to_string(), &ws_url, &scrubbed_url);
                return ConnectOutcome::Retryable(format!("initial subscribe failed: {msg}"));
            }
            Err(_) => {
                return ConnectOutcome::Retryable(format!(
                    "initial subscribe timed out after {}ms",
                    ctx.timing.connect_timeout.as_millis()
                ));
            }
        }
    }
    ConnectOutcome::Connected(Box::new(ConnectedSession {
        socket,
        subscribed: initial_keys.into_iter().collect(),
        ws_url,
        scrubbed_url,
    }))
}

enum SessionEnd {
    Stopped,
    Disconnected(String),
}

struct ConnectedMeta<'a> {
    raw: &'a str,
    scrubbed: &'a str,
    reconnect_count: u32,
}

async fn drive_connected<S>(
    ctx: &WorkerContext,
    socket: &mut S,
    sync: &Notify,
    cancel: &CancellationToken,
    subscribed: &mut BTreeSet<String>,
    sub_seq: &mut u64,
    meta: &ConnectedMeta<'_>,
) -> SessionEnd
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    let ws_url = meta.raw;
    let scrubbed_url = meta.scrubbed;
    let reconnect_count = meta.reconnect_count;
    let mut last_activity = Instant::now();
    let mut ping_tick = tokio::time::interval(ctx.timing.ping_interval);
    ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_tick.tick().await;
    let mut sweep_tick = tokio::time::interval(ctx.timing.idle_sweep_interval);
    sweep_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    sweep_tick.tick().await;

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return SessionEnd::Stopped,
            () = sync.notified() => {
                if let Some(end) = sync_subscriptions(ctx, socket, subscribed, sub_seq, meta).await {
                    return end;
                }
            }
            _ = sweep_tick.tick() => {
                ctx.shared.sweep_expired(Instant::now(), ctx.timing.sliding_idle_ttl);
                if let Some(end) = sync_subscriptions(ctx, socket, subscribed, sub_seq, meta).await {
                    return end;
                }
            }
            _ = ping_tick.tick() => {
                if last_activity.elapsed() >= ctx.timing.liveness_deadline {
                    return SessionEnd::Disconnected(format!(
                        "WebSocket liveness timeout after {}ms without frames or pong",
                        ctx.timing.liveness_deadline.as_millis()
                    ));
                }
                if let Err(err) = socket.send(Message::Ping(Bytes::new())).await {
                    let msg = scrub_url_from_error(&err.to_string(), ws_url, scrubbed_url);
                    return SessionEnd::Disconnected(format!("WebSocket ping failed: {msg}"));
                }
            }
            frame = socket.next() => match frame {
                Some(Ok(Message::Binary(bytes))) => {
                    last_activity = Instant::now();
                    ctx.shared.mark_live(ctx.generation, last_activity, reconnect_count);
                    if let Ok(decoded) = proto::decode_feed_response(&bytes)
                        && matches!(
                            decoded.feed_type,
                            Some(FeedType::InitialFeed | FeedType::LiveFeed | FeedType::MarketInfo)
                        )
                    {
                        ctx.shared.ingest_ws_response(&decoded, now_unix_ms());
                    }
                }
                Some(Ok(Message::Ping(payload))) => {
                    last_activity = Instant::now();
                    ctx.shared.mark_live(ctx.generation, last_activity, reconnect_count);
                    if let Err(err) = socket.send(Message::Pong(payload)).await {
                        let msg = scrub_url_from_error(&err.to_string(), ws_url, scrubbed_url);
                        return SessionEnd::Disconnected(format!("WebSocket pong failed: {msg}"));
                    }
                }
                Some(Ok(Message::Pong(_) | Message::Text(_))) => {
                    last_activity = Instant::now();
                    ctx.shared.mark_live(ctx.generation, last_activity, reconnect_count);
                }
                Some(Ok(Message::Frame(_))) => {}
                Some(Ok(Message::Close(_))) => {
                    return SessionEnd::Disconnected("Upstox closed the WebSocket".to_owned());
                }
                Some(Err(err)) => {
                    let msg = scrub_url_from_error(&err.to_string(), ws_url, scrubbed_url);
                    return SessionEnd::Disconnected(format!("WebSocket read error: {msg}"));
                }
                None => {
                    return SessionEnd::Disconnected("WebSocket stream ended".to_owned());
                }
            }
        }
    }
}

async fn sync_subscriptions<S>(
    ctx: &WorkerContext,
    socket: &mut S,
    subscribed: &mut BTreeSet<String>,
    sub_seq: &mut u64,
    urls: &ConnectedMeta<'_>,
) -> Option<SessionEnd>
where
    S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    let desired: BTreeSet<String> = ctx.shared.active_keys().into_iter().collect();
    let to_unsub: Vec<String> = subscribed.difference(&desired).cloned().collect();
    let to_sub: Vec<String> = desired.difference(subscribed).cloned().collect();

    if !to_unsub.is_empty() {
        *sub_seq = sub_seq.saturating_add(1);
        if let Err(err) = send_sub_command(socket, "unsub", &to_unsub, *sub_seq).await {
            if desired.is_empty() {
                return Some(SessionEnd::Stopped);
            }
            let msg = scrub_url_from_error(&err.to_string(), urls.raw, urls.scrubbed);
            return Some(SessionEnd::Disconnected(format!(
                "unsubscribe send failed: {msg}"
            )));
        }
        for key in &to_unsub {
            subscribed.remove(key);
        }
    }
    if desired.is_empty() {
        return Some(SessionEnd::Stopped);
    }
    if !to_sub.is_empty() {
        *sub_seq = sub_seq.saturating_add(1);
        if let Err(err) = send_sub_command(socket, "sub", &to_sub, *sub_seq).await {
            let msg = scrub_url_from_error(&err.to_string(), urls.raw, urls.scrubbed);
            return Some(SessionEnd::Disconnected(format!(
                "subscribe send failed: {msg}"
            )));
        }
        subscribed.extend(to_sub);
    }
    None
}

async fn send_sub_command<S>(
    socket: &mut S,
    method: &str,
    keys: &[String],
    seq: u64,
) -> Result<(), tokio_tungstenite::tungstenite::Error>
where
    S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    let payload = json!({
        "guid": format!("renoa-upstox-{seq}"),
        "method": method,
        "data": {
            "mode": "full",
            "instrumentKeys": keys,
        }
    })
    .to_string();
    // Upstox Market Data Feed V3 requires JSON control payloads in Binary frames.
    socket.send(Message::Binary(Bytes::from(payload))).await
}

async fn backoff_wait(cancel: &CancellationToken, ctx: &WorkerContext, attempt: &mut u32) -> bool {
    let idx = usize::try_from(*attempt)
        .unwrap_or(BACKOFF_SCHEDULE_MS.len() - 1)
        .min(BACKOFF_SCHEDULE_MS.len() - 1);
    let base_ms = ctx
        .timing
        .reconnect_override_ms
        .unwrap_or(BACKOFF_SCHEDULE_MS[idx]);
    *attempt = attempt.saturating_add(1);
    tokio::select! {
        biased;
        () = cancel.cancelled() => false,
        () = tokio::time::sleep(Duration::from_millis(base_ms)) => {
            ctx.shared.sweep_expired(Instant::now(), ctx.timing.sliding_idle_ttl);
            !ctx.shared.try_exit_if_idle(ctx.generation, cancel.is_cancelled())
        }
    }
}
