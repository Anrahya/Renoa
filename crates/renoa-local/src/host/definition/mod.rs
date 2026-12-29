//! The canonical Host-owned agent definition: storage API and reads.
//!
//! Creation itself lives in [`create`], which owns validation, identity
//! derivation, document publication, and the single creation transaction.

use std::collections::BTreeSet;

use renoa_kernel::AgentId;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{LocalHost, LocalHostError, catalog};
use crate::{
    AgentBehavior, AgentDefinition, AgentDocuments, AgentModelSelection, AgentPresetId,
    AgentToolSelection, capabilities, stable_id::stable_id,
};

mod apps;
#[cfg(test)]
mod commit_fault;
mod create;
pub(in crate::host) mod main_agent;
mod manage;
mod preset_move;
mod resolve;
pub(in crate::host) mod schema;
mod store;

#[cfg(test)]
mod tests;

pub use apps::{AgentApp, AppAuthorization, AppAuthorizationStatus};
pub(crate) use main_agent::current as main_agent;
pub use main_agent::{HostMainAgentControl, MainAgent, MainAgentChange, MainAgentError};
pub(crate) use manage::binding as agent_manage_binding;
pub use preset_move::PresetMove;
#[cfg(test)]
use resolve::KEEPING_POSTED;
pub use resolve::ResolvedAgentDefinition;
pub(crate) use resolve::resolve_definition;
pub(crate) use store::read_selection;

/// The largest page a caller may request when listing agents.
pub const MAX_AGENT_PAGE: usize = 20;

const AGENT_ID_DOMAIN: &str = "renoa.agent.create.v1";

/// The optional first automation created with a new agent.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AgentAutomation {
    pub name: String,
    pub prompt: String,
    pub schedule: super::automations::AutomationSchedule,
    pub enabled: bool,
}

/// The canonical creation request.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AgentCreateRequest {
    pub operation_id: Uuid,
    pub preset_id: Option<AgentPresetId>,
    pub name: String,
    /// Standing instructions; omission uses the optional template default.
    pub instructions: Option<String>,
    /// What the agent is for, in the owner's words. Left out of the stored
    /// request when absent, so earlier requests replay byte for byte.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    /// Job rules layered after `<purpose>`. Left out of the stored request when
    /// absent, so earlier requests replay byte for byte.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    /// Exact caller-selected capability names.
    pub tools: Option<BTreeSet<String>>,
    /// Exact caller-selected existing Host connection ids.
    #[serde(default)]
    pub connections: BTreeSet<String>,
    pub automation: Option<AgentAutomation>,
    pub model: Option<AgentModelSelection>,
    pub behavior: Option<AgentBehavior>,
    pub documents: Option<AgentDocuments>,
}

impl AgentCreateRequest {
    /// Creates an explicit agent definition without a template.
    #[must_use]
    pub fn new(
        operation_id: Uuid,
        name: impl Into<String>,
        instructions: impl Into<String>,
    ) -> Self {
        Self {
            operation_id,
            preset_id: None,
            name: name.into(),
            instructions: Some(instructions.into()),
            purpose: None,
            job: None,
            tools: None,
            connections: BTreeSet::new(),
            automation: None,
            model: None,
            behavior: None,
            documents: None,
        }
    }
    /// Starts a request for one preset.
    #[must_use]
    pub fn from_preset(
        operation_id: Uuid,
        preset_id: AgentPresetId,
        name: impl Into<String>,
    ) -> Self {
        Self {
            operation_id,
            preset_id: Some(preset_id),
            name: name.into(),
            instructions: None,
            purpose: None,
            job: None,
            tools: None,
            connections: BTreeSet::new(),
            automation: None,
            model: None,
            behavior: None,
            documents: None,
        }
    }

    /// Supplies standing instructions, replacing any template default.
    #[must_use]
    pub fn with_instructions(mut self, instructions: impl Into<String>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }

    /// Layers job rules onto the preset base without replacing `instructions`.
    #[must_use]
    pub fn with_job(mut self, job: impl Into<String>) -> Self {
        self.job = Some(job.into());
        self
    }

    /// Replaces the template's machine tools with the exact caller selection.
    #[must_use]
    pub fn with_tools(mut self, tools: impl IntoIterator<Item = String>) -> Self {
        self.tools = Some(tools.into_iter().collect());
        self
    }

    #[must_use]
    pub fn with_model(mut self, model: AgentModelSelection) -> Self {
        self.model = Some(model);
        self
    }

    /// Adds exact existing Host connection ids to the request.
    #[must_use]
    pub fn with_connections(mut self, connections: impl IntoIterator<Item = String>) -> Self {
        self.connections.extend(connections);
        self
    }

    /// Attaches an optional first automation.
    #[must_use]
    pub fn with_automation(mut self, automation: AgentAutomation) -> Self {
        self.automation = Some(automation);
        self
    }
}

/// One revision-checked capability edit.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AgentToolsUpdate {
    pub operation_id: Uuid,
    pub id: AgentId,
    pub expected_revision: i64,
    pub tools: BTreeSet<String>,
}

/// One revision-checked display-name edit.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RenameAgent {
    pub id: AgentId,
    pub expected_name: String,
    pub name: String,
}

/// One cursor page of agent definitions.
///
/// The cursor is present only when a further page exists, so reading a roster
/// never needs a trailing empty call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentDefinitionPage {
    pub agents: Vec<AgentDefinition>,
    pub next_cursor: Option<AgentId>,
}

/// Derives the stable agent identity of one creation operation.
///
/// Every caller uses this helper so the hash algorithm cannot drift.
#[must_use]
pub fn derived_agent_id(operation_id: Uuid) -> AgentId {
    AgentId::from_uuid(stable_id(&format!("{AGENT_ID_DOMAIN}:{operation_id}")))
}

impl LocalHost {
    /// Resolves one agent's definition for runtime composition.
    ///
    /// # Errors
    /// Returns an error for an unknown agent, corrupt stored state, or an
    /// unreadable document root.
    pub async fn resolve_definition(
        &self,
        id: AgentId,
    ) -> Result<ResolvedAgentDefinition, LocalHostError> {
        resolve_definition(&self.config, id).await
    }

    /// Reads one canonical agent definition.
    ///
    /// # Errors
    /// Returns catalog storage or definition corruption errors.
    pub async fn agent_definition(
        &self,
        id: AgentId,
    ) -> Result<Option<AgentDefinition>, LocalHostError> {
        let database = self.config.database.clone();
        tokio::task::spawn_blocking(move || {
            let connection = catalog::open_verified(&database)?;
            Ok(store::read(&connection, id)?)
        })
        .await?
    }

    /// Lists canonical agent definitions in identity order.
    ///
    /// # Errors
    /// Returns invalid page sizes, catalog storage, or definition errors.
    pub async fn list_agent_definitions(
        &self,
        after: Option<AgentId>,
        limit: usize,
    ) -> Result<AgentDefinitionPage, LocalHostError> {
        if limit == 0 || limit > MAX_AGENT_PAGE {
            return Err(LocalHostError::InvalidRequest(format!(
                "agent page size must be 1-{MAX_AGENT_PAGE}"
            )));
        }
        let database = self.config.database.clone();
        tokio::task::spawn_blocking(move || {
            let connection = catalog::open_verified(&database)?;
            // One probe row beyond the page reports whether a further page
            // exists without a second query or a trailing empty page.
            let mut agents = store::list(&connection, after, limit + 1)?;
            let next_cursor = if agents.len() > limit {
                agents.truncate(limit);
                agents.last().map(|agent| agent.id)
            } else {
                None
            };
            Ok(AgentDefinitionPage {
                agents,
                next_cursor,
            })
        })
        .await?
    }

    /// Applies an owner-authorized capability edit with revision checks and
    /// exact replay.
    ///
    /// # Errors
    /// Rejects unknown capabilities or agents, stale revisions, and conflicting
    /// retries.
    pub async fn set_agent_tools(
        &self,
        update: AgentToolsUpdate,
    ) -> Result<AgentToolSelection, LocalHostError> {
        for name in &update.tools {
            require_selectable(name)?;
        }
        let database = self.config.database.clone();
        tokio::task::spawn_blocking(move || {
            let mut connection = catalog::open_verified(&database)?;
            let transaction = connection
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(catalog_error)?;
            let request_json = serde_json::to_string(&update)?;
            if let Some(receipt) = store::selection_receipt(&transaction, update.operation_id)? {
                if receipt.request_json != request_json {
                    return Err(LocalHostError::AgentConflict(update.id));
                }
                return Ok(serde_json::from_str(&receipt.result_json)?);
            }
            let definition = store::read(&transaction, update.id)?
                .ok_or(LocalHostError::AgentNotFound(update.id))?;
            if definition.tool_selection.revision != update.expected_revision {
                return Err(LocalHostError::AgentConflict(update.id));
            }
            let selection = AgentToolSelection {
                revision: definition
                    .tool_selection
                    .revision
                    .checked_add(1)
                    .ok_or_else(|| {
                        LocalHostError::InvalidRequest(
                            "agent tool selection revision exhausted".to_owned(),
                        )
                    })?,
                tools: update.tools,
            };
            store::write_selection(&transaction, update.id, &selection)?;
            let result_json = serde_json::to_string(&selection)?;
            store::insert_selection_receipt(
                &transaction,
                update.operation_id,
                &request_json,
                &result_json,
            )?;
            transaction.commit().map_err(catalog_error)?;
            Ok(selection)
        })
        .await?
    }

    /// Reads one agent's stored tool selection.
    ///
    /// # Errors
    /// Returns catalog storage errors, including a missing selection row.
    pub async fn agent_tool_selection(
        &self,
        id: AgentId,
    ) -> Result<AgentToolSelection, LocalHostError> {
        let database = self.config.database.clone();
        tokio::task::spawn_blocking(move || {
            let connection = catalog::open_verified(&database)?;
            Ok(store::read_selection(&connection, id)?)
        })
        .await?
    }

    /// Adds one existing Host connection to an agent.
    ///
    /// # Errors
    /// Rejects unknown agents or connections, a connection whose catalog is not
    /// complete, and storage failures.
    pub async fn enable_agent_connection(
        &self,
        id: AgentId,
        connection_id: &str,
    ) -> Result<BTreeSet<String>, LocalHostError> {
        if connection_id.is_empty() {
            return Err(LocalHostError::InvalidRequest(
                "connection id must not be empty".to_owned(),
            ));
        }
        let database = self.config.database.clone();
        let connection_id = connection_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let mut catalog_connection = catalog::open_verified(&database)?;
            let transaction = catalog_connection
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(catalog_error)?;
            if !store::exists(&transaction, id)? {
                return Err(LocalHostError::AgentNotFound(id));
            }
            crate::mcp::McpCatalogStore::require_complete_catalog(&transaction, &connection_id)?;
            crate::plugins::activation::admit_connection_selection(
                &transaction,
                &id.to_string(),
                &connection_id,
                crate::plugins::activation::SelectedBy::OwnerOrCreator,
            )?;
            let mut selected = store::read_connections(&transaction, id)?;
            selected.insert(connection_id);
            store::set_connections(&transaction, id, &selected)?;
            transaction.commit().map_err(catalog_error)?;
            Ok(selected)
        })
        .await?
    }

    /// Fails unless one agent exists in this Host.
    ///
    /// # Errors
    /// Returns `AgentNotFound` for an unknown agent or catalog storage errors.
    pub(crate) async fn require_agent(&self, id: AgentId) -> Result<(), LocalHostError> {
        if self.agent_definition(id).await?.is_none() {
            return Err(LocalHostError::AgentNotFound(id));
        }
        Ok(())
    }

    /// Renames one agent through the actor's enabled renoa.agents plugin.
    ///
    /// # Errors
    /// Rejects unauthorized actors, stale names, conflicting replays, and
    /// storage failures.
    pub async fn rename_agent(
        &self,
        actor: AgentId,
        operation: Uuid,
        edit: RenameAgent,
        cancellation: CancellationToken,
    ) -> Result<AgentDefinition, LocalHostError> {
        crate::agent_definition::check_name(&edit.name)?;
        if operation.is_nil() {
            return Err(LocalHostError::InvalidRequest(
                "agent rename requires a non-nil operation id".to_owned(),
            ));
        }
        let database = self.config.database.clone();
        tokio::task::spawn_blocking(move || {
            let mut connection = catalog::open_verified(&database)?;
            let transaction = connection
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(catalog_error)?;
            let request_json = serde_json::to_string(&edit)?;
            if let Some((stored_actor, request, result)) =
                store::rename_receipt(&transaction, operation)?
            {
                if stored_actor != actor.to_string() || request != request_json {
                    return Err(LocalHostError::AgentConflict(edit.id));
                }
                return Ok(serde_json::from_str(&result)?);
            }
            let mut definition = store::read(&transaction, edit.id)?
                .ok_or(LocalHostError::AgentNotFound(edit.id))?;
            if definition.name != edit.expected_name {
                return Err(LocalHostError::AgentConflict(edit.id));
            }
            if !store::exists(&transaction, actor)? {
                return Err(LocalHostError::AgentNotFound(actor));
            }
            if !crate::plugins::host::state::enabled_in(
                &transaction,
                actor,
                crate::plugins::host::HostPluginId::Agents,
            )
            .map_err(catalog_error)?
            {
                return Err(LocalHostError::InvalidRequest(
                    "renoa.agents plugin is disabled".to_owned(),
                ));
            }
            check_cancellation(&cancellation)?;
            definition.name.clone_from(&edit.name);
            definition.validate()?;
            store::update_root(&transaction, &definition)?;
            let result_json = serde_json::to_string(&definition)?;
            store::insert_rename_receipt(
                &transaction,
                operation,
                edit.id,
                actor,
                &request_json,
                &result_json,
            )?;
            transaction.commit().map_err(catalog_error)?;
            Ok(definition)
        })
        .await?
    }
}

pub(in crate::host) fn require_selectable(name: &str) -> Result<(), LocalHostError> {
    if capabilities::is_selectable(name) {
        Ok(())
    } else {
        Err(LocalHostError::InvalidRequest(format!(
            "`{name}` is not a Host capability"
        )))
    }
}

pub(in crate::host) fn check_cancellation(
    cancellation: &CancellationToken,
) -> Result<(), LocalHostError> {
    if cancellation.is_cancelled() {
        Err(LocalHostError::AgentCancelled)
    } else {
        Ok(())
    }
}

pub(in crate::host) fn catalog_error(error: rusqlite::Error) -> LocalHostError {
    catalog::HostCatalogError::from(error).into()
}
