//! Paginated, strike-filtered Upstox v2 option contracts and put/call option
//! chain queries.
//!
//! Keeps structured records inside the Host's output byte cap by slicing pages
//! adaptively and returning `has_more` / `next_offset` continuations instead of
//! falling back to truncated text previews.

use std::collections::BTreeSet;

use renoa_agent::ToolError;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    specs::{OptionChainInput, validate_iso_date, validate_single_key},
    tools::{UpstoxContext, map_http_error},
};

const DEFAULT_PAGE_LIMIT: usize = 50;
const MAX_PAGE_LIMIT: usize = 200;
const ENVELOPE_MARGIN_BYTES: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq)]
enum OptionView {
    Contracts,
    Chain,
}

impl OptionView {
    fn as_str(self) -> &'static str {
        match self {
            Self::Contracts => "contracts",
            Self::Chain => "chain",
        }
    }
}

pub(super) async fn run_option_chain(
    ctx: &UpstoxContext,
    call_id: &str,
    args: Value,
    cancellation: &CancellationToken,
) -> Result<Value, ToolError> {
    let input: OptionChainInput = crate::tool_input::decode(args)?;
    let key = input.instrument_key.trim();
    validate_single_key(key)?;
    let view = resolve_view(input.view.as_deref(), input.expiry_date.is_some())?;
    let expiry = input.expiry_date.as_deref().map(str::trim);
    if let Some(date) = expiry {
        validate_iso_date("expiry_date", date)?;
    }
    if view == OptionView::Chain && expiry.is_none() {
        return Err(ToolError::invalid_input(
            "expiry_date (YYYY-MM-DD) is required when view is `chain`",
        ));
    }
    validate_strike_bounds(input.min_strike, input.max_strike)?;
    let limit = input.limit.unwrap_or(DEFAULT_PAGE_LIMIT);
    if !(1..=MAX_PAGE_LIMIT).contains(&limit) {
        return Err(ToolError::invalid_input(format!(
            "limit must be between 1 and {MAX_PAGE_LIMIT}"
        )));
    }
    let offset = input.offset.unwrap_or(0);

    let mut query = vec![("instrument_key", key.to_owned())];
    if let Some(date) = expiry {
        query.push(("expiry_date", date.to_owned()));
    }
    let path = match view {
        OptionView::Contracts => "/v2/option/contract",
        OptionView::Chain => "/v2/option/chain",
    };

    let cred = ctx
        .resolve_credential(call_id, cancellation.clone())
        .await?;
    let raw = ctx
        .client()?
        .get_json(path, &query, Some(&cred), cancellation)
        .await
        .map_err(map_http_error)?;

    paginate_response(
        raw,
        view,
        key,
        expiry,
        input.min_strike,
        input.max_strike,
        offset,
        limit,
    )
}

fn resolve_view(raw: Option<&str>, has_expiry: bool) -> Result<OptionView, ToolError> {
    match raw {
        Some("chain") => Ok(OptionView::Chain),
        None if has_expiry => Ok(OptionView::Chain),
        Some("contracts") | None => Ok(OptionView::Contracts),
        Some(other) => Err(ToolError::invalid_input(format!(
            "view `{other}` must be `contracts` or `chain`"
        ))),
    }
}

fn validate_strike_bounds(
    min_strike: Option<f64>,
    max_strike: Option<f64>,
) -> Result<(), ToolError> {
    if let Some(min) = min_strike
        && (!min.is_finite() || min < 0.0)
    {
        return Err(ToolError::invalid_input(
            "min_strike must be a non-negative finite number",
        ));
    }
    if let Some(max) = max_strike
        && (!max.is_finite() || max < 0.0)
    {
        return Err(ToolError::invalid_input(
            "max_strike must be a non-negative finite number",
        ));
    }
    if let (Some(min), Some(max)) = (min_strike, max_strike)
        && min > max
    {
        return Err(ToolError::invalid_input(
            "min_strike must not exceed max_strike",
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn paginate_response(
    raw: Value,
    view: OptionView,
    instrument_key: &str,
    expiry_date: Option<&str>,
    min_strike: Option<f64>,
    max_strike: Option<f64>,
    offset: usize,
    limit: usize,
) -> Result<Value, ToolError> {
    let Some(records) = raw.get("data").and_then(Value::as_array) else {
        return Ok(raw);
    };

    let available_expiries = (view == OptionView::Contracts).then(|| collect_expiries(records));
    let filtered: Vec<&Value> = records
        .iter()
        .filter(|record| matches_strike_bounds(record, min_strike, max_strike))
        .collect();
    let total_records = filtered.len();
    let start = offset.min(total_records);

    let status = raw
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("success");
    let mut envelope = build_envelope(
        status,
        view,
        instrument_key,
        expiry_date,
        available_expiries.as_ref(),
        total_records,
        start,
    );
    let base_bytes = serde_json::to_string(&Value::Object(envelope.clone()))
        .map_err(|error| ToolError::internal(error.to_string()))?
        .len();
    let budget = crate::output::MAX_TOOL_OUTPUT_BYTES
        .saturating_sub(base_bytes)
        .saturating_sub(ENVELOPE_MARGIN_BYTES);

    let mut page = Vec::new();
    let mut used_bytes = 0usize;
    for record in filtered.iter().skip(start).take(limit) {
        let item_bytes = serde_json::to_string(record)
            .map_err(|error| ToolError::internal(error.to_string()))?
            .len()
            + 1;
        if !page.is_empty() && used_bytes.saturating_add(item_bytes) > budget {
            break;
        }
        used_bytes = used_bytes.saturating_add(item_bytes);
        page.push((*record).clone());
    }

    let returned = page.len();
    let next = start + returned;
    let has_more = next < total_records;
    envelope.insert("returned".to_owned(), json!(returned));
    envelope.insert("has_more".to_owned(), json!(has_more));
    if has_more {
        envelope.insert("next_offset".to_owned(), json!(next));
    }
    envelope.insert("data".to_owned(), Value::Array(page));
    Ok(Value::Object(envelope))
}

fn collect_expiries(records: &[Value]) -> Vec<String> {
    let mut expiries = BTreeSet::new();
    for record in records {
        if let Some(expiry) = record.get("expiry").and_then(Value::as_str)
            && !expiry.is_empty()
        {
            expiries.insert(expiry.to_owned());
        }
    }
    expiries.into_iter().collect()
}

fn matches_strike_bounds(record: &Value, min_strike: Option<f64>, max_strike: Option<f64>) -> bool {
    if min_strike.is_none() && max_strike.is_none() {
        return true;
    }
    let Some(strike) = record.get("strike_price").and_then(Value::as_f64) else {
        return false;
    };
    if let Some(min) = min_strike
        && strike < min
    {
        return false;
    }
    if let Some(max) = max_strike
        && strike > max
    {
        return false;
    }
    true
}

fn build_envelope(
    status: &str,
    view: OptionView,
    instrument_key: &str,
    expiry_date: Option<&str>,
    available_expiries: Option<&Vec<String>>,
    total_records: usize,
    offset: usize,
) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("status".to_owned(), json!(status));
    map.insert("view".to_owned(), json!(view.as_str()));
    map.insert("instrument_key".to_owned(), json!(instrument_key));
    if let Some(date) = expiry_date {
        map.insert("expiry_date".to_owned(), json!(date));
    }
    if let Some(expiries) = available_expiries {
        map.insert("available_expiries".to_owned(), json!(expiries));
    }
    map.insert("total_records".to_owned(), json!(total_records));
    map.insert("offset".to_owned(), json!(offset));
    map.insert("returned".to_owned(), json!(0));
    map.insert("has_more".to_owned(), json!(false));
    map.insert("data".to_owned(), Value::Array(Vec::new()));
    map
}
