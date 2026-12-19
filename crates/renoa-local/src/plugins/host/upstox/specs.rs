//! Tool specifications and input validators for the compiled `renoa.upstox`
//! Host plugin.

use std::fmt::Write as _;

use renoa_agent::{ToolError, ToolSpec};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{CANDLES, IPOS, MARKET_STATUS, NEWS, OPTION_CHAIN, QUOTES, SEARCH_INSTRUMENTS, TAPE};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SearchInput {
    pub(crate) query: String,
    #[serde(default)]
    pub(crate) exchange: Option<String>,
    #[serde(default)]
    pub(crate) instrument_type: Option<String>,
    #[serde(default)]
    pub(crate) limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QuotesInput {
    pub(crate) instrument_keys: Vec<String>,
    #[serde(default)]
    pub(crate) mode: Option<String>,
    #[serde(default)]
    pub(crate) interval: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CandlesInput {
    pub(crate) instrument_key: String,
    pub(crate) unit: String,
    pub(crate) interval: u16,
    #[serde(default)]
    pub(crate) intraday: bool,
    #[serde(default)]
    pub(crate) to_date: Option<String>,
    #[serde(default)]
    pub(crate) from_date: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IposInput {
    #[serde(default)]
    pub(crate) ipo_id: Option<String>,
    #[serde(default)]
    pub(crate) status: Option<String>,
    #[serde(default)]
    pub(crate) issue_type: Option<String>,
    #[serde(default)]
    pub(crate) page_number: Option<u32>,
    #[serde(default)]
    pub(crate) records: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewsInput {
    pub(crate) instrument_keys: Vec<String>,
    #[serde(default)]
    pub(crate) page_number: Option<u32>,
    #[serde(default)]
    pub(crate) page_size: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OptionChainInput {
    pub(crate) instrument_key: String,
    #[serde(default)]
    pub(crate) view: Option<String>,
    #[serde(default)]
    pub(crate) expiry_date: Option<String>,
    #[serde(default)]
    pub(crate) min_strike: Option<f64>,
    #[serde(default)]
    pub(crate) max_strike: Option<f64>,
    #[serde(default)]
    pub(crate) offset: Option<usize>,
    #[serde(default)]
    pub(crate) limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MarketStatusInput {
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) exchange: Option<String>,
    #[serde(default)]
    pub(crate) date: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TapeInput {
    pub(crate) instrument_keys: Vec<String>,
    #[serde(default)]
    pub(crate) interval: Option<String>,
    #[serde(default)]
    pub(crate) candles: Option<usize>,
}

#[derive(Clone, Copy)]
pub(crate) enum Operation {
    SearchInstruments,
    Quotes,
    Candles,
    Ipos,
    News,
    OptionChain,
    MarketStatus,
    Tape,
}

impl Operation {
    pub(crate) const ALL: [Self; 8] = [
        Self::SearchInstruments,
        Self::Quotes,
        Self::Candles,
        Self::Ipos,
        Self::News,
        Self::OptionChain,
        Self::MarketStatus,
        Self::Tape,
    ];
}

pub(crate) fn validate_single_key(key: &str) -> Result<(), ToolError> {
    let valid = !key.is_empty()
        && key.len() <= 96
        && key.contains('|')
        && !key.contains(',')
        && !key.contains("..")
        && !key.contains('/')
        && !key.contains('\\')
        && !key.contains('?')
        && !key.contains('#')
        && key.bytes().all(|b| (0x20..0x7f).contains(&b));
    if !valid {
        return Err(ToolError::invalid_input(format!(
            "invalid instrument_key `{key}`; expected format like `NSE_EQ|INE002A01018` or `NSE_INDEX|Nifty 50`"
        )));
    }
    Ok(())
}

pub(crate) fn validate_instrument_keys(
    keys: &[String],
    max: usize,
) -> Result<Vec<String>, ToolError> {
    if keys.is_empty() || keys.len() > max {
        return Err(ToolError::invalid_input(format!(
            "instrument_keys must contain between 1 and {max} keys"
        )));
    }
    let mut cleaned = Vec::with_capacity(keys.len());
    for raw in keys {
        let key = raw.trim();
        validate_single_key(key)?;
        cleaned.push(key.to_owned());
    }
    Ok(cleaned)
}

pub(crate) fn validate_candle_unit_interval(
    unit: &str,
    interval: u16,
    intraday: bool,
) -> Result<(), ToolError> {
    if intraday && matches!(unit, "weeks" | "months") {
        return Err(ToolError::invalid_input(format!(
            "unit `{unit}` is only supported for historical candles (intraday supports minutes, hours, or days)"
        )));
    }
    let ok = match unit {
        "minutes" => (1..=300).contains(&interval),
        "hours" => (1..=5).contains(&interval),
        "days" | "weeks" | "months" => interval == 1,
        _ => {
            return Err(ToolError::invalid_input(
                "unit must be minutes, hours, days, weeks, or months",
            ));
        }
    };
    if !ok {
        return Err(ToolError::invalid_input(format!(
            "interval `{interval}` is invalid for unit `{unit}`"
        )));
    }
    Ok(())
}

pub(crate) fn validate_iso_date(field: &str, value: &str) -> Result<(), ToolError> {
    let bytes = value.as_bytes();
    let shape_ok = bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit());
    if !shape_ok {
        return Err(ToolError::invalid_input(format!(
            "{field} must use YYYY-MM-DD format"
        )));
    }
    let year: u16 = value[0..4]
        .parse()
        .map_err(|_| ToolError::invalid_input(format!("{field} must use YYYY-MM-DD format")))?;
    let month: u8 = value[5..7]
        .parse()
        .map_err(|_| ToolError::invalid_input(format!("{field} must use YYYY-MM-DD format")))?;
    let day: u8 = value[8..10]
        .parse()
        .map_err(|_| ToolError::invalid_input(format!("{field} must use YYYY-MM-DD format")))?;
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap =
                (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
            if leap { 29 } else { 28 }
        }
        _ => 0,
    };
    if !(1900..=2100).contains(&year) || day == 0 || day > max_day {
        return Err(ToolError::invalid_input(format!(
            "{field} `{value}` is not a valid calendar date"
        )));
    }
    Ok(())
}

pub(crate) fn validate_path_id(field: &str, value: &str) -> Result<(), ToolError> {
    let ok = !value.is_empty()
        && value.len() <= 96
        && value != "."
        && value != ".."
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !ok {
        return Err(ToolError::invalid_input(format!(
            "{field} contains unsupported characters"
        )));
    }
    Ok(())
}

pub(crate) fn encode_path_segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 8);
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

pub(crate) fn build_spec(operation: Operation) -> ToolSpec {
    let (name, description, properties, required): (&str, &str, Value, Vec<&str>) = match operation
    {
        Operation::SearchInstruments => (
            SEARCH_INSTRUMENTS,
            "Search Upstox's daily NSE/BSE instrument master by trading symbol, company name, or ISIN to resolve exact instrument_keys (stocks, ETFs, indices, SMEs, F&O). Works without auth.",
            json!({
                "query": {"type": "string", "description": "Symbol, company name, or ISIN (e.g. RELIANCE, NIFTYBEES, Nifty 50)."},
                "exchange": {"type": "string", "enum": ["NSE", "BSE", "ALL"], "default": "NSE"},
                "instrument_type": {"type": "string", "description": "Optional filter: EQ, ETF, INDEX, SM, FUT, CE, PE."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 50, "default": 15}
            }),
            vec!["query"],
        ),
        Operation::Quotes => (
            QUOTES,
            "Fetch live real-time Upstox market quotes (v2 full, or v3 ohlc, ltp, option_greek) for 1 to 500 instrument_keys (50 max for option_greek).",
            json!({
                "instrument_keys": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 500},
                "mode": {"type": "string", "enum": ["full", "ohlc", "ltp", "option_greek"], "default": "full"},
                "interval": {"type": "string", "enum": ["1d", "I1", "I30"], "description": "Used when mode is ohlc (default 1d)."}
            }),
            vec!["instrument_keys"],
        ),
        Operation::Candles => (
            CANDLES,
            "Fetch Upstox v3 historical or current-session intraday OHLCV candles for one instrument_key. Historical supports minutes, hours, days, weeks, and months; intraday supports minutes, hours, and days only.",
            json!({
                "instrument_key": {"type": "string"},
                "unit": {"type": "string", "enum": ["minutes", "hours", "days", "weeks", "months"], "description": "Candle unit. Historical supports all five; intraday supports minutes, hours, and days only."},
                "interval": {"type": "integer", "minimum": 1, "maximum": 300},
                "intraday": {"type": "boolean", "default": false, "description": "True for current trading session intraday candles (minutes, hours, or days only)."},
                "to_date": {"type": "string", "description": "End date YYYY-MM-DD (required when intraday is false)."},
                "from_date": {"type": "string", "description": "Optional start date YYYY-MM-DD."}
            }),
            vec!["instrument_key", "unit", "interval"],
        ),
        Operation::Ipos => (
            IPOS,
            "List Indian Mainboard and SME IPOs (open, upcoming, closed, listed) or fetch detailed timelines and metrics for one ipo_id.",
            json!({
                "ipo_id": {"type": "string", "description": "If set, fetches details for this single IPO instead of listing."},
                "status": {"type": "string", "enum": ["open", "upcoming", "closed", "listed"]},
                "issue_type": {"type": "string", "enum": ["regular", "sme"]},
                "page_number": {"type": "integer", "minimum": 1},
                "records": {"type": "integer", "minimum": 1, "maximum": 30}
            }),
            vec![],
        ),
        Operation::News => (
            NEWS,
            "Fetch market news published over the past 7 days mapped to up to 30 instrument_keys.",
            json!({
                "instrument_keys": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 30},
                "page_number": {"type": "integer", "minimum": 1, "maximum": 100},
                "page_size": {"type": "integer", "minimum": 1, "maximum": 100}
            }),
            vec!["instrument_keys"],
        ),
        Operation::OptionChain => (
            OPTION_CHAIN,
            "Fetch paginated Upstox v2 option contracts (/v2/option/contract) or put/call option chain (/v2/option/chain) for an underlying instrument_key. Supports strike filtering and next_offset continuation so large chains fit cleanly within tool output limits.",
            json!({
                "instrument_key": {"type": "string"},
                "view": {"type": "string", "enum": ["contracts", "chain"], "description": "Optional endpoint selector: `contracts` lists option contracts (with optional expiry_date) and available_expiries; `chain` fetches the put/call chain (requires expiry_date). Defaults to `chain` when expiry_date is set and `contracts` otherwise."},
                "expiry_date": {"type": "string", "description": "Exact expiry date in YYYY-MM-DD format (required for `chain`, optional filter for `contracts`)."},
                "min_strike": {"type": "number", "minimum": 0, "description": "Optional minimum strike_price filter (inclusive)."},
                "max_strike": {"type": "number", "minimum": 0, "description": "Optional maximum strike_price filter (inclusive)."},
                "offset": {"type": "integer", "minimum": 0, "default": 0, "description": "Zero-based record offset for pagination (use next_offset from the previous response)."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 200, "default": 50, "description": "Maximum records per page (further capped automatically so the response fits within the Host output byte limit)."}
            }),
            vec!["instrument_key"],
        ),
        Operation::MarketStatus => (
            MARKET_STATUS,
            "Check live exchange status (NSE/BSE/NFO/MCX), full-year Indian market holidays, or market timings for a YYYY-MM-DD date.",
            json!({
                "kind": {"type": "string", "enum": ["status", "holidays", "timings"]},
                "exchange": {"type": "string", "description": "Used when kind is status (default NSE)."},
                "date": {"type": "string", "description": "YYYY-MM-DD date required when kind is timings."}
            }),
            vec!["kind"],
        ),
        Operation::Tape => return build_tape_spec(),
    };
    ToolSpec {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": properties,
            "required": required,
        }),
    }
}

fn build_tape_spec() -> ToolSpec {
    ToolSpec {
        name: TAPE.to_owned(),
        description: "Read live rolling market tape (5s/15s/1m OHLCV micro-candles, session high/low, drawdown from high, VWAP, pre-open auction IEP/IEQ, and top-5 bid/ask depth) via an auto-managed Upstox WebSocket V3 stream with automatic REST fallback. Subscriptions open automatically on first read and close cleanly after 15 minutes of inactivity; no start/stop calls needed. Safe to call in 5-10s Code Mode automation checks (read_only=true). Returns {\"interval\", \"as_of_ms\", \"instruments\": {<key>: {feed_state, tick_age_ms, ws_heartbeat_age_ms, market_status, reconnect_count, ws_error, ltp, prev_close, change_pct, vwap, vwap_pct, volume, iep, ieq, high, high_age_s, drawdown_from_high_pct, low, bounce_from_low_pct, best_bid, best_ask, spread_bps, tbq, tsq, buy_share, buy_share_30s_ago, buy_share_60s_ago, buy_share_delta_60s, top5_bids: [{price, qty}], top5_asks: [{price, qty}], candles: [{ts_ms, o, h, l, c, v, ticks}]}}}.".to_owned(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "instrument_keys": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 10, "description": "Upstox instrument_keys from upstox_search_instruments, e.g. [\"NSE_EQ|INE002A01018\"]."},
                "interval": {"type": "string", "enum": ["5s", "15s", "1m"], "default": "5s", "description": "Micro-candle interval (default 5s)."},
                "candles": {"type": "integer", "minimum": 1, "maximum": 60, "default": 12, "description": "Number of most recent micro-candles per instrument (default 12, max 60)."}
            },
            "required": ["instrument_keys"],
        }),
    }
}
