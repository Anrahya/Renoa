//! Self-managing live Upstox WebSocket V3 market stream and rolling in-memory
//! micro-candle tape for `renoa.upstox`.
//!
//! Callers only invoke `upstox_tape` — subscriptions attach automatically on
//! first read, refresh a 15-minute sliding idle lease on each read, fall back
//! cleanly to throttled REST quotes whenever the socket is connecting or
//! degraded, and disconnect automatically once all instruments go idle.

use std::time::Duration;

use serde::Serialize;

pub(crate) mod auth;
pub(crate) mod candles;
pub(crate) mod connection;
pub(crate) mod hub;
pub(crate) mod proto;
pub(crate) mod state;
pub(crate) mod tape;
#[cfg(test)]
mod tests;
mod wire;

pub(crate) use hub::UpstoxStreamHub;

/// Maximum instruments subscribed concurrently on one Host's shared WS stream.
pub(crate) const MAX_SUBSCRIBED_KEYS: usize = 20;
/// Maximum instruments returned per single `upstox_tape` call.
pub(crate) const MAX_TAPE_KEYS_PER_CALL: usize = 10;
/// Maximum micro-candles returned per instrument per call.
pub(crate) const MAX_CANDLES_RETURNED: usize = 60;
/// Default micro-candles returned per instrument per call.
pub(crate) const DEFAULT_CANDLES_RETURNED: usize = 12;
/// Sliding idle lifetime before an unread instrument is unsubscribed and
/// evicted; when all instruments expire, the WebSocket disconnects cleanly.
pub(crate) const SLIDING_IDLE_TTL: Duration = Duration::from_mins(15);
/// Minimum spacing between on-demand REST fallback quote fetches for the same
/// instrument when the WebSocket is connecting or degraded.
pub(crate) const REST_FALLBACK_MIN_GAP: Duration = Duration::from_secs(3);
/// Maximum silence on a `Live` socket before `upstox_tape` supplements with a
/// throttled REST quote snapshot. Strictly greater than [`WS_PING_INTERVAL`]
/// so healthy quiet instruments stay on zero-quota WebSocket heartbeats while
/// half-open sockets trigger fallback before [`WS_LIVENESS_DEADLINE`].
pub(crate) const WS_FRESHNESS_THRESHOLD: Duration = Duration::from_secs(15);
/// Outbound WebSocket Ping cadence for zombie-socket detection.
pub(crate) const WS_PING_INTERVAL: Duration = Duration::from_secs(10);
/// Maximum silence (no data frame, Ping, or Pong) before closing a half-open
/// WebSocket and reconnecting with a fresh `/authorize` URI.
pub(crate) const WS_LIVENESS_DEADLINE: Duration = Duration::from_secs(20);
/// Timeout for TCP + TLS + WebSocket upgrade handshake.
pub(crate) const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Idle reaper check cadence inside the WS worker loop.
pub(crate) const IDLE_SWEEP_INTERVAL: Duration = Duration::from_secs(30);

/// Supported rolling micro-candle intervals maintained in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TapeInterval {
    FiveSec,
    FifteenSec,
    OneMin,
}

impl TapeInterval {
    pub(crate) fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw.unwrap_or("5s").trim() {
            "5s" => Ok(Self::FiveSec),
            "15s" => Ok(Self::FifteenSec),
            "1m" => Ok(Self::OneMin),
            other => Err(format!(
                "invalid interval `{other}`; expected one of `5s`, `15s`, or `1m`"
            )),
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::FiveSec => "5s",
            Self::FifteenSec => "15s",
            Self::OneMin => "1m",
        }
    }

    pub(crate) const fn bucket_ms(self) -> i64 {
        match self {
            Self::FiveSec => 5_000,
            Self::FifteenSec => 15_000,
            Self::OneMin => 60_000,
        }
    }
}

/// Explicit freshness/transport classification surfaced on every instrument in
/// `upstox_tape` so neither check scripts nor agents ever mistake stale or
/// fallback data for live WebSocket ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FeedState {
    LiveWs,
    RestSeededConnecting,
    ReconnectingRestFallback,
    Stale,
}
