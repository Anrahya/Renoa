//! Schema 59 adds `mcp_tools.read_only` (from MCP `annotations.readOnlyHint`)
//! and `host_automation_checks` for Host-evaluated Code Mode automation gates.

use rusqlite::{Connection, Transaction};

use super::HostCatalogError;

pub(crate) const CHECKS_TABLE: &str = "CREATE TABLE IF NOT EXISTS host_automation_checks (
    automation_id TEXT PRIMARY KEY REFERENCES host_automations(id),
    script TEXT NOT NULL CHECK (length(script) > 0),
    disarm_on_trigger INTEGER NOT NULL CHECK (disarm_on_trigger IN (0, 1)),
    cooldown_seconds INTEGER NOT NULL DEFAULT 0 CHECK (cooldown_seconds >= 0),
    state_json TEXT NOT NULL DEFAULT '{}' CHECK (
        json_valid(state_json) AND json_type(state_json) = 'object'
    ),
    last_checked_ms INTEGER,
    last_triggered_ms INTEGER,
    consecutive_failures INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0),
    last_error TEXT
) STRICT;";

pub(super) fn upgrade(transaction: &Transaction<'_>) -> Result<(), HostCatalogError> {
    if !has_column(transaction, "mcp_tools", "read_only")? {
        transaction.execute_batch(
            "ALTER TABLE mcp_tools
                ADD COLUMN read_only INTEGER NOT NULL DEFAULT 0 CHECK (read_only IN (0, 1));",
        )?;
    }
    transaction.execute_batch(CHECKS_TABLE)?;
    Ok(())
}

/// Schema 61 adds `host_automation_checks.cooldown_seconds` so fast interval
/// and cron watches can suppress duplicate LLM wakes while keeping state fresh.
pub(super) fn add_cooldown(transaction: &Transaction<'_>) -> Result<(), HostCatalogError> {
    if !has_column(transaction, "host_automation_checks", "cooldown_seconds")? {
        transaction.execute_batch(
            "ALTER TABLE host_automation_checks
                ADD COLUMN cooldown_seconds INTEGER NOT NULL DEFAULT 0 CHECK (cooldown_seconds >= 0);",
        )?;
    }
    Ok(())
}

fn has_column(connection: &Connection, table: &str, column: &str) -> Result<bool, rusqlite::Error> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        if row.get::<_, String>(1)? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
pub(crate) fn restore_schema_60(connection: &Connection) {
    connection
        .execute_batch("ALTER TABLE host_automation_checks DROP COLUMN cooldown_seconds;")
        .expect("restore schema 60");
}

#[cfg(test)]
pub(crate) fn restore_schema_58(connection: &Connection) {
    super::restore_schema_59(connection);
    connection
        .execute_batch(
            "DROP TABLE IF EXISTS host_automation_checks;
             ALTER TABLE mcp_tools DROP COLUMN read_only;",
        )
        .expect("restore schema 58");
}
