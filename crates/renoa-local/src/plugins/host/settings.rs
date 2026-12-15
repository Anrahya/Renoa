//! Per-agent settings of compiled Host plugins.
//!
//! The plugin validates its settings before anything is stored. A change
//! applies to messages admitted after it: each message freezes the context it
//! was admitted with, so settings stay outside the runtime digest.

use std::path::Path;

use renoa_kernel::AgentId;
use rusqlite::{OptionalExtension as _, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    HostPluginId, owner::heartbeat::OwnerSettings, time::TimeSettings, upstox::UpstoxSettings,
};
use crate::{host::catalog, plugins::PluginError};

/// The table, whose `CHECK` accepts every [`HostPluginId`]: [`validate`]
/// decides which take settings.
pub(crate) fn settings_table() -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS host_agent_plugin_settings (
        agent_id TEXT NOT NULL REFERENCES host_agents(agent_id),
        plugin_id TEXT NOT NULL CHECK(plugin_id IN ({})),
        settings_json TEXT NOT NULL
            CHECK(json_valid(settings_json) AND json_type(settings_json) = 'object'),
        PRIMARY KEY(agent_id, plugin_id)
    ) STRICT;",
        super::state::every_plugin()
    )
}

/// One agent's stored settings for one compiled plugin; `{}` is the defaults.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostPluginSettings {
    pub plugin_id: String,
    pub settings: Value,
}

/// The settings a plugin accepts, in their stored form.
fn validate(plugin: HostPluginId, settings: Value) -> Result<Value, PluginError> {
    match plugin {
        HostPluginId::Time => Ok(serde_json::to_value(TimeSettings::validate(settings)?)?),
        HostPluginId::Owner => Ok(serde_json::to_value(OwnerSettings::validate(settings)?)?),
        HostPluginId::Upstox => Ok(serde_json::to_value(UpstoxSettings::validate(settings)?)?),
        HostPluginId::Agents
        | HostPluginId::Automations
        | HostPluginId::Documents
        | HostPluginId::Skills
        | HostPluginId::Git
        | HostPluginId::Memory => Err(PluginError::Invalid(format!(
            "{} has no settings",
            plugin.id()
        ))),
    }
}

/// Persistent settings stored for `plugin` after validating a `configure`
/// request. Ephemeral action flags (such as `renoa.upstox`'s `replace_token`)
/// stay in the operation receipt for replay/conflict checks without remaining
/// stuck in persistent settings.
fn stored_settings(plugin: HostPluginId, validated: Value) -> Value {
    match plugin {
        HostPluginId::Upstox => Value::Object(serde_json::Map::new()),
        HostPluginId::Time
        | HostPluginId::Owner
        | HostPluginId::Agents
        | HostPluginId::Automations
        | HostPluginId::Documents
        | HostPluginId::Skills
        | HostPluginId::Git
        | HostPluginId::Memory => validated,
    }
}

/// Whether a plugin takes settings. Derived from [`validate`], its one owner.
pub(crate) fn configurable(plugin: HostPluginId) -> bool {
    validate(plugin, Value::Object(serde_json::Map::new())).is_ok()
}

pub(crate) fn read_in(
    db: &rusqlite::Connection,
    agent: AgentId,
    plugin: HostPluginId,
) -> Result<Value, PluginError> {
    let stored: Option<String> = db
        .query_row(
            "SELECT settings_json FROM host_agent_plugin_settings WHERE agent_id=?1 AND plugin_id=?2",
            params![agent.to_string(), plugin.id()],
            |row| row.get(0),
        )
        .optional()?;
    stored.map_or_else(
        || Ok(Value::Object(serde_json::Map::new())),
        |json| Ok(serde_json::from_str(&json)?),
    )
}

pub(crate) fn read(
    path: &Path,
    agent: AgentId,
    plugin: HostPluginId,
) -> Result<Value, PluginError> {
    read_in(&catalog::open_verified(path)?, agent, plugin)
}

/// Updates `renoa.owner`'s `heartbeat_hours` once per `operation`, keying the
/// idempotency receipt on `hours` alone while preserving any stored
/// `idle_check_minutes` inside the same transaction.
pub(crate) fn update_heartbeat_hours(
    path: &Path,
    agent: AgentId,
    hours: u8,
    operation: &str,
) -> Result<u8, PluginError> {
    // Validate `hours` up front before opening a write transaction.
    let _ = super::owner::heartbeat::OwnerSettings::with_heartbeat_preserving(
        Value::Object(serde_json::Map::new()),
        hours,
    )?;
    let request = serde_json::to_string(&("set_heartbeat_hours", HostPluginId::Owner.id(), hours))?;
    let mut db = catalog::open_verified(path)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let receipt: Option<(String, String)> = tx
        .query_row(
            "SELECT request_json, result_json FROM host_builtin_plugin_operations
             WHERE agent_id=?1 AND operation_id=?2",
            params![agent.to_string(), operation],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((previous, stored)) = receipt {
        if previous != request {
            return Err(PluginError::Conflict(
                "plugin operation identity was reused with different fields".to_owned(),
            ));
        }
        let stored: u8 = serde_json::from_str(&stored)?;
        if stored != hours {
            return Err(PluginError::Invalid("invalid plugin receipt".to_owned()));
        }
        return Ok(stored);
    }
    let existing = read_in(&tx, agent, HostPluginId::Owner)?;
    let merged =
        super::owner::heartbeat::OwnerSettings::with_heartbeat_preserving(existing, hours)?;
    tx.execute(
        "INSERT INTO host_agent_plugin_settings(agent_id, plugin_id, settings_json)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(agent_id, plugin_id) DO UPDATE SET settings_json = excluded.settings_json",
        params![
            agent.to_string(),
            HostPluginId::Owner.id(),
            serde_json::to_string(&merged)?
        ],
    )?;
    tx.execute(
        "INSERT INTO host_builtin_plugin_operations(agent_id, operation_id, request_json, result_json)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            agent.to_string(),
            operation,
            request,
            serde_json::to_string(&hours)?
        ],
    )?;
    tx.commit()?;
    Ok(hours)
}

/// Read-only preflight before running any external credential setup for
/// `configure`: validates `settings`, checks whether `operation` already has a
/// replay/conflict receipt, and verifies `agent` exists in `host_agents`.
///
/// Returns `Ok(Some(receipt))` when `operation` is an exact replay, `Ok(None)`
/// when the caller may proceed with credential setup and [`configure`], or an
/// error without leaving any residue.
pub(crate) fn preflight_configure(
    path: &Path,
    agent: AgentId,
    plugin: HostPluginId,
    settings: Value,
    operation: &str,
) -> Result<Option<HostPluginSettings>, PluginError> {
    let validated = validate(plugin, settings)?;
    let request = serde_json::to_string(&("configure", plugin.id(), &validated))?;
    let expected = HostPluginSettings {
        plugin_id: plugin.id().to_owned(),
        settings: stored_settings(plugin, validated),
    };
    let db = catalog::open_verified(path)?;
    let receipt: Option<(String, String)> = db
        .query_row(
            "SELECT request_json, result_json FROM host_builtin_plugin_operations
             WHERE agent_id=?1 AND operation_id=?2",
            params![agent.to_string(), operation],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((previous, stored)) = receipt {
        if previous != request {
            return Err(PluginError::Conflict(
                "plugin operation identity was reused with different fields".to_owned(),
            ));
        }
        let stored: HostPluginSettings = serde_json::from_str(&stored)?;
        if stored != expected {
            return Err(PluginError::Invalid("invalid plugin receipt".to_owned()));
        }
        return Ok(Some(stored));
    }
    let agent_exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_agents WHERE agent_id=?1)",
        params![agent.to_string()],
        |row| row.get(0),
    )?;
    if !agent_exists {
        return Err(PluginError::NotFound(format!("agent `{agent}` not found")));
    }
    Ok(None)
}

/// Replaces one agent's settings for `plugin`, once per operation identity.
pub(crate) fn configure(
    path: &Path,
    agent: AgentId,
    plugin: HostPluginId,
    settings: Value,
    operation: &str,
) -> Result<HostPluginSettings, PluginError> {
    let validated = validate(plugin, settings)?;
    let request = serde_json::to_string(&("configure", plugin.id(), &validated))?;
    let result = HostPluginSettings {
        plugin_id: plugin.id().to_owned(),
        settings: stored_settings(plugin, validated),
    };
    let mut db = catalog::open_verified(path)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let receipt: Option<(String, String)> = tx
        .query_row(
            "SELECT request_json, result_json FROM host_builtin_plugin_operations
             WHERE agent_id=?1 AND operation_id=?2",
            params![agent.to_string(), operation],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((previous, stored)) = receipt {
        if previous != request {
            return Err(PluginError::Conflict(
                "plugin operation identity was reused with different fields".to_owned(),
            ));
        }
        let stored: HostPluginSettings = serde_json::from_str(&stored)?;
        if stored != result {
            return Err(PluginError::Invalid("invalid plugin receipt".to_owned()));
        }
        return Ok(stored);
    }
    if result
        .settings
        .as_object()
        .is_some_and(serde_json::Map::is_empty)
    {
        tx.execute(
            "DELETE FROM host_agent_plugin_settings WHERE agent_id=?1 AND plugin_id=?2",
            params![agent.to_string(), plugin.id()],
        )?;
    } else {
        tx.execute(
            "INSERT INTO host_agent_plugin_settings(agent_id, plugin_id, settings_json)
             VALUES(?1, ?2, ?3)
             ON CONFLICT(agent_id, plugin_id) DO UPDATE SET settings_json=excluded.settings_json",
            params![
                agent.to_string(),
                plugin.id(),
                serde_json::to_string(&result.settings)?
            ],
        )?;
    }
    tx.execute(
        "INSERT INTO host_builtin_plugin_operations(agent_id, operation_id, request_json, result_json)
         VALUES(?1, ?2, ?3, ?4)",
        params![agent.to_string(), operation, request, serde_json::to_string(&result)?],
    )?;
    tx.commit()?;
    Ok(result)
}
