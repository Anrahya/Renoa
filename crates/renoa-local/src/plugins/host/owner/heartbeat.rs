//! `renoa.owner`'s heartbeat: a quiet background check-in inside the agent's
//! latest owner conversation (receipted, invisible in chat UI), running on a
//! waking-hours cadence plus an optional one-shot idle check after the owner
//! goes quiet.
//!
//! For the Host's main agent, heartbeat defaults to every 3 hours during
//! waking hours (learned from owner activity, falling back to 08:00-22:00)
//! plus a 30-minute idle check; for other agents it stays off until explicitly
//! configured. Setting `heartbeat_hours` to 0 turns both off. `set_today` works
//! on direct turns of the single known owner on the Host's main agent or inside
//! an agent's heartbeat run ([`is_run`]).
//!
//! This is not the scheduler's liveness heartbeat (`host_automation_scheduler`).

use jiff::Timestamp;
use renoa_kernel::{AgentId, CommandId};
use rusqlite::{Connection, OptionalExtension as _};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    AutomationSchedule, AutomationSpec,
    host::{definition::main_agent, owner_rhythm},
    plugins::{
        PluginError,
        host::{HostPluginId, settings, state, time::TimeSettings, triggers},
    },
};

mod pin;
mod prompt;
pub(crate) mod receipt;
mod runner;

pub(crate) use pin::remove as remove_pin;
#[cfg(test)]
pub(crate) use prompt::{prompt_for_test, surfaced_from_turn as surfaced_from_turn_for_test};
pub(crate) use runner::{close_stale, run};

const NAME: &str = "Heartbeat";
const IDLE_NAME: &str = "Heartbeat (idle check)";
const TASK: &str =
    "Run the owner heartbeat check-in quietly in the agent's latest owner conversation.";
const IDLE_TASK: &str = "Run the one-shot quiet idle check-in after owner inactivity.";

/// Default steady cadence for the Host's main agent when unset.
pub(crate) const DEFAULT_MAIN_HOURS: u8 = 3;
/// Default one-shot idle check delay for the Host's main agent when unset.
pub(crate) const DEFAULT_IDLE_MINUTES: u16 = 30;
/// Maximum allowed hours between steady heartbeats.
const MOST_HOURS: u8 = 24;
/// Maximum allowed minutes for the one-shot idle check.
const MOST_IDLE_MINUTES: u16 = 240;
/// Do not arm an idle check that would already be older than this (e.g. after
/// extended offline downtime).
const IDLE_STALE_MS: i64 = 2 * 3_600_000;

/// The settings `renoa.owner` accepts. Absent fields use the defaults for the
/// Host's main agent (3h steady, 30m idle check, `quiet_hours: "auto"`) and
/// stay off for other agents.
#[derive(Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct OwnerSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    heartbeat_hours: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    idle_check_minutes: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quiet_hours: Option<owner_rhythm::QuietPolicy>,
}

impl OwnerSettings {
    /// Validates settings from a caller, before anything is stored.
    pub(crate) fn validate(value: Value) -> Result<Self, PluginError> {
        let invalid = || {
            PluginError::Invalid(format!(
                "renoa.owner takes {{\"heartbeat_hours\": n, \"idle_check_minutes\": m, \"quiet_hours\": \"auto\" | \"off\" | {{\"start_hour\": h1, \"end_hour\": h2}}}}: heartbeat_hours is 1 to {MOST_HOURS} (0 turns heartbeat off); idle_check_minutes is 1 to {MOST_IDLE_MINUTES} minutes after inactivity (0 turns idle check off); quiet_hours start_hour and end_hour are distinct integers from 0 to 23."
            ))
        };
        let settings: Self = serde_json::from_value(value).map_err(|_| invalid())?;
        if settings
            .heartbeat_hours
            .is_some_and(|hours| hours > MOST_HOURS)
            || settings
                .idle_check_minutes
                .is_some_and(|minutes| minutes > MOST_IDLE_MINUTES)
        {
            return Err(invalid());
        }
        Ok(settings)
    }

    pub(crate) const fn quiet_hours(&self) -> owner_rhythm::QuietPolicy {
        match self.quiet_hours {
            Some(policy) => policy,
            None => owner_rhythm::QuietPolicy::Auto,
        }
    }

    /// These settings with the heartbeat `hours` apart; 0 is off. Preserves
    /// any stored `idle_check_minutes` and `quiet_hours` from `existing`.
    pub(crate) fn with_heartbeat_preserving(
        existing: Value,
        hours: u8,
    ) -> Result<Value, PluginError> {
        let mut settings = Self::validate(existing)?;
        settings.heartbeat_hours = Some(hours);
        let value = serde_json::to_value(settings)?;
        Ok(serde_json::to_value(Self::validate(value)?)?)
    }
}

/// The steady heartbeat trigger id for `agent`.
pub(crate) fn steady_id(agent: AgentId) -> Uuid {
    triggers::automation_id(HostPluginId::Owner, agent)
}

/// The one-shot idle check trigger id for `agent`.
pub(crate) fn idle_id(agent: AgentId) -> Uuid {
    triggers::automation_id_named(HostPluginId::Owner, agent, "idle")
}

/// How many hours apart `agent`'s heartbeat runs, from its stored settings
/// (defaulting to [`DEFAULT_MAIN_HOURS`] for the Host's main agent, `0` for
/// other agents); `0` is off.
pub(crate) fn hours(db: &Connection, agent: AgentId) -> Result<u8, PluginError> {
    let stored = OwnerSettings::validate(settings::read_in(db, agent, HostPluginId::Owner)?)?;
    if let Some(hours) = stored.heartbeat_hours {
        return Ok(hours);
    }
    Ok(if main_agent(db)? == Some(agent) {
        DEFAULT_MAIN_HOURS
    } else {
        0
    })
}

/// How many minutes of owner silence trigger the one-shot idle heartbeat for
/// `agent`; `0` is off (and always `0` when steady heartbeat is off).
pub(crate) fn idle_minutes(db: &Connection, agent: AgentId) -> Result<u16, PluginError> {
    if hours(db, agent)? == 0 {
        return Ok(0);
    }
    let stored = OwnerSettings::validate(settings::read_in(db, agent, HostPluginId::Owner)?)?;
    if let Some(minutes) = stored.idle_check_minutes {
        return Ok(minutes);
    }
    Ok(if main_agent(db)? == Some(agent) {
        DEFAULT_IDLE_MINUTES
    } else {
        0
    })
}

/// The heartbeats wanted as of `now_ms`: steady waking-hours triggers plus any
/// pending one-shot idle checks.
pub(crate) fn wanted(
    db: &Connection,
    now_ms: i64,
    emit_warnings: bool,
) -> Result<Vec<(Uuid, AutomationSpec)>, PluginError> {
    let agents = db
        .prepare("SELECT agent_id FROM host_agents ORDER BY agent_id")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut wanted = Vec::new();
    for agent in agents {
        let agent = AgentId::from_uuid(Uuid::parse_str(&agent).map_err(|error| {
            PluginError::Invalid(format!("stored agent id `{agent}`: {error}"))
        })?);
        if !state::enabled_in(db, agent, HostPluginId::Owner)? {
            continue;
        }
        match steady_spec(db, agent, now_ms) {
            Ok(Some(spec)) => wanted.push((steady_id(agent), spec)),
            Ok(None) => continue,
            Err(PluginError::Invalid(error)) => {
                if emit_warnings {
                    renoa_telemetry::event(
                        "renoa.host",
                        "warn",
                        "heartbeat_unschedulable",
                        &serde_json::json!({ "agent_id": agent, "error": error }),
                    );
                }
                continue;
            }
            Err(error) => return Err(error),
        }
        if let Some(spec) = idle_spec(db, agent, now_ms)? {
            wanted.push((idle_id(agent), spec));
        }
    }
    Ok(wanted)
}

/// `agent`'s steady heartbeat, or `None` while it is off.
fn steady_spec(
    db: &Connection,
    agent: AgentId,
    now_ms: i64,
) -> Result<Option<AutomationSpec>, PluginError> {
    let hours = hours(db, agent)?;
    if hours == 0 {
        return Ok(None);
    }
    let zone = TimeSettings::zone_of(db, Some(agent))?;
    let cron_hours: Vec<u8> = match owner_rhythm::resolve_heartbeat_window(db, agent, now_ms)? {
        Some((window, _)) => window.waking_hours_with_step(hours),
        None => (0_u8..24).step_by(usize::from(hours)).collect(),
    };
    let hour_list = cron_hours
        .into_iter()
        .map(|h| h.to_string())
        .collect::<Vec<_>>()
        .join(",");
    Ok(Some(AutomationSpec {
        agent_id: agent,
        name: NAME.to_owned(),
        prompt: TASK.to_owned(),
        schedule: AutomationSchedule::Cron {
            expression: format!("0 {hour_list} * * *"),
            timezone: zone.iana_name().unwrap_or("UTC").to_owned(),
        },
        enabled: true,
        check: None,
    }))
}

/// `agent`'s one-shot idle check trigger if the owner was recently active and
/// no heartbeat run has fired since that activity.
fn idle_spec(
    db: &Connection,
    agent: AgentId,
    now_ms: i64,
) -> Result<Option<AutomationSpec>, PluginError> {
    let minutes = idle_minutes(db, agent)?;
    if minutes == 0 || crate::plugins::host::memory::nightly::driver(db)? != Some(agent) {
        return Ok(None);
    }
    // Only target `host_memory_conversations` when there is a single principal
    // (the Host owner) so another contact's chat never triggers the owner's
    // idle heartbeat or sees the owner's feed.
    let single_principal: bool = db.query_row(
        "SELECT count(DISTINCT principal_id) = 1 FROM host_memory_conversations WHERE agent_id = ?1",
        [agent.to_string()],
        |row| row.get(0),
    )?;
    if !single_principal {
        return Ok(None);
    }
    let Some(last_activity_ms) = db.query_row(
        "SELECT max(last_activity_ms) FROM host_memory_conversations WHERE agent_id = ?1",
        [agent.to_string()],
        |row| row.get::<_, Option<i64>>(0),
    )?
    else {
        return Ok(None);
    };
    let due_ms = last_activity_ms.saturating_add(i64::from(minutes) * 60_000);
    if now_ms.saturating_sub(due_ms) > IDLE_STALE_MS {
        return Ok(None);
    }
    // A skipped steady heartbeat (e.g. skipped by the active-chat guard or
    // lateness) must not suppress the idle check.
    let already_checked: bool = db.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM host_automation_runs
             WHERE due_ms >= ?3
               AND (
                   automation_id = ?2
                   OR (automation_id = ?1 AND (status IS NULL OR status != 'skipped'))
               )
         )",
        rusqlite::params![
            steady_id(agent).to_string(),
            idle_id(agent).to_string(),
            last_activity_ms
        ],
        |row| row.get(0),
    )?;
    if already_checked {
        return Ok(None);
    }
    let at = Timestamp::from_millisecond(due_ms)
        .map_err(|error| PluginError::Invalid(format!("idle heartbeat time: {error}")))?;
    Ok(Some(AutomationSpec {
        agent_id: agent,
        name: IDLE_NAME.to_owned(),
        prompt: IDLE_TASK.to_owned(),
        schedule: AutomationSchedule::Once { at: at.to_string() },
        enabled: true,
        check: None,
    }))
}

/// Whether `command` is an in-flight run of `agent`'s heartbeat (steady or
/// idle check): a run's command has the run's id, and the trigger ids are
/// derived from the agent's.
pub(crate) fn is_run(
    db: &Connection,
    agent: AgentId,
    command: CommandId,
) -> rusqlite::Result<bool> {
    Ok(db
        .query_row(
            "SELECT 1 FROM host_automation_runs
             WHERE id = ?1 AND automation_id IN (?2, ?3) AND output IS NULL",
            [
                command.to_string(),
                steady_id(agent).to_string(),
                idle_id(agent).to_string(),
            ],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}
