//! Schema 60 admits the compiled `renoa.upstox` Host plugin across all three
//! compiled-plugin tables (`host_agent_builtin_plugins`,
//! `host_agent_plugin_settings`, and `host_plugin_triggers`).
//!
//! Every stored row is copied unchanged. No activation row is inserted: an
//! agent without one inherits the compiled-plugin default (enabled).

use rusqlite::Transaction;

use super::{HostCatalogError, owner_heartbeat};
use crate::plugins::host::state::admit_every_plugin;

pub(super) fn admit_upstox_plugin(transaction: &Transaction<'_>) -> Result<(), HostCatalogError> {
    admit_every_plugin(transaction)?;
    owner_heartbeat::admit_every_plugin_trigger(transaction)
}

/// Turns a current catalog back into the schema 59 shape: the three compiled-
/// plugin tables accept only the pre-`renoa.upstox` plugin set.
#[cfg(test)]
pub(crate) fn restore_schema_59(connection: &rusqlite::Connection) {
    super::restore_schema_60(connection);
    connection
        .execute_batch(
            "PRAGMA foreign_keys = OFF;
             PRAGMA legacy_alter_table = ON;
             DELETE FROM host_agent_builtin_plugins WHERE plugin_id = 'renoa.upstox';
             ALTER TABLE host_agent_builtin_plugins RENAME TO host_agent_builtin_plugins_v60;
             CREATE TABLE host_agent_builtin_plugins (
                agent_id TEXT NOT NULL REFERENCES host_agents(agent_id),
                plugin_id TEXT NOT NULL CHECK(plugin_id IN ('renoa.agents','renoa.automations','renoa.documents','renoa.skills','renoa.git','renoa.time','renoa.memory','renoa.owner')),
                enabled INTEGER NOT NULL CHECK(enabled IN (0,1)), PRIMARY KEY(agent_id,plugin_id)
             ) STRICT;
             INSERT INTO host_agent_builtin_plugins SELECT * FROM host_agent_builtin_plugins_v60;
             DROP TABLE host_agent_builtin_plugins_v60;
             DELETE FROM host_agent_plugin_settings WHERE plugin_id = 'renoa.upstox';
             ALTER TABLE host_agent_plugin_settings RENAME TO host_agent_plugin_settings_v60;
             CREATE TABLE host_agent_plugin_settings (
                agent_id TEXT NOT NULL REFERENCES host_agents(agent_id),
                plugin_id TEXT NOT NULL CHECK(plugin_id IN ('renoa.agents','renoa.automations','renoa.documents','renoa.skills','renoa.git','renoa.time','renoa.memory','renoa.owner')),
                settings_json TEXT NOT NULL
                    CHECK(json_valid(settings_json) AND json_type(settings_json) = 'object'),
                PRIMARY KEY(agent_id, plugin_id)
             ) STRICT;
             INSERT INTO host_agent_plugin_settings SELECT * FROM host_agent_plugin_settings_v60;
             DROP TABLE host_agent_plugin_settings_v60;
             DELETE FROM host_plugin_triggers WHERE plugin_id = 'renoa.upstox';
             ALTER TABLE host_plugin_triggers RENAME TO host_plugin_triggers_v60;
             CREATE TABLE host_plugin_triggers (
                automation_id TEXT PRIMARY KEY REFERENCES host_automations(id),
                plugin_id TEXT NOT NULL CHECK (plugin_id IN ('renoa.agents','renoa.automations','renoa.documents','renoa.skills','renoa.git','renoa.time','renoa.memory','renoa.owner'))
             ) STRICT;
             INSERT INTO host_plugin_triggers SELECT * FROM host_plugin_triggers_v60;
             DROP TABLE host_plugin_triggers_v60;
             PRAGMA legacy_alter_table = OFF;
             PRAGMA foreign_keys = ON;",
        )
        .expect("restore schema 59 tables");
}
