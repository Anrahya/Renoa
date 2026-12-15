//! The `message_context` point: the entries a newly admitted prompt carries.
//!
//! The receiving surface's own entry comes first, then one per enabled
//! plugin. They are computed once, before admission, and frozen into the
//! command, so a retry or recovery reuses them and enabling, disabling, or
//! reconfiguring a plugin later cannot change them. An entry that fails is
//! skipped and reported; it never blocks the message.

use std::path::Path;

use renoa_agent_loop::{ContextContribution, TurnContext};
use renoa_kernel::{AgentId, CommandId};

use super::{HostPluginId, Skipped, memory, settings, state, time::TimeSettings};
use crate::{Speaker, host::catalog, plugins::PluginError, session::LocalSession};

/// Per-turn identity passed when a new turn may surface `next_session` nudges;
/// omitted for mid-turn steers.
#[derive(Clone, Copy)]
pub(crate) struct TurnNudgeScope<'a> {
    pub(crate) data_directory: &'a Path,
    pub(crate) kernel: &'a LocalSession,
    pub(crate) command: CommandId,
}

/// The context for a prompt from `speaker` admitted at `observed_at_ms`, after
/// a previous prompt admitted at `previous_ms`, whose surface described where
/// it was written as `surface`. Plugins contribute only when the speaker
/// admits plugin context. `nudge_scope` is `Some` for a new turn and `None`
/// for a mid-turn steer.
pub(crate) fn admit(
    database: &Path,
    nudge_scope: Option<TurnNudgeScope<'_>>,
    agent: AgentId,
    speaker: Speaker,
    surface: Option<&str>,
    observed_at_ms: i64,
    previous_ms: Option<i64>,
) -> (TurnContext, Vec<Skipped>) {
    let mut context = TurnContext::default();
    let mut skipped = Vec::new();
    if let Some(text) = surface {
        let added = ContextContribution::surface(text)
            .map_err(|error| PluginError::Invalid(error.to_string()))
            .map(Some);
        add(&mut context, &mut skipped, "surface", added);
    }
    if !speaker.admits_plugin_context() {
        return (context, skipped);
    }
    let db = match catalog::open_verified(database) {
        Ok(db) => db,
        Err(error) => {
            skipped.push(Skipped {
                source: "*",
                reason: error.to_string(),
            });
            return (context, skipped);
        }
    };
    for plugin in HostPluginId::ALL {
        let added = contribution(&db, agent, speaker, plugin, observed_at_ms, previous_ms);
        add(&mut context, &mut skipped, plugin.id(), added);
        if plugin == HostPluginId::Memory
            && let (Some(scope), Some(principal)) =
                (nudge_scope.as_ref(), speaker.direct_principal())
        {
            let nudges = memory::next_session_entry(
                &db,
                scope.data_directory,
                agent,
                scope.kernel,
                scope.command,
                principal,
                observed_at_ms,
                previous_ms,
            );
            add(&mut context, &mut skipped, plugin.id(), nudges);
        }
    }
    (context, skipped)
}

/// Appends one contributor's entry, or records why it is left out. Only that
/// contributor is left out; the entries before it stay.
fn add(
    context: &mut TurnContext,
    skipped: &mut Vec<Skipped>,
    source: &'static str,
    entry: Result<Option<ContextContribution>, PluginError>,
) {
    let grown = entry.and_then(|entry| {
        entry.map_or(Ok(None), |entry| {
            let mut entries = context.entries().to_vec();
            entries.push(entry);
            TurnContext::new(entries)
                .map(Some)
                .map_err(|error| PluginError::Invalid(error.to_string()))
        })
    });
    match grown {
        Ok(Some(grown)) => *context = grown,
        Ok(None) => {}
        Err(error) => skipped.push(Skipped {
            source,
            reason: error.to_string(),
        }),
    }
}

/// One plugin's entry, or none when it contributes nothing to this message.
fn contribution(
    db: &rusqlite::Connection,
    agent: AgentId,
    speaker: Speaker,
    plugin: HostPluginId,
    observed_at_ms: i64,
    previous_ms: Option<i64>,
) -> Result<Option<ContextContribution>, PluginError> {
    match plugin {
        HostPluginId::Time => {
            if !state::enabled_in(db, agent, plugin)? {
                return Ok(None);
            }
            TimeSettings::validate(settings::read_in(db, agent, plugin)?)?
                .contribution(observed_at_ms, previous_ms)
                .map(Some)
        }
        // The notebook is a person's; a turn without one has no notebook time.
        HostPluginId::Memory => match speaker.principal() {
            Some(_) => memory::message_entry(db, agent, observed_at_ms),
            None => Ok(None),
        },
        HostPluginId::Agents
        | HostPluginId::Automations
        | HostPluginId::Documents
        | HostPluginId::Skills
        | HostPluginId::Git
        | HostPluginId::Owner
        | HostPluginId::Upstox => Ok(None),
    }
}
