//! Lock-protected in-memory stream state, freshness classification, and
//! operational timer configuration shared between `UpstoxStreamHub` and the
//! supervised WebSocket V3 worker.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use sha2::{Digest as _, Sha256};

use super::{
    FeedState, IDLE_SWEEP_INTERVAL, REST_FALLBACK_MIN_GAP, SLIDING_IDLE_TTL, WS_CONNECT_TIMEOUT,
    WS_FRESHNESS_THRESHOLD, WS_LIVENESS_DEADLINE, WS_PING_INTERVAL,
    candles::StreamMeta,
    proto::DecodedFeedResponse,
    tape::{InstrumentTape, TickSource},
};

/// Tunable operational timers (production uses constants; tests inject short
/// intervals for deterministic verification without slow sleeps).
#[derive(Clone, Copy, Debug)]
pub(crate) struct StreamTiming {
    pub(crate) sliding_idle_ttl: Duration,
    pub(crate) rest_fallback_min_gap: Duration,
    pub(crate) ws_freshness_threshold: Duration,
    pub(crate) ping_interval: Duration,
    pub(crate) liveness_deadline: Duration,
    pub(crate) connect_timeout: Duration,
    pub(crate) idle_sweep_interval: Duration,
    pub(crate) reconnect_override_ms: Option<u64>,
}

impl Default for StreamTiming {
    fn default() -> Self {
        Self {
            sliding_idle_ttl: SLIDING_IDLE_TTL,
            rest_fallback_min_gap: REST_FALLBACK_MIN_GAP,
            ws_freshness_threshold: WS_FRESHNESS_THRESHOLD,
            ping_interval: WS_PING_INTERVAL,
            liveness_deadline: WS_LIVENESS_DEADLINE,
            connect_timeout: WS_CONNECT_TIMEOUT,
            idle_sweep_interval: IDLE_SWEEP_INTERVAL,
            reconnect_override_ms: None,
        }
    }
}

pub(super) fn token_fingerprint(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

#[derive(Clone, Debug)]
pub(super) enum WsState {
    Idle,
    Connecting {
        reconnect_count: u32,
    },
    Live {
        last_frame_at: Instant,
        reconnect_count: u32,
    },
    Reconnecting {
        error: String,
        reconnect_count: u32,
    },
    AuthFailed {
        error: String,
        token_hash: Option<[u8; 32]>,
    },
}

pub(super) struct HubState {
    pub(super) subscriptions: HashMap<String, Instant>,
    pub(super) tapes: HashMap<String, InstrumentTape>,
    pub(super) last_rest_fetch: HashMap<String, Instant>,
    pub(super) market_status: HashMap<String, String>,
    pub(super) ws: WsState,
    pub(super) generation: u64,
    pub(super) worker_alive: bool,
}

impl HubState {
    fn new() -> Self {
        Self {
            subscriptions: HashMap::new(),
            tapes: HashMap::new(),
            last_rest_fetch: HashMap::new(),
            market_status: HashMap::new(),
            ws: WsState::Idle,
            generation: 0,
            worker_alive: false,
        }
    }
}

/// Shared lock-protected in-memory state between tool readers and the WS worker.
///
/// Invariant: the inner `std::sync::Mutex` is NEVER held across an `.await`.
pub(super) struct HubShared {
    inner: Mutex<HubState>,
}

impl HubShared {
    pub(super) fn new() -> Self {
        Self {
            inner: Mutex::new(HubState::new()),
        }
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, HubState> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn active_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.lock().subscriptions.keys().cloned().collect();
        keys.sort();
        keys
    }

    /// Atomically checks whether this worker generation may exit cleanly.
    /// Returns `true` when cancelled, superseded, or when no subscriptions
    /// remain (marking `Idle` and `worker_alive = false`). Returns `false` if a
    /// new subscription arrived while the socket was closing so the worker
    /// loops back and reconnects without leaving keys orphaned.
    pub(super) fn try_exit_if_idle(&self, generation: u64, cancelled: bool) -> bool {
        let mut s = self.lock();
        if s.generation != generation {
            return true;
        }
        if cancelled || s.subscriptions.is_empty() {
            s.ws = WsState::Idle;
            s.worker_alive = false;
            return true;
        }
        false
    }

    pub(super) fn mark_worker_stopped(&self, generation: u64) {
        let mut s = self.lock();
        if s.generation == generation {
            s.worker_alive = false;
        }
    }

    pub(super) fn mark_connecting(&self, generation: u64, reconnect_count: u32) {
        let mut s = self.lock();
        if s.generation == generation {
            s.ws = WsState::Connecting { reconnect_count };
        }
    }

    pub(super) fn mark_live(&self, generation: u64, at: Instant, reconnect_count: u32) {
        let mut s = self.lock();
        if s.generation == generation {
            s.ws = WsState::Live {
                last_frame_at: at,
                reconnect_count,
            };
        }
    }

    pub(super) fn mark_reconnecting(&self, generation: u64, error: String, reconnect_count: u32) {
        let mut s = self.lock();
        if s.generation == generation {
            s.ws = WsState::Reconnecting {
                error,
                reconnect_count,
            };
        }
    }

    pub(super) fn mark_auth_failed(
        &self,
        generation: u64,
        error: String,
        token_hash: Option<[u8; 32]>,
    ) {
        let mut s = self.lock();
        if s.generation == generation {
            s.ws = WsState::AuthFailed { error, token_hash };
            s.worker_alive = false;
        }
    }

    pub(super) fn ingest_ws_response(&self, response: &DecodedFeedResponse, now_ms: i64) {
        let mut s = self.lock();
        for (segment, status) in &response.market_status {
            s.market_status
                .insert(segment.clone(), (*status).to_owned());
        }
        for (key, feed) in &response.feeds {
            if s.subscriptions.contains_key(key) {
                s.tapes.entry(key.clone()).or_default().ingest_ws(
                    feed,
                    response.current_ts,
                    now_ms,
                );
            }
        }
    }

    /// Evicts subscriptions idle for at least `ttl`.
    pub(super) fn sweep_expired(&self, now: Instant, ttl: Duration) {
        let mut s = self.lock();
        let expired: Vec<String> = s
            .subscriptions
            .iter()
            .filter(|(_, last_read)| now.saturating_duration_since(**last_read) >= ttl)
            .map(|(key, _)| key.clone())
            .collect();
        for key in &expired {
            s.subscriptions.remove(key);
            s.tapes.remove(key);
            s.last_rest_fetch.remove(key);
        }
    }
}

pub(super) fn classify_feed_state(
    ws: &WsState,
    tape: Option<&InstrumentTape>,
    market_status: Option<String>,
    now: Instant,
    now_ms: i64,
    timing: StreamTiming,
) -> StreamMeta {
    let has_fresh_rest = tape.is_some_and(|t| {
        t.last_source == Some(TickSource::RestFallback)
            && t.last_received_ms.is_some_and(|ts| {
                let age_ms = u64::try_from(now_ms.saturating_sub(ts).max(0)).unwrap_or(u64::MAX);
                Duration::from_millis(age_ms) <= timing.ws_freshness_threshold * 3
            })
    });
    match ws {
        WsState::Live {
            last_frame_at,
            reconnect_count,
        } => {
            let hb_age_dur = now.saturating_duration_since(*last_frame_at);
            let hb_age = i64::try_from(hb_age_dur.as_millis()).unwrap_or(i64::MAX);
            let feed_state = if hb_age_dur >= timing.ws_freshness_threshold {
                if has_fresh_rest {
                    FeedState::ReconnectingRestFallback
                } else {
                    FeedState::Stale
                }
            } else {
                match tape.and_then(|t| t.last_source) {
                    Some(TickSource::Ws) => FeedState::LiveWs,
                    Some(TickSource::RestFallback) if has_fresh_rest => {
                        FeedState::RestSeededConnecting
                    }
                    _ => FeedState::Stale,
                }
            };
            StreamMeta {
                feed_state,
                market_status,
                ws_heartbeat_age_ms: Some(hb_age),
                reconnect_count: *reconnect_count,
                ws_error: None,
            }
        }
        WsState::Connecting { .. } | WsState::Idle => {
            let reconnect_count = match ws {
                WsState::Connecting { reconnect_count } => *reconnect_count,
                _ => 0,
            };
            let feed_state = if has_fresh_rest {
                FeedState::RestSeededConnecting
            } else {
                FeedState::Stale
            };
            StreamMeta {
                feed_state,
                market_status,
                ws_heartbeat_age_ms: None,
                reconnect_count,
                ws_error: None,
            }
        }
        WsState::Reconnecting {
            error,
            reconnect_count,
        } => {
            let feed_state = if has_fresh_rest {
                FeedState::ReconnectingRestFallback
            } else {
                FeedState::Stale
            };
            StreamMeta {
                feed_state,
                market_status,
                ws_heartbeat_age_ms: None,
                reconnect_count: *reconnect_count,
                ws_error: Some(error.clone()),
            }
        }
        WsState::AuthFailed { error, .. } => StreamMeta {
            feed_state: FeedState::Stale,
            market_status,
            ws_heartbeat_age_ms: None,
            reconnect_count: 0,
            ws_error: Some(error.clone()),
        },
    }
}

pub(super) fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}
