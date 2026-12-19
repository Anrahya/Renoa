use thiserror::Error;

use super::{automations, catalog};
use crate::{
    LocalRuntimeError, LocalSessionError, LocalWorkspaceError, ModelBridgeError, mcp::McpHostError,
    plugins::PluginError, skills::SkillError, trace::TraceError,
};

/// Failure while composing, storing, or running a local Agent instance.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum LocalHostError {
    #[error("invalid local Host request: {0}")]
    InvalidRequest(String),
    #[error("invalid local Host configuration: {0}")]
    Configuration(String),
    #[error("local Host session storage failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("local Host session metadata is invalid: {0}")]
    Metadata(#[from] serde_json::Error),
    #[error(transparent)]
    Workspace(#[from] LocalWorkspaceError),
    #[error(transparent)]
    Runtime(#[from] LocalRuntimeError),
    #[error(transparent)]
    Model(#[from] ModelBridgeError),
    #[error(transparent)]
    Session(#[from] LocalSessionError),
    #[error(transparent)]
    TurnObservation(#[from] crate::TurnObservationError),
    #[error(transparent)]
    Mcp(#[from] McpHostError),
    #[error(transparent)]
    Skill(#[from] SkillError),
    #[error(transparent)]
    Plugin(#[from] PluginError),
    #[error(transparent)]
    HostCatalog(#[from] catalog::HostCatalogError),
    #[error("local Host background storage task failed: {0}")]
    Background(#[from] tokio::task::JoinError),
    #[error("local Host session state lock was poisoned")]
    StatePoisoned,
    #[error(
        "a memory pass in this conversation did not stop in time; nothing was run, so send it again"
    )]
    PassStillRunning,
    #[error("another request is still opening this session; nothing was run, so send it again")]
    SessionStillOpening,
    #[error("agent {0} is already bound to different creation fields")]
    AgentConflict(renoa_kernel::AgentId),
    #[error("agent {0} is not registered with this Host")]
    AgentNotFound(renoa_kernel::AgentId),
    #[error("agent mutation cancelled before commit")]
    AgentCancelled,
    #[error(transparent)]
    Definition(#[from] crate::AgentDefinitionError),
    #[error(transparent)]
    Automation(#[from] automations::AutomationError),
    #[error("local Host trace failed: {0}")]
    Trace(String),
    #[error("session creation failed: {source}; staging cleanup also failed: {cleanup}")]
    SessionCreationCleanup {
        #[source]
        source: Box<LocalHostError>,
        cleanup: std::io::Error,
    },
}

impl From<TraceError> for LocalHostError {
    fn from(error: TraceError) -> Self {
        Self::Trace(error.to_string())
    }
}
