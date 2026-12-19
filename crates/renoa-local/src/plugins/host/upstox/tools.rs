//! Read-only Upstox market tool execution for the compiled `renoa.upstox`
//! Host plugin.

use std::sync::Arc;

use renoa_agent::{
    BoxFuture, ContentBlock, Tool, ToolCall, ToolError, ToolOutput, ToolSpec, ToolUpdates,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub(crate) use super::specs::Operation;
use super::{
    CREDENTIAL_ID, PLUGIN_ID, UpstoxTurn,
    client::{UpstoxClient, UpstoxHttpError},
    instruments::{self, ExchangeScope},
    option_chain::run_option_chain,
    specs::{
        CandlesInput, IposInput, MarketStatusInput, NewsInput, QuotesInput, SearchInput, TapeInput,
        build_spec, encode_path_segment, validate_candle_unit_interval, validate_instrument_keys,
        validate_iso_date, validate_path_id, validate_single_key,
    },
    stream::{
        DEFAULT_CANDLES_RETURNED, MAX_CANDLES_RETURNED, MAX_TAPE_KEYS_PER_CALL, TapeInterval,
    },
};
use crate::mcp::{McpConnectionAuth, McpCredentialHeader};

const MAX_SEARCH_LIMIT: usize = 50;
const DEFAULT_SEARCH_LIMIT: usize = 15;
const MAX_QUOTES_KEYS: usize = 500;
const MAX_GREEK_KEYS: usize = 50;
const MAX_NEWS_KEYS: usize = 30;

pub(crate) struct UpstoxContext {
    turn: UpstoxTurn,
    client: Result<UpstoxClient, UpstoxHttpError>,
}

impl UpstoxContext {
    pub(crate) fn new(turn: UpstoxTurn) -> Self {
        let client = UpstoxClient::new(turn.api_origin.clone(), turn.assets_origin.clone());
        Self { turn, client }
    }

    pub(super) fn client(&self) -> Result<&UpstoxClient, ToolError> {
        self.client
            .as_ref()
            .map_err(|error| ToolError::internal(error.to_string()))
    }

    pub(super) async fn resolve_credential(
        &self,
        call_id: &str,
        cancellation: CancellationToken,
    ) -> Result<McpCredentialHeader, ToolError> {
        let auth = McpConnectionAuth::SecretServiceBearer {
            credential_id: CREDENTIAL_ID.to_owned(),
        };
        let op_id = match self.turn.command {
            Some(cmd) => format!("upstox:{}:{cmd}:{call_id}", self.turn.session),
            None => format!("upstox:{}:{call_id}", self.turn.session),
        };
        let header = self
            .turn
            .authorizations
            .resolve(
                PLUGIN_ID,
                self.client()?.api_origin(),
                &auth,
                &op_id,
                cancellation,
            )
            .await
            .map_err(|error| {
                ToolError::unavailable(format!(
                    "Upstox Analytics Token (`{CREDENTIAL_ID}`) is not configured or unavailable: {error}. Run plugin_manage configure_plugin with plugin_id `renoa.upstox` and settings {{}} to store the read-only Analytics Token (or settings {{\"replace_token\": true}} to rotate an expired token)."
                ))
            })?;
        header.ok_or_else(|| {
            ToolError::unavailable(format!(
                "Upstox Analytics Token (`{CREDENTIAL_ID}`) is missing. Run plugin_manage configure_plugin with plugin_id `renoa.upstox` and settings {{}} to set it up."
            ))
        })
    }
}

pub(crate) struct UpstoxTool {
    context: Arc<UpstoxContext>,
    operation: Operation,
    spec: ToolSpec,
}

impl UpstoxTool {
    pub(crate) fn new(context: Arc<UpstoxContext>, operation: Operation) -> Self {
        Self {
            context,
            operation,
            spec: build_spec(operation),
        }
    }
}

impl Tool for UpstoxTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(
        &self,
        call: ToolCall,
        cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            if call.name != self.spec.name {
                return Err(ToolError::invalid_input(format!(
                    "tool binding `{}` cannot execute `{}`",
                    self.spec.name, call.name
                )));
            }
            let payload = match self.operation {
                Operation::SearchInstruments => {
                    run_search(&self.context, call.arguments, &cancellation).await?
                }
                Operation::Quotes => {
                    run_quotes(&self.context, &call.id, call.arguments, &cancellation).await?
                }
                Operation::Candles => {
                    run_candles(&self.context, &call.id, call.arguments, &cancellation).await?
                }
                Operation::Ipos => {
                    run_ipos(&self.context, &call.id, call.arguments, &cancellation).await?
                }
                Operation::News => {
                    run_news(&self.context, &call.id, call.arguments, &cancellation).await?
                }
                Operation::OptionChain => {
                    run_option_chain(&self.context, &call.id, call.arguments, &cancellation).await?
                }
                Operation::MarketStatus => {
                    run_market_status(&self.context, &call.id, call.arguments, &cancellation)
                        .await?
                }
                Operation::Tape => {
                    run_tape(&self.context, &call.id, call.arguments, &cancellation).await?
                }
            };
            encode_bounded(&payload)
        })
    }
}

async fn run_search(
    ctx: &UpstoxContext,
    args: Value,
    cancellation: &CancellationToken,
) -> Result<Value, ToolError> {
    let input: SearchInput = crate::tool_input::decode(args)?;
    let query = input.query.trim();
    if query.is_empty() || query.len() > 80 {
        return Err(ToolError::invalid_input(
            "query must be 1 to 80 non-empty characters",
        ));
    }
    let exchange =
        ExchangeScope::parse(input.exchange.as_deref()).map_err(ToolError::invalid_input)?;
    let limit = input
        .limit
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT);
    let matches = instruments::search(
        ctx.client()?,
        &ctx.turn.cache_directory,
        query,
        exchange,
        input.instrument_type.as_deref(),
        limit,
        cancellation,
    )
    .await
    .map_err(map_http_error)?;
    Ok(json!({
        "query": query,
        "exchange": exchange.as_str(),
        "count": matches.len(),
        "instruments": matches,
    }))
}

async fn run_quotes(
    ctx: &UpstoxContext,
    call_id: &str,
    args: Value,
    cancellation: &CancellationToken,
) -> Result<Value, ToolError> {
    let input: QuotesInput = crate::tool_input::decode(args)?;
    let mode = input.mode.as_deref().unwrap_or("full");
    let (path, max_keys, need_interval) = match mode {
        "full" => ("/v2/market-quote/quotes", MAX_QUOTES_KEYS, false),
        "ohlc" => ("/v3/market-quote/ohlc", MAX_QUOTES_KEYS, true),
        "ltp" => ("/v3/market-quote/ltp", MAX_QUOTES_KEYS, false),
        "option_greek" => ("/v3/market-quote/option-greek", MAX_GREEK_KEYS, false),
        other => {
            return Err(ToolError::invalid_input(format!(
                "mode `{other}` must be one of full, ohlc, ltp, or option_greek"
            )));
        }
    };
    let keys = validate_instrument_keys(&input.instrument_keys, max_keys)?;
    let mut query = vec![("instrument_key", keys.join(","))];
    if need_interval {
        let interval = input.interval.as_deref().unwrap_or("1d");
        if !matches!(interval, "1d" | "I1" | "I30") {
            return Err(ToolError::invalid_input(format!(
                "interval `{interval}` for ohlc must be 1d, I1, or I30"
            )));
        }
        query.push(("interval", interval.to_owned()));
    }
    let cred = ctx
        .resolve_credential(call_id, cancellation.clone())
        .await?;
    ctx.client()?
        .get_json(path, &query, Some(&cred), cancellation)
        .await
        .map_err(map_http_error)
}

async fn run_candles(
    ctx: &UpstoxContext,
    call_id: &str,
    args: Value,
    cancellation: &CancellationToken,
) -> Result<Value, ToolError> {
    let input: CandlesInput = crate::tool_input::decode(args)?;
    let key = input.instrument_key.trim();
    validate_single_key(key)?;
    validate_candle_unit_interval(&input.unit, input.interval, input.intraday)?;
    let encoded_key = encode_path_segment(key);
    let path = if input.intraday {
        format!(
            "/v3/historical-candle/intraday/{encoded_key}/{}/{}",
            input.unit, input.interval
        )
    } else {
        let to_date = input.to_date.as_deref().ok_or_else(|| {
            ToolError::invalid_input("to_date (YYYY-MM-DD) is required when intraday is false")
        })?;
        validate_iso_date("to_date", to_date)?;
        if let Some(from_date) = input.from_date.as_deref() {
            validate_iso_date("from_date", from_date)?;
            if from_date > to_date {
                return Err(ToolError::invalid_input(
                    "from_date must not be after to_date",
                ));
            }
            format!(
                "/v3/historical-candle/{encoded_key}/{}/{}/{to_date}/{from_date}",
                input.unit, input.interval
            )
        } else {
            format!(
                "/v3/historical-candle/{encoded_key}/{}/{}/{to_date}",
                input.unit, input.interval
            )
        }
    };
    let cred = ctx
        .resolve_credential(call_id, cancellation.clone())
        .await?;
    ctx.client()?
        .get_json(&path, &[], Some(&cred), cancellation)
        .await
        .map_err(map_http_error)
}

async fn run_ipos(
    ctx: &UpstoxContext,
    call_id: &str,
    args: Value,
    cancellation: &CancellationToken,
) -> Result<Value, ToolError> {
    let input: IposInput = crate::tool_input::decode(args)?;
    let (path, query) = if let Some(id) = input.ipo_id.as_deref() {
        validate_path_id("ipo_id", id)?;
        (format!("/v2/ipos/{id}"), Vec::new())
    } else {
        let mut query = Vec::new();
        if let Some(status) = input.status.as_deref() {
            if !matches!(status, "open" | "upcoming" | "closed" | "listed") {
                return Err(ToolError::invalid_input(
                    "status must be one of open, upcoming, closed, or listed",
                ));
            }
            query.push(("status", status.to_owned()));
        }
        if let Some(issue_type) = input.issue_type.as_deref() {
            if !matches!(issue_type, "regular" | "sme") {
                return Err(ToolError::invalid_input(
                    "issue_type must be regular or sme",
                ));
            }
            query.push(("issue_type", issue_type.to_owned()));
        }
        if let Some(page) = input.page_number {
            if page == 0 {
                return Err(ToolError::invalid_input("page_number must be >= 1"));
            }
            query.push(("page_number", page.to_string()));
        }
        if let Some(records) = input.records {
            if !(1..=30).contains(&records) {
                return Err(ToolError::invalid_input("records must be between 1 and 30"));
            }
            query.push(("records", records.to_string()));
        }
        ("/v2/ipos".to_owned(), query)
    };
    let cred = ctx
        .resolve_credential(call_id, cancellation.clone())
        .await?;
    ctx.client()?
        .get_json(&path, &query, Some(&cred), cancellation)
        .await
        .map_err(map_http_error)
}

async fn run_news(
    ctx: &UpstoxContext,
    call_id: &str,
    args: Value,
    cancellation: &CancellationToken,
) -> Result<Value, ToolError> {
    let input: NewsInput = crate::tool_input::decode(args)?;
    let keys = validate_instrument_keys(&input.instrument_keys, MAX_NEWS_KEYS)?;
    let mut query = vec![
        ("category", "instrument_keys".to_owned()),
        ("instrument_keys", keys.join(",")),
    ];
    if let Some(page) = input.page_number {
        if !(1..=100).contains(&page) {
            return Err(ToolError::invalid_input(
                "page_number must be between 1 and 100",
            ));
        }
        query.push(("page_number", page.to_string()));
    }
    if let Some(size) = input.page_size {
        if !(1..=100).contains(&size) {
            return Err(ToolError::invalid_input(
                "page_size must be between 1 and 100",
            ));
        }
        query.push(("page_size", size.to_string()));
    }
    let cred = ctx
        .resolve_credential(call_id, cancellation.clone())
        .await?;
    ctx.client()?
        .get_json("/v2/news", &query, Some(&cred), cancellation)
        .await
        .map_err(map_http_error)
}

async fn run_market_status(
    ctx: &UpstoxContext,
    call_id: &str,
    args: Value,
    cancellation: &CancellationToken,
) -> Result<Value, ToolError> {
    let input: MarketStatusInput = crate::tool_input::decode(args)?;
    match input.kind.as_str() {
        "holidays" => ctx
            .client()?
            .get_json("/v2/market/holidays", &[], None, cancellation)
            .await
            .map_err(map_http_error),
        "timings" => {
            let date = input.date.as_deref().ok_or_else(|| {
                ToolError::invalid_input("date (YYYY-MM-DD) is required when kind is `timings`")
            })?;
            validate_iso_date("date", date)?;
            ctx.client()?
                .get_json(
                    &format!("/v2/market/timings/{date}"),
                    &[],
                    None,
                    cancellation,
                )
                .await
                .map_err(map_http_error)
        }
        "status" => {
            let exch = input
                .exchange
                .as_deref()
                .unwrap_or("NSE")
                .to_ascii_uppercase();
            if !matches!(
                exch.as_str(),
                "NSE" | "BSE" | "NFO" | "BFO" | "MCX" | "CDS" | "NSCOM" | "BCD"
            ) {
                return Err(ToolError::invalid_input(format!(
                    "unsupported exchange `{exch}`"
                )));
            }
            let cred = ctx
                .resolve_credential(call_id, cancellation.clone())
                .await?;
            ctx.client()?
                .get_json(
                    &format!("/v2/market/status/{exch}"),
                    &[],
                    Some(&cred),
                    cancellation,
                )
                .await
                .map_err(map_http_error)
        }
        other => Err(ToolError::invalid_input(format!(
            "kind `{other}` must be status, holidays, or timings"
        ))),
    }
}

async fn run_tape(
    ctx: &UpstoxContext,
    call_id: &str,
    args: Value,
    cancellation: &CancellationToken,
) -> Result<Value, ToolError> {
    let input: TapeInput = crate::tool_input::decode(args)?;
    let keys = validate_instrument_keys(&input.instrument_keys, MAX_TAPE_KEYS_PER_CALL)?;
    let interval =
        TapeInterval::parse(input.interval.as_deref()).map_err(ToolError::invalid_input)?;
    let candles = input
        .candles
        .unwrap_or(DEFAULT_CANDLES_RETURNED)
        .clamp(1, MAX_CANDLES_RETURNED);
    let cred = ctx
        .resolve_credential(call_id, cancellation.clone())
        .await?;
    ctx.turn
        .stream
        .read_tape(super::stream::hub::TapeReadRequest {
            keys: &keys,
            interval,
            candle_limit: candles,
            client: ctx.client()?,
            authorizations: &ctx.turn.authorizations,
            credential: &cred,
            cancellation,
        })
        .await
}

pub(super) fn map_http_error(error: UpstoxHttpError) -> ToolError {
    match error {
        UpstoxHttpError::Cancelled => ToolError::cancelled("Upstox request cancelled", false),
        UpstoxHttpError::InvalidUrl(msg) => ToolError::invalid_input(msg),
        UpstoxHttpError::Unauthorized { .. } => ToolError::permission_denied(format!(
            "{error}. Run plugin_manage configure_plugin with plugin_id `renoa.upstox` and settings {{\"replace_token\": true}} to securely rotate the Analytics Token."
        )),
        other => ToolError::unavailable(other.to_string()),
    }
}

fn encode_bounded(payload: &Value) -> Result<ToolOutput, ToolError> {
    let text =
        serde_json::to_string(&payload).map_err(|error| ToolError::internal(error.to_string()))?;
    if text.len() <= crate::output::MAX_TOOL_OUTPUT_BYTES {
        return Ok(ToolOutput {
            content: vec![ContentBlock::text(text)],
            details: None,
            is_error: false,
            closing: None,
        });
    }
    let truncated = json!({
        "truncated": true,
        "original_bytes": text.len(),
        "max_bytes": crate::output::MAX_TOOL_OUTPUT_BYTES,
        "hint": "Narrow the request (fewer instrument_keys, shorter date range, or smaller page_size).",
        "preview": text.chars().take(4_000).collect::<String>(),
    });
    let summary = serde_json::to_string(&truncated)
        .map_err(|error| ToolError::internal(error.to_string()))?;
    Ok(ToolOutput {
        content: vec![ContentBlock::text(summary)],
        details: None,
        is_error: false,
        closing: None,
    })
}
