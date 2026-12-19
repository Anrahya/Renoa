//! Rolling micro-candle ring buffers and flat output view types for `upstox_tape`.

use std::collections::VecDeque;

use serde::Serialize;

use super::FeedState;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct MicroCandle {
    pub(crate) ts_ms: i64,
    pub(crate) o: f64,
    pub(crate) h: f64,
    pub(crate) l: f64,
    pub(crate) c: f64,
    pub(crate) v: i64,
    pub(crate) ticks: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct PriceLevel {
    pub(crate) price: f64,
    pub(crate) qty: i64,
}

/// Stream-level health metadata attached to an [`InstrumentTapeView`].
#[derive(Clone, Debug)]
pub(crate) struct StreamMeta {
    pub(crate) feed_state: FeedState,
    pub(crate) market_status: Option<String>,
    pub(crate) ws_heartbeat_age_ms: Option<i64>,
    pub(crate) reconnect_count: u32,
    pub(crate) ws_error: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct CandleSeries {
    bucket_ms: i64,
    capacity: usize,
    bars: VecDeque<MicroCandle>,
}

impl CandleSeries {
    pub(super) fn new(bucket_ms: i64, capacity: usize) -> Self {
        Self {
            bucket_ms,
            capacity,
            bars: VecDeque::with_capacity(capacity.min(32)),
        }
    }

    pub(super) fn ingest(&mut self, tick_ts_ms: i64, price: f64, vol_delta: i64) {
        if !(price.is_finite() && price > 0.0) || tick_ts_ms <= 0 {
            return;
        }
        let bucket = tick_ts_ms - tick_ts_ms.rem_euclid(self.bucket_ms);
        if let Some(last) = self.bars.back_mut() {
            if bucket < last.ts_ms {
                // Ignore out-of-order older ticks instead of corrupting closed bars.
                return;
            }
            if bucket == last.ts_ms {
                last.h = last.h.max(price);
                last.l = last.l.min(price);
                last.c = price;
                last.v = last.v.saturating_add(vol_delta.max(0));
                last.ticks = last.ticks.saturating_add(1);
                return;
            }
        }
        if self.bars.len() >= self.capacity {
            self.bars.pop_front();
        }
        self.bars.push_back(MicroCandle {
            ts_ms: bucket,
            o: price,
            h: price,
            l: price,
            c: price,
            v: vol_delta.max(0),
            ticks: 1,
        });
    }

    pub(super) fn recent(&self, limit: usize) -> Vec<MicroCandle> {
        let skip = self.bars.len().saturating_sub(limit);
        self.bars.iter().skip(skip).cloned().collect()
    }
}

/// Flat per-instrument payload returned by `upstox_tape`.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct InstrumentTapeView {
    pub(crate) feed_state: FeedState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tick_age_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) ws_heartbeat_age_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) market_status: Option<String>,
    pub(crate) reconnect_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) ws_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) ltp: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) prev_close: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) change_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) vwap: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) vwap_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) volume: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) iep: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) ieq: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) high: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) high_age_s: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) drawdown_from_high_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) low: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bounce_from_low_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) best_bid: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) best_ask: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) spread_bps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tbq: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tsq: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) buy_share: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) buy_share_30s_ago: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) buy_share_60s_ago: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) buy_share_delta_60s: Option<f64>,
    pub(crate) top5_bids: Vec<PriceLevel>,
    pub(crate) top5_asks: Vec<PriceLevel>,
    pub(crate) candles: Vec<MicroCandle>,
}
