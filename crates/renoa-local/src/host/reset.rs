//! The bounded clean-break reset of agent-owned Host state.
//!
//! A reset is explicit and repeatable. It applies the canonical schema cutover,
//! removes the rows, session directories and document roots that describe
//! agents, and preserves the Host's identity, catalogs, credentials, plugins,
//! skill revisions, and every workspace file on disk. Nothing here runs during
//! ordinary startup: an earlier data root fails closed until an operator applies
//! this with a backup.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{LocalHostError, catalog};

/// Agent-owned tables, ordered so children precede their parents.
///
/// The order is for readers: the delete set is one transaction with deferred
/// foreign keys, so a table added here in the wrong place cannot break a reset.
/// Deferral only catches an omission that leaves a row referencing a deleted
/// parent, so completeness is enforced by
/// `every_catalog_table_is_classified_agent_owned_or_shared`, not by the commit.
const AGENT_OWNED_TABLES: &[&str] = &[
    "host_feed_items",
    "host_feed_state",
    "host_today",
    "host_owner_activity",
    "host_memory_nudge_state",
    "host_memory_passes",
    "host_memory_conversations",
    "host_memory_sessions",
    "host_memory_jobs",
    "host_memory_reminders",
    "host_plugin_triggers",
    "host_plugin_setups",
    "host_shares",
    "host_sites",
    "host_apps",
    "host_library_operations",
    "host_library_items",
    "host_agent_picture_operations",
    "host_agent_pictures",
    "host_agent_looks",
    "host_automation_conversation_deletions",
    "host_automation_follow_ups",
    "host_automation_deletions",
    "host_automation_runs",
    "host_automation_checks",
    "host_automations",
    "host_automation_mutations",
    "host_automation_owner_mutations",
    "host_plugin_activation_operations",
    "host_agent_plugin_revisions",
    "host_agent_plugins",
    "host_builtin_plugin_operations",
    "host_agent_plugin_settings",
    "host_agent_builtin_plugins",
    "host_agent_tool_selections",
    "host_agent_mcp_connections",
    "host_agent_creations",
    "host_agent_tool_selection_operations",
    "host_agent_renames",
    "host_main_agent_operations",
    // Its foreign key restricts deleting the agent it names, so it goes first.
    "host_main_agent",
    "host_agents",
    "agent_skill_bindings",
    "agent_skill_source_rejections",
    "session_skills",
];

// Managed roots a reset clears, grouped by the report field that counts them.
// Every root named here is preflighted before the catalog is touched.
const SESSION_ROOTS: [&str; 1] = ["sessions"];
const DOCUMENT_ROOTS: [&str; 2] = ["agents", "profiles"];

/// What one reset removed. Rows, session directories and document roots are
/// counted separately because they are separate stores; this never claims
/// cross-store atomicity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostResetReport {
    /// Rows removed per table.
    pub removed_rows: BTreeMap<String, u64>,
    /// Session directories removed from the Host session root.
    pub removed_sessions: u64,
    /// Agent document sets removed. Agent directories containing workspaces remain.
    pub removed_document_roots: u64,
    /// Workspace directories left untouched, by name.
    pub preserved_workspaces: Vec<String>,
}

impl HostResetReport {
    /// The total number of rows one reset removed.
    #[must_use]
    pub fn total_rows(&self) -> u64 {
        self.removed_rows.values().copied().sum()
    }
}

/// Resets one Host data root: schema cutover, agent-owned rows, session
/// directories, and agent document roots.
///
/// Applying it twice is safe. Workspace files under the data root are never
/// deleted, and every store outside the Host catalog is a separate step.
///
/// # Errors
/// Returns catalog storage or filesystem failures. An unusable managed root is
/// refused before the catalog is opened. Schema cutover and row clearing share
/// one transaction, so a catalog failure leaves the database untouched. A
/// failure while removing directory contents can leave the
/// agent-owned rows deleted and the managed roots partly cleared; both removals
/// are idempotent, so re-running the reset converges.
pub fn reset_host_data_root(data_directory: &Path) -> Result<HostResetReport, LocalHostError> {
    // Every managed root is inspected before the catalog is touched, so a
    // refusal here leaves the rows and the state they describe in place.
    require_managed_roots(data_directory)?;
    let home = crate::RenoaHome::at(data_directory)?;
    let database = home.host_database();
    let removed_rows = if database.exists() {
        catalog::cutover_and_clear(&database, AGENT_OWNED_TABLES)?
    } else {
        home.initialize()?;
        catalog::initialize(&database)?;
        AGENT_OWNED_TABLES
            .iter()
            .map(|table| ((*table).to_owned(), 0))
            .collect()
    };
    let removed_sessions = clear_roots(data_directory, &SESSION_ROOTS)?;
    let removed_document_roots = clear_documents(data_directory)?;
    let _removed_sites = clear_directory(&data_directory.join("state/sites"))?;
    crate::apps::stop_units_sync(&database)?;
    let _removed_apps = clear_directory(&data_directory.join(renoa_home::APPS_DIRECTORY_PATH))?;
    Ok(HostResetReport {
        removed_rows,
        removed_sessions,
        removed_document_roots,
        preserved_workspaces: preserved_workspaces(data_directory),
    })
}

/// Refuses every unusable managed root before any catalog work, so a refused
/// reset leaves the database untouched.
fn require_managed_roots(data_directory: &Path) -> Result<(), LocalHostError> {
    for name in SESSION_ROOTS.into_iter().chain(DOCUMENT_ROOTS).chain([
        "state",
        "state/sites",
        renoa_home::APPS_DIRECTORY_PATH,
    ]) {
        require_managed_directory(&data_directory.join(name))?;
    }
    let agents = data_directory.join("agents");
    if agents.exists() {
        for entry in std::fs::read_dir(agents)? {
            let directory = entry?.path();
            require_managed_directory(&directory)?;
            let path = directory.join("SOUL.md");
            match std::fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_file() => (),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
                Ok(_) => {
                    return Err(LocalHostError::InvalidRequest(format!(
                        "refusing to clear `{}`: an agent document must be a regular file",
                        path.display()
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Classifies one managed root without following a link: `true` when it is a
/// plain directory, `false` when it does not exist, and an error for a symbolic
/// link or any other file, which a reset refuses instead of following or
/// silently skipping. A reset can therefore never delete through a link out of
/// the data root.
fn require_managed_directory(path: &Path) -> Result<bool, LocalHostError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(source) => return Err(source.into()),
    };
    if metadata.is_dir() {
        return Ok(true);
    }
    Err(LocalHostError::InvalidRequest(format!(
        "refusing to clear `{}`: a managed root must be a plain directory, never a symbolic link or another file",
        path.display()
    )))
}

/// Removes each entry inside one group of managed roots, keeping the
/// directories themselves.
fn clear_roots(data_directory: &Path, roots: &[&str]) -> Result<u64, LocalHostError> {
    let mut removed = 0;
    for name in roots {
        removed += clear_directory(&data_directory.join(name))?;
    }
    Ok(removed)
}

/// Removes each entry inside one directory, keeping the directory itself.
fn clear_directory(path: &Path) -> Result<u64, LocalHostError> {
    if !require_managed_directory(path)? {
        return Ok(0);
    }
    let mut removed = 0;
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let entry_path = entry.path();
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(&entry_path)?;
        } else {
            std::fs::remove_file(&entry_path)?;
        }
        removed += 1;
    }
    Ok(removed)
}

fn clear_documents(root: &Path) -> Result<u64, LocalHostError> {
    let mut removed = clear_directory(&root.join("profiles"))?;
    let agents = root.join("agents");
    if !agents.exists() {
        return Ok(removed);
    }
    for entry in std::fs::read_dir(agents)? {
        let directory = entry?.path();
        match std::fs::remove_file(directory.join("SOUL.md")) {
            Ok(()) => removed += 1,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        if std::fs::read_dir(&directory)?.next().is_none() {
            std::fs::remove_dir(directory)?;
        }
    }
    Ok(removed)
}

fn preserved_workspaces(data_directory: &Path) -> Vec<String> {
    let mut preserved = Vec::new();
    for name in ["agent-workspaces", "bot-workspaces"] {
        let path: PathBuf = data_directory.join(name);
        if path.is_dir() {
            preserved.push(name.to_owned());
        }
    }
    if let Ok(entries) = std::fs::read_dir(data_directory.join("agents")) {
        for entry in entries.flatten() {
            let workspace = entry.path().join("workspace");
            if std::fs::symlink_metadata(&workspace).is_ok_and(|metadata| metadata.is_dir()) {
                preserved.push(format!(
                    "agents/{}/workspace",
                    entry.file_name().to_string_lossy()
                ));
            }
        }
    }
    preserved.sort();
    preserved
}

#[cfg(test)]
mod tests;
