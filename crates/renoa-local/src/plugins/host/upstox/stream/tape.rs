//! Bounded in-memory rolling micro-candle tape, session extremes, pre-open
//! auction IEP/IEQ, and order-book pressure tracker per instrument.

use std::collections::VecDeque;

use serde_json::Value;

use super::{
    TapeInterval,
    candles::{CandleSeries, InstrumentTapeView, PriceLevel, StreamMeta},
    proto::{DecodedFeed, DepthLevel},
};

const CAP_5S: usize = 180; // 15 minutes
const CAP_15S: usize = 120; // 30 minutes
const CAP_1M: usize = 60; // 60 minutes
const CAP_BUY_SHARE: usize = 48; // 4 minutes at 5s sampling
const BUY_SHARE_SAMPLE_MS: i64 = 5_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TickSource {
    Ws,
    RestFallback,
}

#[derive(Clone, Debug)]
pub(crate) struct InstrumentTape {
    ltp: Option<f64>,
    prev_close: Option<f64>,
    vwap: Option<f64>,
    volume: Option<i64>,
    last_vtt: Option<i64>,
    iep: Option<f64>,
    ieq: Option<i64>,
    high: Option<f64>,
    high_ts_ms: Option<i64>,
    low: Option<f64>,
    low_ts_ms: Option<i64>,
    tbq: Option<f64>,
    tsq: Option<f64>,
    depth: Vec<DepthLevel>,
    buy_share_history: VecDeque<(i64, f64)>,
    candles_5s: CandleSeries,
    candles_15s: CandleSeries,
    candles_1m: CandleSeries,
    pub(crate) last_tick_ts_ms: Option<i64>,
    pub(crate) last_received_ms: Option<i64>,
    pub(crate) last_source: Option<TickSource>,
    pub(crate) tick_count: u64,
}

impl Default for InstrumentTape {
    fn default() -> Self {
        Self {
            ltp: None,
            prev_close: None,
            vwap: None,
            volume: None,
            last_vtt: None,
            iep: None,
            ieq: None,
            high: None,
            high_ts_ms: None,
            low: None,
            low_ts_ms: None,
            tbq: None,
            tsq: None,
            depth: Vec::new(),
            buy_share_history: VecDeque::with_capacity(CAP_BUY_SHARE),
            candles_5s: CandleSeries::new(TapeInterval::FiveSec.bucket_ms(), CAP_5S),
            candles_15s: CandleSeries::new(TapeInterval::FifteenSec.bucket_ms(), CAP_15S),
            candles_1m: CandleSeries::new(TapeInterval::OneMin.bucket_ms(), CAP_1M),
            last_tick_ts_ms: None,
            last_received_ms: None,
            last_source: None,
            tick_count: 0,
        }
    }
}

impl InstrumentTape {
    pub(crate) const fn has_data(&self) -> bool {
        self.ltp.is_some() || self.iep.is_some()
    }

    pub(crate) fn ingest_ws(&mut self, feed: &DecodedFeed, frame_ts_ms: Option<i64>, now_ms: i64) {
        let tick_ts_ms = feed
            .ltt
            .filter(|&ts| ts > 0)
            .or(frame_ts_ms.filter(|&ts| ts > 0))
            .unwrap_or(now_ms);
        let vol_delta = self.apply_volume(feed.vtt);
        if let Some(cp) = feed.cp.filter(|&v| v > 0.0) {
            self.prev_close = Some(cp);
        }
        if let Some(atp) = feed.atp.filter(|&v| v > 0.0) {
            self.vwap = Some(atp);
        }
        if let Some(iep) = feed.iep.filter(|&v| v > 0.0) {
            self.iep = Some(iep);
        }
        if let Some(ieq) = feed.ieq.filter(|&v| v > 0) {
            self.ieq = Some(ieq);
        }
        if let Some(tbq) = feed.tbq.filter(|&v| v >= 0.0) {
            self.tbq = Some(tbq);
        }
        if let Some(tsq) = feed.tsq.filter(|&v| v >= 0.0) {
            self.tsq = Some(tsq);
        }
        if !feed.depth.is_empty() {
            self.depth = feed.depth.iter().take(5).copied().collect();
        }
        let ltp = feed.ltp.filter(|&v| v > 0.0);
        let daily_high = feed.daily_ohlc.map(|d| d.high);
        let daily_low = feed.daily_ohlc.map(|d| d.low);
        self.apply_extremes(daily_high, daily_low, ltp, tick_ts_ms);
        if let Some(ltp) = ltp {
            self.ltp = Some(ltp);
            self.candles_5s.ingest(tick_ts_ms, ltp, vol_delta);
            self.candles_15s.ingest(tick_ts_ms, ltp, vol_delta);
            self.candles_1m.ingest(tick_ts_ms, ltp, vol_delta);
        }
        self.record_buy_share(now_ms);
        self.last_tick_ts_ms = Some(tick_ts_ms);
        self.last_received_ms = Some(now_ms);
        self.last_source = Some(TickSource::Ws);
        self.tick_count = self.tick_count.saturating_add(1);
    }

    /// Ingests one instrument object from Upstox REST `GET /v2/market-quote/quotes`.
    pub(crate) fn ingest_rest_quote(&mut self, quote: &Value, now_ms: i64) -> bool {
        let ltp = positive_f64(quote.get("last_price"));
        let cp = positive_f64(quote.pointer("/ohlc/close"));
        let vwap = positive_f64(quote.get("average_price"));
        let volume = non_neg_i64(quote.get("volume"));
        let tbq = non_neg_f64(quote.get("total_buy_quantity"));
        let tsq = non_neg_f64(quote.get("total_sell_quantity"));
        let ltt = quote
            .get("last_trade_time")
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<i64>().ok())
                    .or_else(|| v.as_i64())
            })
            .filter(|&ts| ts > 0)
            .unwrap_or(now_ms);

        let depth = parse_rest_depth(quote.get("depth"));
        if ltp.is_none() && cp.is_none() && depth.is_empty() {
            return false;
        }
        let vol_delta = self.apply_volume(volume);
        if let Some(cp) = cp {
            self.prev_close = Some(cp);
        }
        if let Some(vwap) = vwap {
            self.vwap = Some(vwap);
        }
        if let Some(tbq) = tbq {
            self.tbq = Some(tbq);
        }
        if let Some(tsq) = tsq {
            self.tsq = Some(tsq);
        }
        if !depth.is_empty() {
            self.depth = depth;
        }
        let daily_high = positive_f64(quote.pointer("/ohlc/high"));
        let daily_low = positive_f64(quote.pointer("/ohlc/low"));
        self.apply_extremes(daily_high, daily_low, ltp, ltt);
        if let Some(ltp) = ltp {
            let changed =
                self.last_tick_ts_ms != Some(ltt) || vol_delta > 0 || self.ltp != Some(ltp);
            self.ltp = Some(ltp);
            if changed {
                self.candles_5s.ingest(ltt, ltp, vol_delta);
                self.candles_15s.ingest(ltt, ltp, vol_delta);
                self.candles_1m.ingest(ltt, ltp, vol_delta);
            }
        }
        self.record_buy_share(now_ms);
        self.last_tick_ts_ms = Some(ltt);
        self.last_received_ms = Some(now_ms);
        self.last_source = Some(TickSource::RestFallback);
        self.tick_count = self.tick_count.saturating_add(1);
        true
    }

    /// Produces a compact, flat JSON-serializable view of this instrument's tape.
    pub(crate) fn snapshot(
        &self,
        interval: TapeInterval,
        candle_limit: usize,
        now_ms: i64,
        meta: StreamMeta,
    ) -> InstrumentTapeView {
        let change_pct = match (self.ltp, self.prev_close) {
            (Some(ltp), Some(cp)) if cp > 0.0 => Some(round2((ltp - cp) / cp * 100.0)),
            _ => None,
        };
        let vwap_pct = match (self.ltp, self.vwap) {
            (Some(ltp), Some(vwap)) if vwap > 0.0 => Some(round2((ltp - vwap) / vwap * 100.0)),
            _ => None,
        };
        let drawdown_from_high_pct = match (self.ltp, self.high) {
            (Some(ltp), Some(high)) if high > 0.0 => Some(round2((ltp - high) / high * 100.0)),
            _ => None,
        };
        let bounce_from_low_pct = match (self.ltp, self.low) {
            (Some(ltp), Some(low)) if low > 0.0 => Some(round2((ltp - low) / low * 100.0)),
            _ => None,
        };
        let high_age_s = self
            .high_ts_ms
            .map(|ts| now_ms.saturating_sub(ts).max(0) / 1_000);
        let tick_age_ms = self
            .last_received_ms
            .map(|ts| now_ms.saturating_sub(ts).max(0));

        let top5_bids: Vec<PriceLevel> = self
            .depth
            .iter()
            .filter(|d| d.bid_price > 0.0 && d.bid_qty > 0)
            .take(5)
            .map(|d| PriceLevel {
                price: d.bid_price,
                qty: d.bid_qty,
            })
            .collect();
        let top5_asks: Vec<PriceLevel> = self
            .depth
            .iter()
            .filter(|d| d.ask_price > 0.0 && d.ask_qty > 0)
            .take(5)
            .map(|d| PriceLevel {
                price: d.ask_price,
                qty: d.ask_qty,
            })
            .collect();
        let best_bid = top5_bids.first().map(|lvl| lvl.price);
        let best_ask = top5_asks.first().map(|lvl| lvl.price);
        let spread_bps = match (best_bid, best_ask) {
            (Some(b), Some(a)) if b > 0.0 && a >= b => Some(round2((a - b) / b * 10_000.0)),
            _ => None,
        };
        let buy_share = current_buy_share(self.tbq, self.tsq).map(round4);
        let buy_share_30s_ago = self.buy_share_at(now_ms.saturating_sub(30_000)).map(round4);
        let buy_share_60s_ago = self.buy_share_at(now_ms.saturating_sub(60_000)).map(round4);
        let buy_share_delta_60s = match (buy_share, buy_share_60s_ago) {
            (Some(now), Some(prev)) => Some(round4(now - prev)),
            _ => None,
        };
        let candles = match interval {
            TapeInterval::FiveSec => self.candles_5s.recent(candle_limit),
            TapeInterval::FifteenSec => self.candles_15s.recent(candle_limit),
            TapeInterval::OneMin => self.candles_1m.recent(candle_limit),
        };

        InstrumentTapeView {
            feed_state: meta.feed_state,
            tick_age_ms,
            ws_heartbeat_age_ms: meta.ws_heartbeat_age_ms,
            market_status: meta.market_status,
            reconnect_count: meta.reconnect_count,
            ws_error: meta.ws_error,
            ltp: self.ltp,
            prev_close: self.prev_close,
            change_pct,
            vwap: self.vwap,
            vwap_pct,
            volume: self.volume,
            iep: self.iep,
            ieq: self.ieq,
            high: self.high,
            high_age_s,
            drawdown_from_high_pct,
            low: self.low,
            bounce_from_low_pct,
            best_bid,
            best_ask,
            spread_bps,
            tbq: self.tbq,
            tsq: self.tsq,
            buy_share,
            buy_share_30s_ago,
            buy_share_60s_ago,
            buy_share_delta_60s,
            top5_bids,
            top5_asks,
            candles,
        }
    }

    fn apply_volume(&mut self, incoming: Option<i64>) -> i64 {
        let Some(vtt) = incoming.filter(|&v| v >= 0) else {
            return 0;
        };
        self.volume = Some(vtt);
        let delta = match self.last_vtt {
            Some(prev) if vtt >= prev => vtt.saturating_sub(prev),
            // Cold start or session rollover: seed baseline without injecting a fake spike.
            None | Some(_) => 0,
        };
        self.last_vtt = Some(vtt);
        delta
    }

    fn apply_extremes(
        &mut self,
        daily_high: Option<f64>,
        daily_low: Option<f64>,
        ltp: Option<f64>,
        ts_ms: i64,
    ) {
        let d_high = daily_high.filter(|&v| v.is_finite() && v > 0.0);
        let d_low = daily_low.filter(|&v| v.is_finite() && v > 0.0);
        let price = ltp.filter(|&v| v.is_finite() && v > 0.0);

        match self.high {
            None => match (d_high, price) {
                (Some(dh), Some(p)) if p > dh => {
                    self.high = Some(p);
                    self.high_ts_ms = Some(ts_ms);
                }
                (Some(dh), _) => {
                    self.high = Some(dh);
                    self.high_ts_ms = None;
                }
                (None, Some(p)) => {
                    self.high = Some(p);
                    self.high_ts_ms = Some(ts_ms);
                }
                (None, None) => {}
            },
            Some(old) => {
                let candidate = match (d_high, price) {
                    (Some(dh), Some(p)) => Some(dh.max(p)),
                    (Some(dh), None) => Some(dh),
                    (None, Some(p)) => Some(p),
                    (None, None) => None,
                };
                if let Some(new_high) = candidate
                    && new_high > old
                {
                    self.high = Some(new_high);
                    // Only stamp `high_ts_ms` when the live price reaches the new peak;
                    // clear any older timestamp if a reconnect reported a higher unobserved peak.
                    self.high_ts_ms = price.is_some_and(|p| p >= new_high).then_some(ts_ms);
                }
            }
        }

        match self.low {
            None => match (d_low, price) {
                (Some(dl), Some(p)) if p < dl => {
                    self.low = Some(p);
                    self.low_ts_ms = Some(ts_ms);
                }
                (Some(dl), _) => {
                    self.low = Some(dl);
                    self.low_ts_ms = None;
                }
                (None, Some(p)) => {
                    self.low = Some(p);
                    self.low_ts_ms = Some(ts_ms);
                }
                (None, None) => {}
            },
            Some(old) => {
                let candidate = match (d_low, price) {
                    (Some(dl), Some(p)) => Some(dl.min(p)),
                    (Some(dl), None) => Some(dl),
                    (None, Some(p)) => Some(p),
                    (None, None) => None,
                };
                if let Some(new_low) = candidate
                    && new_low < old
                {
                    self.low = Some(new_low);
                    self.low_ts_ms = price.is_some_and(|p| p <= new_low).then_some(ts_ms);
                }
            }
        }
    }

    fn record_buy_share(&mut self, now_ms: i64) {
        let Some(share) = current_buy_share(self.tbq, self.tsq) else {
            return;
        };
        if let Some((last_ts, _)) = self.buy_share_history.back()
            && now_ms.saturating_sub(*last_ts) < BUY_SHARE_SAMPLE_MS
        {
            return;
        }
        if self.buy_share_history.len() >= CAP_BUY_SHARE {
            self.buy_share_history.pop_front();
        }
        self.buy_share_history.push_back((now_ms, share));
    }

    fn buy_share_at(&self, target_ms: i64) -> Option<f64> {
        let first = self.buy_share_history.front()?;
        if first.0 > target_ms + BUY_SHARE_SAMPLE_MS {
            return None;
        }
        self.buy_share_history
            .iter()
            .rev()
            .find(|(ts, _)| *ts <= target_ms)
            .or(Some(first))
            .map(|(_, share)| *share)
    }
}

fn current_buy_share(tbq: Option<f64>, tsq: Option<f64>) -> Option<f64> {
    let (b, s) = (tbq?, tsq?);
    let total = b + s;
    (total > 0.0 && total.is_finite()).then_some(b / total)
}

fn positive_f64(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|&v| v.is_finite() && v > 0.0)
}

fn non_neg_f64(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|&v| v.is_finite() && v >= 0.0)
}

fn non_neg_i64(value: Option<&Value>) -> Option<i64> {
    value.and_then(Value::as_i64).filter(|&v| v >= 0)
}

fn parse_rest_depth(depth: Option<&Value>) -> Vec<DepthLevel> {
    let buys = depth
        .and_then(|d| d.get("buy"))
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let sells = depth
        .and_then(|d| d.get("sell"))
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let count = buys.len().max(sells.len()).min(5);
    let mut levels = Vec::with_capacity(count);
    for i in 0..count {
        let b = buys.get(i);
        let s = sells.get(i);
        levels.push(DepthLevel {
            bid_qty: b.and_then(|x| non_neg_i64(x.get("quantity"))).unwrap_or(0),
            bid_price: b.and_then(|x| positive_f64(x.get("price"))).unwrap_or(0.0),
            ask_qty: s.and_then(|x| non_neg_i64(x.get("quantity"))).unwrap_or(0),
            ask_price: s.and_then(|x| positive_f64(x.get("price"))).unwrap_or(0.0),
        });
    }
    levels
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}
