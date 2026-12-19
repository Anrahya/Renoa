//! Host-owned `UpstoxStreamHub`: manages one shared Upstox WebSocket V3 worker
//! per Host, sliding 15-minute idle leases, rolling per-instrument tapes, and
//! automatic throttled REST quote seeding/fallback.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use renoa_agent::ToolError;
use serde_json::{Value, json};
use tokio::{sync::Notify, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use super::{
    MAX_SUBSCRIBED_KEYS, TapeInterval,
    candles::InstrumentTapeView,
    connection::{WorkerContext, run_worker},
    state::{
        HubShared, StreamTiming, WsState, classify_feed_state, now_unix_ms, token_fingerprint,
    },
    tape::InstrumentTape,
};
use crate::{
    mcp::{McpAuthorizationResolver, McpCredentialHeader},
    plugins::host::upstox::{
        API_ORIGIN, ASSETS_ORIGIN,
        client::{UpstoxClient, UpstoxHttpError},
        tools::map_http_error,
    },
};

const SHUTDOWN_JOIN_GRACE: Duration = Duration::from_secs(2);

struct WorkerSlot {
    sync: Arc<Notify>,
    cancel: CancellationToken,
    handle: JoinHandle<()>,
}

/// Process-local live Upstox WebSocket stream & rolling tape owner attached to
/// `HostConfig`. One shared WS connection serves every agent and 5s check tick.
pub(crate) struct UpstoxStreamHub {
    shared: Arc<HubShared>,
    worker: Mutex<Option<WorkerSlot>>,
    shutdown: CancellationToken,
    api_origin: String,
    assets_origin: String,
    timing: StreamTiming,
}

impl Default for UpstoxStreamHub {
    fn default() -> Self {
        Self::new(
            API_ORIGIN.to_owned(),
            ASSETS_ORIGIN.to_owned(),
            StreamTiming::default(),
        )
    }
}

impl Drop for UpstoxStreamHub {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(slot) = self.worker.get_mut().ok().and_then(Option::take) {
            slot.cancel.cancel();
            slot.handle.abort();
        }
    }
}

/// Parameters for one [`UpstoxStreamHub::read_tape`] invocation.
pub(crate) struct TapeReadRequest<'a> {
    pub(crate) keys: &'a [String],
    pub(crate) interval: TapeInterval,
    pub(crate) candle_limit: usize,
    pub(crate) client: &'a UpstoxClient,
    pub(crate) authorizations: &'a McpAuthorizationResolver,
    pub(crate) credential: &'a McpCredentialHeader,
    pub(crate) cancellation: &'a CancellationToken,
}

impl UpstoxStreamHub {
    pub(crate) fn new(api_origin: String, assets_origin: String, timing: StreamTiming) -> Self {
        Self {
            shared: Arc::new(HubShared::new()),
            worker: Mutex::new(None),
            shutdown: CancellationToken::new(),
            api_origin,
            assets_origin,
            timing,
        }
    }

    /// Gracefully stops the background WebSocket worker on Host/node shutdown.
    pub(crate) async fn shutdown(&self) {
        self.shutdown.cancel();
        let slot = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(mut slot) = slot {
            slot.cancel.cancel();
            if tokio::time::timeout(SHUTDOWN_JOIN_GRACE, &mut slot.handle)
                .await
                .is_err()
            {
                slot.handle.abort();
            }
        }
    }

    /// Reads rolling tape for `req.keys`, automatically subscribing missing keys,
    /// refreshing their 15-minute sliding idle leases, and seeding/falling back
    /// to throttled REST quotes whenever the WebSocket is connecting or degraded.
    pub(crate) async fn read_tape(&self, req: TapeReadRequest<'_>) -> Result<Value, ToolError> {
        let token_hash = token_fingerprint(req.credential.secret());
        if let Some(auth_err) = self.check_same_token_auth_failed(token_hash) {
            return Err(ToolError::permission_denied(auth_err));
        }

        let unique_keys = dedup_keys(req.keys);
        let now = Instant::now();
        let rest_needed = self.touch_and_plan(&unique_keys, now);
        self.ensure_worker_and_sync(req.authorizations);

        if !rest_needed.is_empty() {
            match fetch_rest_quotes(req.client, &rest_needed, req.credential, req.cancellation)
                .await
            {
                Ok(quotes) => {
                    self.ingest_rest_quotes(&rest_needed, &quotes, Instant::now(), now_unix_ms());
                }
                Err(UpstoxHttpError::Cancelled) => {
                    self.clear_rest_stamp_if_eq(&rest_needed, now);
                    return Err(ToolError::cancelled("Upstox tape request cancelled", false));
                }
                Err(err @ UpstoxHttpError::Unauthorized { .. }) => {
                    return Err(map_http_error(err));
                }
                Err(err) => {
                    let mut s = self.shared.lock();
                    let existing_reconnects = match s.ws {
                        WsState::Idle => Some(0),
                        WsState::Connecting { reconnect_count } => Some(reconnect_count),
                        _ => None,
                    };
                    if let Some(reconnect_count) = existing_reconnects {
                        let mut msg = err.to_string();
                        req.credential.redact_text(&mut msg);
                        s.ws = WsState::Reconnecting {
                            error: msg,
                            reconnect_count,
                        };
                    }
                }
            }
        }

        let now_after = Instant::now();
        let now_ms = now_unix_ms();
        let mut instruments = BTreeMap::<String, InstrumentTapeView>::new();
        {
            let s = self.shared.lock();
            if let WsState::AuthFailed {
                ref error,
                token_hash: failed_hash,
            } = s.ws
                && failed_hash.is_none_or(|h| h == token_hash)
            {
                return Err(ToolError::permission_denied(error.clone()));
            }
            for key in &unique_keys {
                let tape = s.tapes.get(key);
                let segment = key.split('|').next().unwrap_or("");
                let market_status = s.market_status.get(segment).cloned();
                let meta =
                    classify_feed_state(&s.ws, tape, market_status, now_after, now_ms, self.timing);
                let empty = InstrumentTape::default();
                let view =
                    tape.unwrap_or(&empty)
                        .snapshot(req.interval, req.candle_limit, now_ms, meta);
                instruments.insert(key.clone(), view);
            }
        }

        Ok(json!({
            "interval": req.interval.as_str(),
            "as_of_ms": now_ms,
            "instruments": instruments,
        }))
    }

    fn clear_rest_stamp_if_eq(&self, keys: &[String], stamp: Instant) {
        let mut s = self.shared.lock();
        for key in keys {
            if s.last_rest_fetch.get(key) == Some(&stamp) {
                s.last_rest_fetch.remove(key);
            }
        }
    }

    fn check_same_token_auth_failed(&self, token_hash: [u8; 32]) -> Option<String> {
        let s = self.shared.lock();
        match &s.ws {
            WsState::AuthFailed {
                error,
                token_hash: Some(failed_hash),
            } if *failed_hash == token_hash => Some(error.clone()),
            _ => None,
        }
    }

    fn touch_and_plan(&self, keys: &[String], now: Instant) -> Vec<String> {
        let mut s = self.shared.lock();
        let expired: Vec<String> = s
            .subscriptions
            .iter()
            .filter(|(k, ts)| {
                !keys.contains(k)
                    && now.saturating_duration_since(**ts) >= self.timing.sliding_idle_ttl
            })
            .map(|(k, _)| k.clone())
            .collect();
        for key in expired {
            s.subscriptions.remove(&key);
            s.tapes.remove(&key);
            s.last_rest_fetch.remove(&key);
        }

        for key in keys {
            s.subscriptions.insert(key.clone(), now);
        }
        while s.subscriptions.len() > MAX_SUBSCRIBED_KEYS {
            let oldest = s
                .subscriptions
                .iter()
                .filter(|(k, _)| !keys.contains(k))
                .min_by_key(|(_, ts)| *ts)
                .map(|(k, _)| k.clone());
            let Some(victim) = oldest else { break };
            s.subscriptions.remove(&victim);
            s.tapes.remove(&victim);
            s.last_rest_fetch.remove(&victim);
        }

        let ws_healthy = matches!(
            s.ws,
            WsState::Live { last_frame_at, .. }
                if now.saturating_duration_since(last_frame_at) < self.timing.ws_freshness_threshold
        );
        let mut rest_needed = Vec::new();
        for key in keys {
            let has_data = s.tapes.get(key).is_some_and(InstrumentTape::has_data);
            let throttle_ok = s.last_rest_fetch.get(key).is_none_or(|prev| {
                now.saturating_duration_since(*prev) >= self.timing.rest_fallback_min_gap
            });
            if (!has_data || !ws_healthy) && throttle_ok {
                // Stamp before releasing the lock so concurrent callers and REST
                // errors/429s cannot bypass `rest_fallback_min_gap`.
                s.last_rest_fetch.insert(key.clone(), now);
                rest_needed.push(key.clone());
            }
        }
        rest_needed
    }

    fn ensure_worker_and_sync(&self, authorizations: &McpAuthorizationResolver) {
        if self.shutdown.is_cancelled() {
            return;
        }
        // Lock ordering invariant: always `worker` before `shared`.
        let mut guard = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let running_sync = {
            let s = self.shared.lock();
            if s.worker_alive {
                guard
                    .as_ref()
                    .filter(|slot| !slot.handle.is_finished())
                    .map(|slot| Arc::clone(&slot.sync))
            } else {
                None
            }
        };
        if let Some(sync) = running_sync {
            drop(guard);
            sync.notify_one();
            return;
        }

        if let Some(old) = guard.take() {
            old.cancel.cancel();
        }
        let Ok(client) = UpstoxClient::new(self.api_origin.clone(), self.assets_origin.clone())
        else {
            return;
        };
        let generation = {
            let mut s = self.shared.lock();
            s.generation = s.generation.saturating_add(1);
            s.worker_alive = true;
            if matches!(s.ws, WsState::AuthFailed { .. }) {
                s.ws = WsState::Idle;
            }
            s.generation
        };
        let sync = Arc::new(Notify::new());
        let cancel = self.shutdown.child_token();
        let ctx = WorkerContext {
            shared: Arc::clone(&self.shared),
            client,
            authorizations: authorizations.clone(),
            timing: self.timing,
            generation,
        };
        let handle = tokio::spawn(run_worker(ctx, Arc::clone(&sync), cancel.clone()));
        *guard = Some(WorkerSlot {
            sync,
            cancel,
            handle,
        });
    }

    fn ingest_rest_quotes(
        &self,
        requested: &[String],
        response: &Value,
        now: Instant,
        now_ms: i64,
    ) {
        let Some(data) = response.get("data").and_then(Value::as_object) else {
            return;
        };
        let mut s = self.shared.lock();
        for key in requested {
            s.last_rest_fetch.insert(key.clone(), now);
            let found = data
                .values()
                .find(|entry| {
                    entry.get("instrument_token").and_then(Value::as_str) == Some(key.as_str())
                })
                .or_else(|| data.get(key));
            if let Some(quote) = found
                && s.subscriptions.contains_key(key)
            {
                s.tapes
                    .entry(key.clone())
                    .or_default()
                    .ingest_rest_quote(quote, now_ms);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn active_subscription_count(&self) -> usize {
        self.shared.lock().subscriptions.len()
    }
}

fn dedup_keys(keys: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(keys.len());
    for key in keys {
        if !out.contains(key) {
            out.push(key.clone());
        }
    }
    out
}

async fn fetch_rest_quotes(
    client: &UpstoxClient,
    keys: &[String],
    credential: &McpCredentialHeader,
    cancellation: &CancellationToken,
) -> Result<Value, UpstoxHttpError> {
    let joined = keys.join(",");
    client
        .get_json(
            "/v2/market-quote/quotes",
            &[("instrument_key", joined)],
            Some(credential),
            cancellation,
        )
        .await
}
