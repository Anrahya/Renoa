mod manifest;

use std::{future::Future, pin::Pin};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

pub(crate) use self::manifest::require_compatible_checkpoint;
pub use self::manifest::{EffectBinding, LoopBinding, Runtime, RuntimeError, RuntimeManifest};
use crate::{
    AgentId, CancellationInput, CancellationTransition, Command, CommandId, EffectBatchId,
    EffectId, OperationId, SemanticEvent, SessionId,
};

/// Opaque loop-owned durable state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    schema_version: u32,
    state: Value,
}

impl Checkpoint {
    #[must_use]
    pub const fn new(schema_version: u32, state: Value) -> Self {
        Self {
            schema_version,
            state,
        }
    }

    #[must_use]
    pub const fn schema_version(&self) -> u32 {
        self.schema_version
    }

    #[must_use]
    pub const fn state(&self) -> &Value {
        &self.state
    }
}

/// One semantic fact requested by a loop decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEvent {
    pub(crate) kind: String,
    pub(crate) payload: Value,
}

impl NewEvent {
    #[must_use]
    pub fn new(kind: impl Into<String>, payload: Value) -> Self {
        Self {
            kind: kind.into(),
            payload,
        }
    }
}

/// Whether a possibly dispatched effect may run again after process loss or a
/// live adapter-reported unknown outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EffectRecovery {
    SafeToReplay,
    NeverReplay,
}

impl EffectRecovery {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::SafeToReplay => "safe_to_replay",
            Self::NeverReplay => "never_replay",
        }
    }
}

/// A definite adapter outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "value", rename_all = "snake_case")]
#[non_exhaustive]
pub enum EffectOutcome {
    Success(Value),
    Failure { message: String },
}

/// What an adapter can prove after one invocation attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EffectCompletion {
    /// The adapter knows the exact final outcome.
    Settled(EffectOutcome),
    /// The adapter cannot prove whether the external effect completed.
    OutcomeUnknown,
}

impl From<EffectOutcome> for EffectCompletion {
    fn from(outcome: EffectOutcome) -> Self {
        Self::Settled(outcome)
    }
}

/// Exact persisted effect data plus the lifecycle signal for this attempt.
#[derive(Debug, Clone)]
pub struct EffectInvocation {
    pub batch_id: EffectBatchId,
    pub effect_id: EffectId,
    pub binding: String,
    pub binding_revision: String,
    pub runtime_manifest: RuntimeManifest,
    pub request: Value,
    /// Cancelled when the caller drops the drive that owns this attempt.
    pub cancellation: CancellationToken,
}

/// Future returned by an effect adapter.
pub type EffectFuture<'a> = Pin<Box<dyn Future<Output = EffectCompletion> + Send + 'a>>;

/// A named external capability. The kernel invokes it only after durable dispatch.
pub trait EffectAdapter: Send + Sync {
    /// Runs one exact persisted invocation.
    ///
    /// The future must observe `invocation.cancellation` and resolve only after
    /// work it started has stopped. The kernel retains the session and database
    /// writer leases until that cleanup finishes, even when the driving caller
    /// goes away.
    fn invoke(&self, invocation: EffectInvocation) -> EffectFuture<'_>;
}

/// One loop-visible settled effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettledEffect {
    pub effect_id: EffectId,
    pub binding: String,
    pub binding_revision: String,
    pub request: Value,
    pub outcome: EffectOutcome,
}

/// Exact persisted effect identity without a definite outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsettledEffect {
    pub effect_id: EffectId,
    pub binding: String,
    pub binding_revision: String,
    pub request: Value,
}

/// One durable child fact used when an effect batch did not settle normally.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EffectFact {
    /// Durable intent exists and dispatch provably never started.
    NotDispatched(UnsettledEffect),
    /// The adapter produced one exact definite result.
    Settled(SettledEffect),
    /// Dispatch may have happened but no definite result is known.
    OutcomeUnknown(UnsettledEffect),
}

/// One external action requested as a member of an ordered effect batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectRequest {
    pub binding: String,
    pub request: Value,
    pub recovery: EffectRecovery,
}

/// One fully settled effect batch, ordered exactly as the loop requested it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettledEffectBatch {
    pub batch_id: EffectBatchId,
    pub effects: Vec<SettledEffect>,
}

/// Ordered durable facts for one effect batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectBatchFacts {
    pub batch_id: EffectBatchId,
    pub effects: Vec<EffectFact>,
}

/// Owned durable input for resolving or abandoning one batch with unknown children.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownEffectInput {
    pub agent_id: AgentId,
    pub session_id: SessionId,
    pub operation_id: OperationId,
    pub command: Command,
    pub events: Vec<SemanticEvent>,
    pub checkpoint: Checkpoint,
    pub effect_batch: EffectBatchFacts,
}

/// The loop-owned state and semantic events that close an unknown effect batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownEffectAbandonment {
    pub checkpoint: Checkpoint,
    pub events: Vec<NewEvent>,
}

/// Owned durable input to a decision-only loop plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopInput {
    pub agent_id: AgentId,
    pub session_id: SessionId,
    pub operation_id: OperationId,
    pub runtime_manifest: RuntimeManifest,
    pub command: Command,
    pub events: Vec<SemanticEvent>,
    pub checkpoint: Option<Checkpoint>,
    pub effect_batch: Option<SettledEffectBatch>,
    /// Steers recorded for this operation and not yet accepted, in the order
    /// recorded. [`LoopDecision::AcceptSteers`] takes them in.
    pub steers: Vec<Command>,
}

/// A plugin failure that left the durable decision state unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct LoopError {
    message: String,
}

impl LoopError {
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// Which slice of a session's semantic event journal a loop decision needs.
///
/// The kernel always verifies that the full session journal is gapless before
/// delivering a scoped slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EventScope {
    /// Every semantic event in the session from sequence 0.
    FullSession,
    /// Only the semantic events recorded by the active operation.
    ActiveOperation,
    /// Semantic events starting from the boundary operation of the newest
    /// checkpoint event of `checkpoint_kind` whose JSON payload carries a
    /// `u64` sequence in `boundary_field`, always including the full active
    /// operation. Falls back to [`Self::FullSession`] when no valid advancing
    /// checkpoint exists or when an earlier checkpoint falls inside the window.
    FromCheckpoint {
        checkpoint_kind: &'static str,
        boundary_field: &'static str,
    },
}

/// A pure decision producer. External capabilities are unavailable here.
pub trait LoopPlugin: Send + Sync {
    /// Declares which slice of the session's semantic event journal the loop
    /// needs for the active operation at `checkpoint`.
    ///
    /// Defaults to [`EventScope::FullSession`] so every existing plugin sees
    /// the complete history unchanged.
    fn event_scope(&self, _checkpoint: Option<&Checkpoint>) -> EventScope {
        EventScope::FullSession
    }

    /// Produces the next state transition from an owned durable snapshot.
    ///
    /// # Errors
    ///
    /// A loop error commits no state and leaves the decision retryable.
    fn decide(&self, input: LoopInput) -> Result<LoopDecision, LoopError>;

    /// Optionally recovers from an unknown effect batch by returning the next
    /// decision instead of blocking the operation. Default `Ok(None)` leaves
    /// the operation blocked for explicit abandonment.
    ///
    /// # Errors
    ///
    /// A loop error commits no state and leaves the operation blocked.
    fn resolve_unknown_effect(
        &self,
        _input: UnknownEffectInput,
    ) -> Result<Option<LoopDecision>, LoopError> {
        Ok(None)
    }

    /// Closes the loop-owned state after the host abandons an unknown effect batch.
    ///
    /// This boundary is decision-only: its output cannot request another
    /// effect. A loop that does not support abandonment leaves the operation
    /// blocked by returning the default error.
    ///
    /// # Errors
    ///
    /// A loop error commits no state and leaves the unknown batch blocked.
    fn abandon_unknown_effect(
        &self,
        _input: UnknownEffectInput,
    ) -> Result<UnknownEffectAbandonment, LoopError> {
        Err(LoopError::new(
            "loop plugin does not support unknown-effect abandonment",
        ))
    }

    /// Closes loop-owned state after a durable user cancellation.
    ///
    /// This boundary cannot request another external effect. A loop that does
    /// not support cancellation leaves the operation safely blocked.
    ///
    /// # Errors
    ///
    /// A loop error commits no semantic state and leaves cancellation pending.
    fn cancel_operation(
        &self,
        _input: CancellationInput,
    ) -> Result<CancellationTransition, LoopError> {
        Err(LoopError::new(
            "loop plugin does not support operation cancellation",
        ))
    }
}

/// The only state changes a loop plugin may request.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LoopDecision {
    InvokeEffects {
        checkpoint: Checkpoint,
        effects: Vec<EffectRequest>,
    },
    AppendEventsAndContinue {
        checkpoint: Checkpoint,
        events: Vec<NewEvent>,
    },
    /// Appends `events`, which carry `steers`, marks those steers accepted
    /// in the same commit, and continues.
    AcceptSteers {
        checkpoint: Checkpoint,
        events: Vec<NewEvent>,
        steers: Vec<CommandId>,
    },
    WaitForInput {
        checkpoint: Checkpoint,
        events: Vec<NewEvent>,
    },
    Complete {
        checkpoint: Checkpoint,
        events: Vec<NewEvent>,
    },
    Fail {
        checkpoint: Checkpoint,
        events: Vec<NewEvent>,
        reason: String,
    },
}

impl LoopDecision {
    pub(crate) const fn checkpoint(&self) -> &Checkpoint {
        match self {
            Self::InvokeEffects { checkpoint, .. }
            | Self::AppendEventsAndContinue { checkpoint, .. }
            | Self::AcceptSteers { checkpoint, .. }
            | Self::WaitForInput { checkpoint, .. }
            | Self::Complete { checkpoint, .. }
            | Self::Fail { checkpoint, .. } => checkpoint,
        }
    }
}
