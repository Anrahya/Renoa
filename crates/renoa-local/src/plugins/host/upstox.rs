//! `renoa.upstox`: read-only Indian market intelligence backed by the Upstox
//! REST API v2/v3 and daily BOD instrument masters.
//!
//! Only `GET` requests are implemented. Order placement, modification, and
//! cancellation are structurally absent, and the dedicated
//! `renoa.upstox.analytics` credential is a Host-managed Upstox read-only
//! Analytics Token stored in the Host secret store (never in SQLite, tool
//! arguments, logs, or chat).

use std::{path::PathBuf, sync::Arc};

use renoa_agent_loop::AgentToolBinding;
use renoa_kernel::{CommandId, EffectRecovery, SessionId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{mcp::McpAuthorizationResolver, plugins::PluginError};

pub(crate) mod client;
pub(crate) mod instruments;
mod option_chain;
mod specs;
pub(crate) mod stream;
mod tools;

#[cfg(test)]
mod tests;

pub(crate) const PLUGIN_ID: &str = "renoa.upstox";
pub(crate) const DISPLAY_NAME: &str = "Upstox Market";
/// Dedicated Host-owned credential slot for the Upstox read-only Analytics
/// Token. Fixed to the `renoa.upstox` namespace so callers cannot direct
/// unrelated Host secrets to Upstox.
pub(crate) const CREDENTIAL_ID: &str = "renoa.upstox.analytics";
pub(crate) const DESCRIPTION: &str = "Read-only live Indian stock, ETF, index, IPO, news, option chain, historical/intraday candle, and real-time rolling WebSocket micro-candle tape (`upstox_tape`) intelligence via Upstox APIs. Run plugin_manage configure_plugin with plugin_id `renoa.upstox` and settings {} for initial Analytics Token setup, or {\"replace_token\": true} to securely rotate an expired/rejected token.";

pub(crate) const SEARCH_INSTRUMENTS: &str = "upstox_search_instruments";
pub(crate) const QUOTES: &str = "upstox_quotes";
pub(crate) const CANDLES: &str = "upstox_candles";
pub(crate) const IPOS: &str = "upstox_ipos";
pub(crate) const NEWS: &str = "upstox_news";
pub(crate) const OPTION_CHAIN: &str = "upstox_option_chain";
pub(crate) const MARKET_STATUS: &str = "upstox_market_status";
pub(crate) const TAPE: &str = "upstox_tape";

pub(crate) const API_ORIGIN: &str = "https://api.upstox.com";
pub(crate) const ASSETS_ORIGIN: &str = "https://assets.upstox.com";

/// Per-agent configuration payload accepted by `renoa.upstox`.
///
/// An empty object `{}` ensures the dedicated [`CREDENTIAL_ID`] Analytics Token
/// is set up; `{"replace_token": true}` opens a secure rotation flow to replace
/// an expired or rejected token without discarding the current token until the
/// replacement is stored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpstoxSettings {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) replace_token: bool,
}

impl UpstoxSettings {
    pub(crate) fn validate(value: Value) -> Result<Self, PluginError> {
        if !value.is_object() {
            return Err(PluginError::Invalid(
                "renoa.upstox settings must be an object".to_owned(),
            ));
        }
        serde_json::from_value(value).map_err(|error| {
            PluginError::Invalid(format!("renoa.upstox settings are invalid: {error}"))
        })
    }
}

/// Host handles one turn needs to execute `renoa.upstox` tools.
#[derive(Clone)]
pub(crate) struct UpstoxTurn {
    pub(crate) cache_directory: PathBuf,
    pub(crate) session: SessionId,
    pub(crate) command: Option<CommandId>,
    pub(crate) authorizations: McpAuthorizationResolver,
    pub(crate) stream: Arc<stream::UpstoxStreamHub>,
    pub(crate) api_origin: String,
    pub(crate) assets_origin: String,
}

impl UpstoxTurn {
    pub(crate) fn production(
        data_directory: &std::path::Path,
        session: SessionId,
        command: Option<CommandId>,
        authorizations: McpAuthorizationResolver,
        stream: Arc<stream::UpstoxStreamHub>,
    ) -> Self {
        Self {
            cache_directory: data_directory.join("upstox-cache"),
            session,
            command,
            authorizations,
            stream,
            api_origin: API_ORIGIN.to_owned(),
            assets_origin: ASSETS_ORIGIN.to_owned(),
        }
    }
}

pub(crate) fn bindings(turn: UpstoxTurn) -> Vec<AgentToolBinding> {
    let context = Arc::new(tools::UpstoxContext::new(turn));
    tools::Operation::ALL
        .into_iter()
        .map(|operation| {
            let tool = tools::UpstoxTool::new(Arc::clone(&context), operation);
            AgentToolBinding::new(
                "renoa-upstox-v1",
                Arc::new(tool),
                EffectRecovery::NeverReplay,
            )
        })
        .collect()
}
