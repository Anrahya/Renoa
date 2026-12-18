//! The bounded clean-break cutover of one existing Host catalog.
//!
//! The reset owns this step: it runs the earlier migration ladder for the
//! domains the Host still owns, drops every retired agent-owned table, and
//! recreates the canonical tables empty.

use std::{collections::BTreeMap, path::Path};

use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior};

use super::{
    HostCatalogError, SCHEMA_VERSION, agents, enable_wal,
    migrations::{
        MIGRATE_V1_TO_V2, MIGRATE_V2_TO_V3, MIGRATE_V3_TO_V4, MIGRATE_V4_TO_V5, MIGRATE_V5_TO_V6,
        MIGRATE_V6_TO_V7, MIGRATE_V7_TO_V8, MIGRATE_V8_TO_V9, MIGRATE_V9_TO_V10,
        MIGRATE_V10_TO_V11, MIGRATE_V11_TO_V12, MIGRATE_V12_TO_V13,
    },
    open, restrict_database_permissions, verify_full,
};

/// Applies the canonical agent cutover to one existing Host catalog.
///
/// This is the bounded reset's schema step. It runs the earlier migration ladder
/// for the shared domains it still owns, drops every retired agent-owned table,
/// and recreates the canonical tables empty. Applying it to a catalog that is
/// already current only verifies it.
///
/// # Errors
///
/// Returns catalog storage failures or a catalog that cannot reach the current
/// schema.
#[cfg(test)]
pub(crate) fn cutover(path: &Path) -> Result<(), HostCatalogError> {
    let mut connection = open(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    migrate(&mut connection, None)?;
    enable_wal(&connection)?;
    restrict_database_permissions(path)?;
    Ok(())
}

/// Applies the schema cutover and removes every named agent-owned row in the
/// same transaction, so no catalog failure can expose only one half.
pub(crate) fn cutover_and_clear(
    path: &Path,
    agent_owned_tables: &[&str],
) -> Result<BTreeMap<String, u64>, HostCatalogError> {
    let mut connection = open(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let removed = migrate(&mut connection, Some(agent_owned_tables))?.unwrap_or_default();
    enable_wal(&connection)?;
    restrict_database_permissions(path)?;
    Ok(removed)
}

fn migrate(
    connection: &mut Connection,
    clear_tables: Option<&[&str]>,
) -> Result<Option<BTreeMap<String, u64>>, HostCatalogError> {
    connection.pragma_update(None, "foreign_keys", false)?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version =
        transaction.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?;
    match version {
        SCHEMA_VERSION => {}
        57 => {
            crate::library::initialize(&transaction)?;
            super::automation_checks::upgrade(&transaction)?;
            super::upstox_plugin::admit_upstox_plugin(&transaction)?;
            transaction.execute(
                "UPDATE host_metadata SET schema_version=?1 WHERE singleton=1",
                [SCHEMA_VERSION],
            )?;
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        58 => {
            super::automation_checks::upgrade(&transaction)?;
            super::upstox_plugin::admit_upstox_plugin(&transaction)?;
            transaction.execute(
                "UPDATE host_metadata SET schema_version=?1 WHERE singleton=1",
                [SCHEMA_VERSION],
            )?;
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        59 => {
            super::upstox_plugin::admit_upstox_plugin(&transaction)?;
            transaction.execute(
                "UPDATE host_metadata SET schema_version=?1 WHERE singleton=1",
                [SCHEMA_VERSION],
            )?;
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        version if (1..57).contains(&version) => {
            transaction.execute_batch("DROP VIEW IF EXISTS host_agent_enabled_mcp_connections;")?;
            if version <= 2 {
                require_complete_selected_catalogs(&transaction)?;
            }
            for (source_version, migration) in [
                (1, MIGRATE_V1_TO_V2),
                (2, MIGRATE_V2_TO_V3),
                (3, MIGRATE_V3_TO_V4),
                (4, MIGRATE_V4_TO_V5),
                (5, MIGRATE_V5_TO_V6),
                (6, MIGRATE_V6_TO_V7),
                (7, MIGRATE_V7_TO_V8),
                (8, MIGRATE_V8_TO_V9),
                (9, MIGRATE_V9_TO_V10),
                (10, MIGRATE_V10_TO_V11),
                (11, MIGRATE_V11_TO_V12),
                (12, MIGRATE_V12_TO_V13),
            ] {
                if source_version >= version {
                    transaction.execute_batch(migration)?;
                }
            }
            if version < 14 {
                agents::initialize(&transaction)?;
            }
            retire_agent_owners(&transaction)?;
            crate::host::definition::schema::initialize(&transaction)?;
            crate::host::automations::initialize(&transaction)?;
            super::memory_dream::add_triggers_and_memory_jobs(&transaction)?;
            super::memory_note_pass::add_note_passes(&transaction)?;
            super::feed::add_feed(&transaction)?;
            crate::host::feed::add_urgency(&transaction)?;
            crate::host::feed::add_wakes(&transaction)?;
            super::memory_reminders::add_reminders(&transaction)?;
            crate::skills::SkillStore::initialize_tables(&transaction)?;
            crate::plugins::activation::schema::initialize_lifecycle(&transaction, true)?;
            super::owner_heartbeat::admit_every_plugin_trigger(&transaction)?;
            crate::host::plugin_setups::initialize(&transaction)?;
            crate::shares::initialize(&transaction)?;
            crate::host::appearance::initialize(&transaction)?;
            crate::sites::initialize(&transaction)?;
            crate::apps::initialize(&transaction)?;
            super::mcp_stdio::upgrade(&transaction)?;
            crate::library::initialize(&transaction)?;
            super::automation_checks::upgrade(&transaction)?;
            transaction.execute(
                "UPDATE host_metadata SET schema_version=?1 WHERE singleton=1",
                [SCHEMA_VERSION],
            )?;
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        found => {
            return Err(HostCatalogError::Invalid(format!(
                "schema {found} is unsupported; expected {SCHEMA_VERSION}"
            )));
        }
    }
    let removed = clear_tables
        .map(|tables| clear_agent_rows(&transaction, tables))
        .transpose()?;
    verify_full(&transaction)?;
    #[cfg(test)]
    fail_before_commit_if_armed()?;
    transaction.commit()?;
    Ok(removed)
}

fn clear_agent_rows(
    transaction: &rusqlite::Transaction<'_>,
    tables: &[&str],
) -> Result<BTreeMap<String, u64>, HostCatalogError> {
    let mut removed = BTreeMap::new();
    for table in tables {
        let deleted = transaction.execute(&format!("DELETE FROM {table}"), [])?;
        removed.insert((*table).to_owned(), deleted as u64);
    }
    Ok(removed)
}

#[cfg(test)]
thread_local! {
    static FAIL_BEFORE_COMMIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn fail_next_clear_before_commit() {
    FAIL_BEFORE_COMMIT.set(true);
}

#[cfg(test)]
fn fail_before_commit_if_armed() -> Result<(), HostCatalogError> {
    if FAIL_BEFORE_COMMIT.replace(false) {
        return Err(HostCatalogError::Invalid(
            "injected catalog failure before reset commit".to_owned(),
        ));
    }
    Ok(())
}

fn require_complete_selected_catalogs(connection: &Connection) -> Result<(), HostCatalogError> {
    let missing = connection
        .query_row(
            "SELECT binding.connection_id
             FROM profile_mcp_tools AS binding
             LEFT JOIN mcp_catalogs AS catalog
               ON catalog.connection_id = binding.connection_id
             WHERE catalog.connection_id IS NULL
             LIMIT 1",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if let Some(connection_id) = missing {
        return Err(HostCatalogError::Invalid(format!(
            "selected connection '{connection_id}' has no complete catalog"
        )));
    }
    Ok(())
}

/// Drops the agent-owned tables an earlier runtime owned, so the canonical
/// initializers below can recreate them in their current shape.
///
/// This is the schema half of the clean break: a data root written by an earlier
/// runtime keeps its Host identity, catalogs, credentials, plugins and skill
/// revisions, and loses the agent rows whose shape this runtime does not read.
fn retire_agent_owners(transaction: &rusqlite::Transaction<'_>) -> Result<(), HostCatalogError> {
    for table in [
        // Canonical owners whose shape or children changed.
        "host_plugin_activation_operations",
        "host_agent_plugin_revisions",
        "host_agent_plugins",
        "host_agent_tool_selections",
        "host_agent_mcp_connections",
        "host_agent_creations",
        "host_agent_tool_selection_operations",
        "host_agent_renames",
        // The marker names a row of `host_agents`, so it goes with them.
        "host_main_agent_operations",
        "host_main_agent",
        "host_agents",
        "agent_skill_bindings",
        "agent_skill_source_rejections",
        "session_skills",
        // Schema 34 allows `renoa.automations` where this table allowed
        // `renoa.routines`, so it is recreated rather than kept.
        "host_builtin_plugin_operations",
        "host_agent_builtin_plugins",
        // Agent-owned records whose rows cannot survive the canonical shape,
        // under the routine names every earlier schema used.
        "host_routine_deletions",
        "host_routine_mutations",
        "host_routine_owner_mutations",
        "host_routine_runs",
        "host_routines",
        // Retired owners from earlier runtime versions.
        "host_bots",
        "host_bot_tool_selections",
        "host_bot_tool_operations",
        "host_bot_renames",
        "profile_mcp_connections",
        "profile_mcp_tools",
        "profile_skill_bindings",
        "skill_source_rejections",
    ]
    .into_iter()
    .chain(RETIRED_REVIEW_TABLES)
    {
        transaction.execute_batch(&format!("DROP TABLE IF EXISTS {table};"))?;
    }
    Ok(())
}

/// The GitHub review tables that schema 33 retired, each child before the
/// parent it references, so a connection enforcing foreign keys can drop them.
const RETIRED_REVIEW_TABLES: [&str; 7] = [
    "host_review_publications",
    "host_review_jobs",
    "host_review_runs",
    "host_review_deliveries",
    "host_review_requests",
    "host_review_operations",
    "host_review_repositories",
];

/// Drops the retired GitHub review tables from a catalog that upgrades in place.
pub(super) fn retire_review_tables(
    transaction: &rusqlite::Transaction<'_>,
) -> Result<(), HostCatalogError> {
    for table in RETIRED_REVIEW_TABLES {
        transaction.execute_batch(&format!("DROP TABLE IF EXISTS {table};"))?;
    }
    Ok(())
}
