//! Zero-dependency protobuf wire decoder for Upstox `MarketDataFeedV3.proto`.
//!
//! Field numbers follow `upstox/upstox-python` `MarketDataFeedV3.proto` and
//! were verified against live `/v3/feed/market-data-feed/authorize` frames.
//! All wire lengths, nesting depths, and repeated counts are strictly bounded
//! so malformed or adversarial binary frames fail cleanly without panicking.

use std::collections::BTreeMap;

pub(crate) use super::wire::ProtoError;
use super::wire::{Reader, finite_f64, varint_to_i64};

const MAX_FEEDS_PER_FRAME: usize = 256;
const MAX_REPEATED_ITEMS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FeedType {
    InitialFeed,
    LiveFeed,
    MarketInfo,
    Unknown(u64),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DecodedFeedResponse {
    pub(crate) feed_type: Option<FeedType>,
    pub(crate) current_ts: Option<i64>,
    pub(crate) market_status: BTreeMap<String, &'static str>,
    pub(crate) feeds: BTreeMap<String, DecodedFeed>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DecodedFeed {
    pub(crate) ltp: Option<f64>,
    pub(crate) ltt: Option<i64>,
    pub(crate) ltq: Option<i64>,
    pub(crate) cp: Option<f64>,
    pub(crate) atp: Option<f64>,
    pub(crate) vtt: Option<i64>,
    pub(crate) tbq: Option<f64>,
    pub(crate) tsq: Option<f64>,
    /// Pre-open / IPO auction Indicative Equilibrium Price.
    pub(crate) iep: Option<f64>,
    /// Pre-open / IPO auction Indicative Equilibrium Quantity.
    pub(crate) ieq: Option<i64>,
    pub(crate) depth: Vec<DepthLevel>,
    pub(crate) daily_ohlc: Option<OhlcBar>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct DepthLevel {
    pub(crate) bid_qty: i64,
    pub(crate) bid_price: f64,
    pub(crate) ask_qty: i64,
    pub(crate) ask_price: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct OhlcBar {
    pub(crate) open: f64,
    pub(crate) high: f64,
    pub(crate) low: f64,
    pub(crate) close: f64,
    pub(crate) vol: i64,
    pub(crate) ts: i64,
}

/// Decodes one binary `FeedResponse` frame from Upstox WebSocket V3.
pub(crate) fn decode_feed_response(bytes: &[u8]) -> Result<DecodedFeedResponse, ProtoError> {
    let mut reader = Reader::new(bytes, 0);
    let mut out = DecodedFeedResponse::default();
    let mut feed_type = FeedType::InitialFeed;
    let mut feed_entries = 0_usize;
    while !reader.is_empty() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (1, 0) => {
                feed_type = match reader.read_varint()? {
                    0 => FeedType::InitialFeed,
                    1 => FeedType::LiveFeed,
                    2 => FeedType::MarketInfo,
                    other => FeedType::Unknown(other),
                };
            }
            (2, 2) => {
                if feed_entries >= MAX_FEEDS_PER_FRAME {
                    return Err(ProtoError::CollectionLimit);
                }
                feed_entries += 1;
                let entry = reader.read_bytes()?;
                if let Some((key, feed)) = decode_feed_entry(entry, 1)? {
                    out.feeds.insert(key, feed);
                }
            }
            (3, 0) => {
                out.current_ts = Some(varint_to_i64(reader.read_varint()?));
            }
            (4, 2) => {
                let info = reader.read_bytes()?;
                decode_market_info(info, 1, &mut out.market_status)?;
            }
            (_, wire) => reader.skip(wire)?,
        }
    }
    out.feed_type = Some(feed_type);
    Ok(out)
}

fn decode_market_info(
    bytes: &[u8],
    depth: usize,
    out: &mut BTreeMap<String, &'static str>,
) -> Result<(), ProtoError> {
    let mut reader = Reader::new(bytes, depth);
    let mut entries = 0_usize;
    while !reader.is_empty() {
        let (field, wire) = reader.read_tag()?;
        if field == 1 && wire == 2 {
            if entries >= MAX_REPEATED_ITEMS {
                return Err(ProtoError::CollectionLimit);
            }
            entries += 1;
            let entry = reader.read_bytes()?;
            let mut er = Reader::new(entry, depth + 1);
            let mut segment = None;
            let mut status = 0_u64;
            while !er.is_empty() {
                let (ef, ew) = er.read_tag()?;
                match (ef, ew) {
                    (1, 2) => segment = Some(er.read_string()?),
                    (2, 0) => status = er.read_varint()?,
                    (_, w) => er.skip(w)?,
                }
            }
            if let Some(seg) = segment {
                out.insert(seg, market_status_label(status));
            }
        } else {
            reader.skip(wire)?;
        }
    }
    Ok(())
}

const fn market_status_label(code: u64) -> &'static str {
    match code {
        0 => "PRE_OPEN_START",
        1 => "PRE_OPEN_END",
        2 => "NORMAL_OPEN",
        3 => "NORMAL_CLOSE",
        4 => "CLOSING_START",
        5 => "CLOSING_END",
        _ => "UNKNOWN",
    }
}

fn decode_feed_entry(
    bytes: &[u8],
    depth: usize,
) -> Result<Option<(String, DecodedFeed)>, ProtoError> {
    let mut reader = Reader::new(bytes, depth);
    let mut key = None;
    let mut feed = None;
    while !reader.is_empty() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (1, 2) => key = Some(reader.read_string()?),
            (2, 2) => feed = Some(decode_feed(reader.read_bytes()?, depth + 1)?),
            (_, w) => reader.skip(w)?,
        }
    }
    Ok(key.zip(feed))
}

fn decode_feed(bytes: &[u8], depth: usize) -> Result<DecodedFeed, ProtoError> {
    let mut reader = Reader::new(bytes, depth);
    let mut out = DecodedFeed::default();
    while !reader.is_empty() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (1, 2) => decode_ltpc(reader.read_bytes()?, depth + 1, &mut out)?,
            (2, 2) => decode_full_feed(reader.read_bytes()?, depth + 1, &mut out)?,
            (3, 2) => decode_first_level_with_greeks(reader.read_bytes()?, depth + 1, &mut out)?,
            (_, w) => reader.skip(w)?,
        }
    }
    Ok(out)
}

fn decode_full_feed(bytes: &[u8], depth: usize, out: &mut DecodedFeed) -> Result<(), ProtoError> {
    let mut reader = Reader::new(bytes, depth);
    while !reader.is_empty() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (1, 2) => decode_market_full_feed(reader.read_bytes()?, depth + 1, out)?,
            (2, 2) => decode_index_full_feed(reader.read_bytes()?, depth + 1, out)?,
            (_, w) => reader.skip(w)?,
        }
    }
    Ok(())
}

fn decode_market_full_feed(
    bytes: &[u8],
    depth: usize,
    out: &mut DecodedFeed,
) -> Result<(), ProtoError> {
    let mut reader = Reader::new(bytes, depth);
    while !reader.is_empty() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (1, 2) => decode_ltpc(reader.read_bytes()?, depth + 1, out)?,
            (2, 2) => decode_market_level(reader.read_bytes()?, depth + 1, out)?,
            (4, 2) => decode_market_ohlc(reader.read_bytes()?, depth + 1, out)?,
            (5, 1) => out.atp = finite_f64(reader.read_f64()?),
            (6, 0) => out.vtt = Some(varint_to_i64(reader.read_varint()?)),
            (9, 1) => out.tbq = finite_f64(reader.read_f64()?),
            (10, 1) => out.tsq = finite_f64(reader.read_f64()?),
            (11, 1) => {
                if let Some(v) = finite_f64(reader.read_f64()?)
                    && v > 0.0
                {
                    out.iep = Some(v);
                }
            }
            (13, 0) => {
                let qty = varint_to_i64(reader.read_varint()?);
                if qty > 0 {
                    out.ieq = Some(qty);
                }
            }
            (_, w) => reader.skip(w)?,
        }
    }
    Ok(())
}

fn decode_index_full_feed(
    bytes: &[u8],
    depth: usize,
    out: &mut DecodedFeed,
) -> Result<(), ProtoError> {
    let mut reader = Reader::new(bytes, depth);
    while !reader.is_empty() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (1, 2) => decode_ltpc(reader.read_bytes()?, depth + 1, out)?,
            (2, 2) => decode_market_ohlc(reader.read_bytes()?, depth + 1, out)?,
            (_, w) => reader.skip(w)?,
        }
    }
    Ok(())
}

fn decode_first_level_with_greeks(
    bytes: &[u8],
    depth: usize,
    out: &mut DecodedFeed,
) -> Result<(), ProtoError> {
    let mut reader = Reader::new(bytes, depth);
    while !reader.is_empty() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (1, 2) => decode_ltpc(reader.read_bytes()?, depth + 1, out)?,
            (2, 2) => {
                if out.depth.len() >= MAX_REPEATED_ITEMS {
                    return Err(ProtoError::CollectionLimit);
                }
                out.depth
                    .push(decode_quote(reader.read_bytes()?, depth + 1)?);
            }
            (_, w) => reader.skip(w)?,
        }
    }
    Ok(())
}

fn decode_ltpc(bytes: &[u8], depth: usize, out: &mut DecodedFeed) -> Result<(), ProtoError> {
    let mut reader = Reader::new(bytes, depth);
    while !reader.is_empty() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (1, 1) => out.ltp = finite_f64(reader.read_f64()?),
            (2, 0) => out.ltt = Some(varint_to_i64(reader.read_varint()?)),
            (3, 0) => out.ltq = Some(varint_to_i64(reader.read_varint()?)),
            (4, 1) => out.cp = finite_f64(reader.read_f64()?),
            (5, 2) => {
                let raw = reader.read_bytes()?;
                if let Some(v) = decode_double_value(raw, depth + 1)?
                    && out.iep.is_none()
                    && v > 0.0
                {
                    out.iep = Some(v);
                }
            }
            (6, 2) => {
                let raw = reader.read_bytes()?;
                if let Some(v) = decode_double_value(raw, depth + 1)?
                    && out.atp.is_none()
                    && v > 0.0
                {
                    out.atp = Some(v);
                }
            }
            (_, w) => reader.skip(w)?,
        }
    }
    Ok(())
}

fn decode_double_value(bytes: &[u8], depth: usize) -> Result<Option<f64>, ProtoError> {
    let mut reader = Reader::new(bytes, depth);
    let mut val = None;
    while !reader.is_empty() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (1, 1) => val = finite_f64(reader.read_f64()?),
            (_, w) => reader.skip(w)?,
        }
    }
    Ok(val)
}

fn decode_market_level(
    bytes: &[u8],
    depth: usize,
    out: &mut DecodedFeed,
) -> Result<(), ProtoError> {
    let mut reader = Reader::new(bytes, depth);
    while !reader.is_empty() {
        let (field, wire) = reader.read_tag()?;
        if field == 1 && wire == 2 {
            if out.depth.len() >= MAX_REPEATED_ITEMS {
                return Err(ProtoError::CollectionLimit);
            }
            out.depth
                .push(decode_quote(reader.read_bytes()?, depth + 1)?);
        } else {
            reader.skip(wire)?;
        }
    }
    Ok(())
}

fn decode_quote(bytes: &[u8], depth: usize) -> Result<DepthLevel, ProtoError> {
    let mut reader = Reader::new(bytes, depth);
    let mut q = DepthLevel::default();
    while !reader.is_empty() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (1, 0) => q.bid_qty = varint_to_i64(reader.read_varint()?),
            (2, 1) => q.bid_price = finite_f64(reader.read_f64()?).unwrap_or(0.0),
            (3, 0) => q.ask_qty = varint_to_i64(reader.read_varint()?),
            (4, 1) => q.ask_price = finite_f64(reader.read_f64()?).unwrap_or(0.0),
            (_, w) => reader.skip(w)?,
        }
    }
    Ok(q)
}

fn decode_market_ohlc(bytes: &[u8], depth: usize, out: &mut DecodedFeed) -> Result<(), ProtoError> {
    let mut reader = Reader::new(bytes, depth);
    let mut count = 0_usize;
    while !reader.is_empty() {
        let (field, wire) = reader.read_tag()?;
        if field == 1 && wire == 2 {
            count += 1;
            if count > MAX_REPEATED_ITEMS {
                return Err(ProtoError::CollectionLimit);
            }
            let (interval, bar) = decode_ohlc(reader.read_bytes()?, depth + 1)?;
            if interval.as_deref() == Some("1d") {
                out.daily_ohlc = Some(bar);
            }
        } else {
            reader.skip(wire)?;
        }
    }
    Ok(())
}

fn decode_ohlc(bytes: &[u8], depth: usize) -> Result<(Option<String>, OhlcBar), ProtoError> {
    let mut reader = Reader::new(bytes, depth);
    let mut interval = None;
    let mut bar = OhlcBar::default();
    while !reader.is_empty() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (1, 2) => interval = Some(reader.read_string()?),
            (2, 1) => bar.open = finite_f64(reader.read_f64()?).unwrap_or(0.0),
            (3, 1) => bar.high = finite_f64(reader.read_f64()?).unwrap_or(0.0),
            (4, 1) => bar.low = finite_f64(reader.read_f64()?).unwrap_or(0.0),
            (5, 1) => bar.close = finite_f64(reader.read_f64()?).unwrap_or(0.0),
            (6, 0) => bar.vol = varint_to_i64(reader.read_varint()?),
            (7, 0) => bar.ts = varint_to_i64(reader.read_varint()?),
            (_, w) => reader.skip(w)?,
        }
    }
    Ok((interval, bar))
}
