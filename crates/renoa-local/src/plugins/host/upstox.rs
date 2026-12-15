//! `renoa.upstox`: read-only Indian market intelligence backed by the Upstox
//! REST API v2/v3 and daily BOD instrument masters.
//!
//! Only `GET` requests are implemented. Order placement, modification, and
//! cancellation are structurally absent, and the default `upstox.analytics`
//! credential is a Host-managed Upstox read-only Analytics Token stored in the
//! Host secret store (never in SQLite, tool arguments, logs, or chat).

use std::{path::PathBuf, sync::Arc};

use renoa_agent_loop::AgentToolBinding;
use renoa_kernel::{AgentId, CommandId, EffectRecovery, SessionId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{HostPluginId, settings};
use crate::{
    host::catalog,
    mcp::{McpAuthorizationResolver, validate_identity},
    plugins::PluginError,
};

pub(crate) mod client;
pub(crate) mod instruments;
mod specs;
mod tools;

#[cfg(test)]
mod tests;

pub(crate) const PLUGIN_ID: &str = "renoa.upstox";
pub(crate) const DISPLAY_NAME: &str = "Upstox Market";
pub(crate) const DEFAULT_CREDENTIAL_ID: &str = "upstox.analytics";
pub(crate) const DESCRIPTION: &str = "Read-only live Indian stock, ETF, index, IPO, news, option chain, and historical/intraday candle market intelligence via Upstox REST APIs. Configure or trigger secure Analytics Token setup with plugin_manage configure_plugin settings {\"credential_id\": \"upstox.analytics\"} (or {} for default).";

pub(crate) const SEARCH_INSTRUMENTS: &str = "upstox_search_instruments";
pub(crate) const QUOTES: &str = "upstox_quotes";
pub(crate) const CANDLES: &str = "upstox_candles";
pub(crate) const IPOS: &str = "upstox_ipos";
pub(crate) const NEWS: &str = "upstox_news";
pub(crate) const OPTION_CHAIN: &str = "upstox_option_chain";
pub(crate) const MARKET_STATUS: &str = "upstox_market_status";

pub(crate) const API_ORIGIN: &str = "https://api.upstox.com";
pub(crate) const ASSETS_ORIGIN: &str = "https://assets.upstox.com";

/// Per-agent settings accepted by `renoa.upstox`.
///
/// An empty object `{}` uses [`DEFAULT_CREDENTIAL_ID`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpstoxSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) credential_id: Option<String>,
}

impl UpstoxSettings {
    pub(crate) fn validate(value: Value) -> Result<Self, PluginError> {
        if !value.is_object() {
            return Err(PluginError::Invalid(
                "renoa.upstox settings must be an object".to_owned(),
            ));
        }
        let parsed: Self = serde_json::from_value(value).map_err(|error| {
            PluginError::Invalid(format!("renoa.upstox settings are invalid: {error}"))
        })?;
        if let Some(id) = parsed.credential_id.as_deref() {
            validate_identity("credential_id", id)
                .map_err(|error| PluginError::Invalid(error.to_string()))?;
        }
        Ok(parsed)
    }

    pub(crate) fn effective_credential_id(&self) -> &str {
        self.credential_id
            .as_deref()
            .unwrap_or(DEFAULT_CREDENTIAL_ID)
    }

    pub(crate) fn for_agent(
        database: &std::path::Path,
        agent: AgentId,
    ) -> Result<Self, PluginError> {
        let db = catalog::open_verified(database)?;
        Self::validate(settings::read_in(&db, agent, HostPluginId::Upstox)?)
    }
}

/// Host handles one turn needs to execute `renoa.upstox` tools.
#[derive(Clone)]
pub(crate) struct UpstoxTurn {
    pub(crate) database: PathBuf,
    pub(crate) cache_directory: PathBuf,
    pub(crate) agent: AgentId,
    pub(crate) session: SessionId,
    pub(crate) command: Option<CommandId>,
    pub(crate) authorizations: McpAuthorizationResolver,
    pub(crate) api_origin: String,
    pub(crate) assets_origin: String,
}

impl UpstoxTurn {
    pub(crate) fn production(
        database: PathBuf,
        data_directory: &std::path::Path,
        agent: AgentId,
        session: SessionId,
        command: Option<CommandId>,
        authorizations: McpAuthorizationResolver,
    ) -> Self {
        Self {
            database,
            cache_directory: data_directory.join("upstox-cache"),
            agent,
            session,
            command,
            authorizations,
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
