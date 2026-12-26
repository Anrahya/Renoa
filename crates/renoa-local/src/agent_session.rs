use std::{
    num::NonZeroU64,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
};

use renoa_kernel::AgentId;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    LocalHistoryEntry, LocalHostError, LocalSession, ModelChoice, ModelProvider, ReasoningLevel,
    host::{HostConfig, require_model},
    selection::RuntimeSelection,
    trace::TraceStore,
};

pub(crate) mod claim;
mod configuration;
mod context;
mod execution;
mod memory_job;
mod note_pass;
mod steering;
mod waiting;

/// One durable Agent session assembled from one canonical agent definition.
pub struct AgentSession {
    id: Uuid,
    agent: AgentId,
    host: Arc<HostConfig>,
    /// Shared so blocking journal reads run off the executor.
    kernel: Arc<LocalSession>,
    workspace: PathBuf,
    selection_path: PathBuf,
    session_context_pin: PathBuf,
    trace: TraceStore,
    state: Mutex<SessionState>,
    idle: tokio::sync::Notify,
}

/// Durable resources belonging to one assembled Agent session.
pub(crate) struct AgentSessionStorage {
    pub(crate) kernel: LocalSession,
    pub(crate) workspace: PathBuf,
    pub(crate) selection_path: PathBuf,
    /// Where the session context of its latest pinned command is kept.
    pub(crate) session_context_pin: PathBuf,
    pub(crate) trace: TraceStore,
}

struct SessionState {
    models: Vec<ModelChoice>,
    provider: ModelProvider,
    model: String,
    reasoning: ReasoningLevel,
    accepting_work: bool,
    activity: Activity,
    /// The cancellations of surface operations waiting for their claim.
    waiting: std::collections::HashMap<Uuid, CancellationToken>,
}

enum Activity {
    Idle,
    Prompt {
        request_id: Uuid,
        cancellation: CancellationToken,
    },
    Configuring,
}

/// Owned model and reasoning choices for surface presentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSessionConfiguration {
    pub models: Vec<ModelChoice>,
    pub model: String,
    pub reasoning: ReasoningLevel,
}

impl AgentSession {
    pub(crate) fn new(
        id: Uuid,
        agent: AgentId,
        host: Arc<HostConfig>,
        storage: AgentSessionStorage,
        models: Vec<ModelChoice>,
        selection: RuntimeSelection,
    ) -> Self {
        Self {
            id,
            agent,
            host,
            kernel: Arc::new(storage.kernel),
            workspace: storage.workspace,
            selection_path: storage.selection_path,
            session_context_pin: storage.session_context_pin,
            trace: storage.trace,
            state: Mutex::new(SessionState {
                models,
                provider: selection.provider,
                model: selection.model,
                reasoning: selection.reasoning,
                accepting_work: true,
                activity: Activity::Idle,
                waiting: std::collections::HashMap::new(),
            }),
            idle: tokio::sync::Notify::new(),
        }
    }

    #[must_use]
    pub const fn id(&self) -> Uuid {
        self.id
    }

    #[must_use]
    pub const fn agent_id(&self) -> AgentId {
        self.agent
    }

    /// The workspace this session is bound to.
    pub(crate) fn workspace(&self) -> &std::path::Path {
        &self.workspace
    }

    /// Whether it still takes work: not closed by
    /// [`Self::close_and_wait_until_idle`].
    pub(crate) fn accepts_work(&self) -> bool {
        self.state().is_ok_and(|state| state.accepting_work)
    }

    /// Returns the kernel-backed transcript for a loading surface, a note
    /// pass's exchange left out.
    ///
    /// # Errors
    ///
    /// Returns durable history corruption or storage failures.
    pub fn history(&self) -> Result<Vec<LocalHistoryEntry>, LocalHostError> {
        Ok(self.kernel.history()?)
    }

    /// Returns the kernel-backed transcript of one command for surface
    /// projection, leaving out a receipted operation's exchange.
    ///
    /// # Errors
    ///
    /// Returns durable history corruption or storage failures.
    pub fn command_history(
        &self,
        request_id: Uuid,
    ) -> Result<Vec<LocalHistoryEntry>, LocalHostError> {
        Ok(self
            .kernel
            .command_history(renoa_kernel::CommandId::from_uuid(request_id))?)
    }

    /// Returns an owned snapshot of selectable model configuration.
    ///
    /// # Errors
    ///
    /// Returns an error if a prior panic poisoned session coordination state.
    pub fn configuration(&self) -> Result<AgentSessionConfiguration, LocalHostError> {
        let state = self.state()?;
        let model = require_model(&state.models, state.provider, &state.model, "active")?;
        Ok(AgentSessionConfiguration {
            models: state.models.clone(),
            model: model.selection_id(),
            reasoning: state.reasoning,
        })
    }

    /// Returns the active model's advertised context-window size.
    ///
    /// # Errors
    ///
    /// Returns an error if session coordination state was poisoned or its
    /// persisted model no longer exists in the authenticated catalog.
    pub fn context_window_tokens(&self) -> Result<NonZeroU64, LocalHostError> {
        let state = self.state()?;
        Ok(
            require_model(&state.models, state.provider, &state.model, "active")?
                .context_window_tokens(),
        )
    }

    /// Signals the exact active turn, if any, and every turn or compaction
    /// still waiting for a note pass to let go of the session.
    ///
    /// # Errors
    ///
    /// Returns an error if session coordination state was poisoned.
    pub fn cancel_active_turn(&self) -> Result<(), LocalHostError> {
        let state = self.state()?;
        if let Activity::Prompt { cancellation, .. } = &state.activity {
            cancellation.cancel();
        }
        state.waiting.values().for_each(CancellationToken::cancel);
        Ok(())
    }

    /// Permanently rejects new work, cancels current work, and waits until every
    /// owned adapter has settled.
    ///
    /// # Errors
    ///
    /// Returns an error if session coordination state was poisoned.
    pub async fn close_and_wait_until_idle(&self) -> Result<(), LocalHostError> {
        {
            let mut state = self.state()?;
            state.accepting_work = false;
            if let Activity::Prompt { cancellation, .. } = &state.activity {
                cancellation.cancel();
            }
        }
        loop {
            let notified = self.idle.notified();
            if matches!(self.state()?.activity, Activity::Idle) {
                return Ok(());
            }
            notified.await;
        }
    }

    fn begin_prompt(
        &self,
        request_id: Uuid,
        cancellation: CancellationToken,
    ) -> Result<
        (
            ActivityGuard<'_>,
            CancellationToken,
            ModelChoice,
            ReasoningLevel,
        ),
        LocalHostError,
    > {
        let mut state = self.state()?;
        if !state.accepting_work {
            return Err(LocalHostError::InvalidRequest(
                "this Agent session is closing".to_owned(),
            ));
        }
        if !matches!(state.activity, Activity::Idle) {
            return Err(LocalHostError::InvalidRequest(
                "this Agent session is busy".to_owned(),
            ));
        }
        let model = require_model(&state.models, state.provider, &state.model, "active")?.clone();
        state.activity = Activity::Prompt {
            request_id,
            cancellation: cancellation.clone(),
        };
        let reasoning = state.reasoning;
        Ok((
            ActivityGuard::prompt(self, request_id),
            cancellation,
            model,
            reasoning,
        ))
    }

    fn begin_configuration(&self) -> Result<ActivityGuard<'_>, LocalHostError> {
        let mut state = self.state()?;
        if !state.accepting_work {
            return Err(LocalHostError::InvalidRequest(
                "this Agent session is closing".to_owned(),
            ));
        }
        match state.activity {
            Activity::Idle => state.activity = Activity::Configuring,
            Activity::Prompt { .. } => {
                return Err(LocalHostError::InvalidRequest(
                    "session configuration cannot change during a prompt".to_owned(),
                ));
            }
            Activity::Configuring => {
                return Err(LocalHostError::InvalidRequest(
                    "session configuration is already changing".to_owned(),
                ));
            }
        }
        Ok(ActivityGuard::configuration(self))
    }

    pub(crate) async fn definition(
        &self,
    ) -> Result<crate::host::definition::ResolvedAgentDefinition, LocalHostError> {
        crate::host::definition::resolve_definition(&self.host, self.agent).await
    }

    fn state(&self) -> Result<MutexGuard<'_, SessionState>, LocalHostError> {
        self.state.lock().map_err(|_| LocalHostError::StatePoisoned)
    }
}

enum GuardKind {
    Prompt(Uuid),
    Configuration,
}

struct ActivityGuard<'a> {
    session: &'a AgentSession,
    kind: GuardKind,
}

impl<'a> ActivityGuard<'a> {
    const fn prompt(session: &'a AgentSession, request_id: Uuid) -> Self {
        Self {
            session,
            kind: GuardKind::Prompt(request_id),
        }
    }

    const fn configuration(session: &'a AgentSession) -> Self {
        Self {
            session,
            kind: GuardKind::Configuration,
        }
    }
}

impl Drop for ActivityGuard<'_> {
    fn drop(&mut self) {
        let mut state = self
            .session
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let owned = match (&self.kind, &state.activity) {
            (GuardKind::Prompt(expected), Activity::Prompt { request_id, .. }) => {
                expected == request_id
            }
            (GuardKind::Configuration, Activity::Configuring) => true,
            _ => false,
        };
        if owned {
            state.activity = Activity::Idle;
            drop(state);
            self.session.idle.notify_waiters();
        }
    }
}
