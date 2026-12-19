use std::num::NonZeroU64;

use renoa_agent::{Message, ModelRequest, ToolSpec};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{ContextInput, ContextProjector, ContextStrategyError};

#[cfg(test)]
mod automatic_tests;
mod byte_budget;
mod format;
mod planning;
mod strategy;
#[cfg(test)]
mod tests;
mod validation;

pub use byte_budget::RequestByteBudget;
pub use strategy::CompactingContextStrategy;

const CHECKPOINT_PREFIX: &str = "[CONTEXT CHECKPOINT]\n";
const CHECKPOINT_SUFFIX: &str = "\n[END CONTEXT CHECKPOINT]";

/// Validated token and optional request-byte limits used by pure compaction planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionLimits {
    dispatch_limit: NonZeroU64,
    automatic_compaction: NonZeroU64,
    target_input: NonZeroU64,
    tail_budget: NonZeroU64,
    max_summary: NonZeroU64,
    byte_budget: Option<RequestByteBudget>,
}

impl CompactionLimits {
    /// Creates limits with provider headroom and a lower post-compaction target.
    ///
    /// # Errors
    ///
    /// Rejects a reserve that consumes the context window, a target that
    /// reaches the dispatch limit, or a summary budget that consumes the
    /// target.
    pub fn new(
        context_window_tokens: NonZeroU64,
        reserved_tokens: u64,
        target_input_tokens: NonZeroU64,
        max_summary_tokens: NonZeroU64,
    ) -> Result<Self, CompactionLimitsError> {
        let dispatch_limit_tokens = context_window_tokens
            .get()
            .checked_sub(reserved_tokens)
            .and_then(NonZeroU64::new)
            .ok_or(CompactionLimitsError::ReservedTokensExhaustWindow {
                context_window_tokens: context_window_tokens.get(),
                reserved_tokens,
            })?;
        if target_input_tokens >= dispatch_limit_tokens {
            return Err(CompactionLimitsError::TargetNotBelowDispatchLimit {
                target_input_tokens: target_input_tokens.get(),
                dispatch_limit_tokens: dispatch_limit_tokens.get(),
            });
        }
        let tail_budget_tokens = target_input_tokens
            .get()
            .checked_sub(max_summary_tokens.get())
            .and_then(NonZeroU64::new)
            .ok_or(CompactionLimitsError::SummaryNotBelowTarget {
                max_summary_tokens: max_summary_tokens.get(),
                target_input_tokens: target_input_tokens.get(),
            })?;
        Ok(Self {
            dispatch_limit: dispatch_limit_tokens,
            automatic_compaction: dispatch_limit_tokens,
            target_input: target_input_tokens,
            tail_budget: tail_budget_tokens,
            max_summary: max_summary_tokens,
            byte_budget: None,
        })
    }

    /// Also triggers automatic compaction and trims retained tails based on
    /// serialized model-visible JSON request byte size.
    ///
    /// # Errors
    ///
    /// Rejects an automatic byte trigger above `dispatch_limit_bytes` or a
    /// retained-tail byte budget that is not strictly below the automatic
    /// byte trigger.
    pub fn with_request_byte_budget(
        mut self,
        dispatch_limit_bytes: NonZeroU64,
        automatic_compaction_bytes: NonZeroU64,
        tail_budget_bytes: NonZeroU64,
    ) -> Result<Self, CompactionLimitsError> {
        if automatic_compaction_bytes > dispatch_limit_bytes {
            return Err(CompactionLimitsError::AutomaticBytesAboveDispatchLimit {
                automatic_compaction_bytes: automatic_compaction_bytes.get(),
                dispatch_limit_bytes: dispatch_limit_bytes.get(),
            });
        }
        if tail_budget_bytes >= automatic_compaction_bytes {
            return Err(
                CompactionLimitsError::TailBytesNotBelowAutomaticCompaction {
                    tail_budget_bytes: tail_budget_bytes.get(),
                    automatic_compaction_bytes: automatic_compaction_bytes.get(),
                },
            );
        }
        self.byte_budget = Some(RequestByteBudget::new(
            dispatch_limit_bytes,
            automatic_compaction_bytes,
            tail_budget_bytes,
        ));
        Ok(self)
    }

    /// Starts automatic compaction before the provider's hard dispatch limit.
    ///
    /// # Errors
    ///
    /// Rejects a trigger above the dispatch limit or at/below the
    /// post-compaction target, which would either be ineffective or compact
    /// again immediately.
    pub fn with_automatic_compaction_input_tokens(
        mut self,
        automatic_compaction_input_tokens: NonZeroU64,
    ) -> Result<Self, CompactionLimitsError> {
        if automatic_compaction_input_tokens > self.dispatch_limit {
            return Err(
                CompactionLimitsError::AutomaticCompactionAboveDispatchLimit {
                    automatic_compaction_input_tokens: automatic_compaction_input_tokens.get(),
                    dispatch_limit_tokens: self.dispatch_limit.get(),
                },
            );
        }
        if self.target_input >= automatic_compaction_input_tokens {
            return Err(CompactionLimitsError::TargetNotBelowAutomaticCompaction {
                target_input_tokens: self.target_input.get(),
                automatic_compaction_input_tokens: automatic_compaction_input_tokens.get(),
            });
        }
        self.automatic_compaction = automatic_compaction_input_tokens;
        Ok(self)
    }

    /// Returns the largest request that may be sent to the provider.
    #[must_use]
    pub const fn dispatch_limit_tokens(self) -> NonZeroU64 {
        self.dispatch_limit
    }

    /// Returns the exact input estimate that starts automatic compaction.
    #[must_use]
    pub const fn automatic_compaction_input_tokens(self) -> NonZeroU64 {
        self.automatic_compaction
    }

    const fn tail_budget_tokens(self) -> NonZeroU64 {
        self.tail_budget
    }

    const fn max_summary_tokens(self) -> NonZeroU64 {
        self.max_summary
    }

    /// Returns the optional serialized request byte budget.
    #[must_use]
    pub const fn request_byte_budget(self) -> Option<RequestByteBudget> {
        self.byte_budget
    }
}

/// A previously activated summary and the last durable message it covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionCheckpoint<'a> {
    covered_through_sequence: u64,
    summary: &'a str,
}

impl<'a> CompactionCheckpoint<'a> {
    /// Identifies one activated summary by its claimed durable boundary.
    ///
    /// The planner validates the summary and resolves the boundary against its
    /// [`ContextInput`], because neither invariant can be established here.
    #[must_use]
    pub const fn new(covered_through_sequence: u64, summary: &'a str) -> Self {
        Self {
            covered_through_sequence,
            summary,
        }
    }

    /// Returns the last durable message represented by this checkpoint.
    #[must_use]
    pub const fn covered_through_sequence(self) -> u64 {
        self.covered_through_sequence
    }

    /// Returns the activated portable summary.
    #[must_use]
    pub const fn summary(self) -> &'a str {
        self.summary
    }
}

/// A pure, deterministic summary request and the durable prefix it covers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactionPlan {
    summary_request: ModelRequest,
    covered_through_sequence: u64,
}

impl CompactionPlan {
    /// Creates a typed plan for a custom context strategy.
    ///
    /// The loop additionally validates the covered boundary against the exact
    /// durable transcript before persisting this request.
    ///
    /// # Errors
    ///
    /// Rejects an empty summary input or a summary request that advertises
    /// tools.
    pub fn new(
        summary_request: ModelRequest,
        covered_through_sequence: u64,
    ) -> Result<Self, CompactionPlanningError> {
        let plan = Self {
            summary_request,
            covered_through_sequence,
        };
        validate_plan_shape(&plan)?;
        Ok(plan)
    }

    /// Returns the provider-neutral request that must be persisted before use.
    #[must_use]
    pub const fn summary_request(&self) -> &ModelRequest {
        &self.summary_request
    }

    /// Returns the last durable message included in the summary request.
    #[must_use]
    pub const fn covered_through_sequence(&self) -> u64 {
        self.covered_through_sequence
    }
}

/// The researched bounded planner used by Renoa's durable-summary strategy.
#[derive(Debug, Clone, Copy)]
pub struct CompactionPlanner {
    limits: CompactionLimits,
}

impl CompactionPlanner {
    /// Creates a planner with one validated, revision-frozen limit set.
    #[must_use]
    pub const fn new(limits: CompactionLimits) -> Self {
        Self { limits }
    }

    /// Selects the least-destructive safe prefix whose retained tail fits the
    /// target. If none fits, it returns the largest prefix whose summary input
    /// can still be dispatched, allowing the caller to make bounded progress.
    ///
    /// Call this only after the current model request has exceeded the dispatch
    /// limit or the provider has rejected it for context capacity. `Ok(None)`
    /// means no safe prefix can produce a dispatchable summary request.
    ///
    /// # Errors
    ///
    /// Rejects malformed tool groups, an invalid active user anchor, invalid
    /// checkpoint data, or a summary-request encoding failure.
    pub fn plan(
        &self,
        context: &ContextInput,
        checkpoint: Option<CompactionCheckpoint<'_>>,
        system_prompt: &str,
        tools: &[ToolSpec],
        sizer: &dyn ContextSizer,
    ) -> Result<Option<CompactionPlan>, CompactionPlanningError> {
        planning::select_plan(
            context,
            self.limits,
            planning::PlanRequest {
                checkpoint,
                system_prompt,
                tools,
                sizer,
                projector: None,
                exclude_trailing_tool_group: false,
            },
        )
    }

    pub(crate) fn plan_projected(
        &self,
        context: &ContextInput,
        sizer: &dyn ContextSizer,
        projector: &dyn ContextProjector,
        exclude_trailing_tool_group: bool,
    ) -> Result<Option<CompactionPlan>, CompactionPlanningError> {
        planning::select_plan(
            context,
            self.limits,
            planning::PlanRequest {
                checkpoint: context.active_checkpoint(),
                system_prompt: context.system_prompt(),
                tools: context.tools(),
                sizer,
                projector: Some(projector),
                exclude_trailing_tool_group,
            },
        )
    }

    pub(crate) fn plan_explicit(
        &self,
        context: &ContextInput,
        checkpoint: Option<CompactionCheckpoint<'_>>,
        sizer: &dyn ContextSizer,
    ) -> Result<Option<CompactionPlan>, CompactionPlanningError> {
        planning::select_explicit_plan(context, checkpoint, self.limits, sizer)
    }
}

/// Precomputed safe compaction cut sequences captured from one [`ContextInput`]
/// before moving it into [`crate::ContextStrategy::prepare`], avoiding a second
/// full journal decode when compaction triggers.
pub(crate) struct SafeCuts {
    active_checkpoint_through: Option<u64>,
    cuts: Result<Vec<u64>, CompactionPlanningError>,
}

impl SafeCuts {
    pub(crate) fn capture(context: &ContextInput) -> Self {
        Self {
            active_checkpoint_through: context
                .active_checkpoint()
                .map(CompactionCheckpoint::covered_through_sequence),
            cuts: planning::safe_cut_sequences(context),
        }
    }

    pub(crate) fn validate_plan(
        self,
        plan: &CompactionPlan,
    ) -> Result<(), CompactionPlanningError> {
        validate_plan_shape(plan)?;
        if self
            .active_checkpoint_through
            .is_some_and(|covered| covered >= plan.covered_through_sequence)
        {
            return Err(CompactionPlanningError::InvalidPlan(
                "covered boundary does not advance the active checkpoint".to_owned(),
            ));
        }
        let cuts = self.cuts?;
        planning::validate_cut_membership(&cuts, plan.covered_through_sequence)
    }
}

pub(crate) fn validate_plan(
    context: &ContextInput,
    plan: &CompactionPlan,
) -> Result<(), CompactionPlanningError> {
    validate_plan_shape(plan)?;
    if context.active_checkpoint().is_some_and(|checkpoint| {
        checkpoint.covered_through_sequence() >= plan.covered_through_sequence
    }) {
        return Err(CompactionPlanningError::InvalidPlan(
            "covered boundary does not advance the active checkpoint".to_owned(),
        ));
    }
    planning::validate_boundary(context, plan.covered_through_sequence)
}

pub(crate) fn validate_explicit_plan(
    context: &ContextInput,
    plan: &CompactionPlan,
) -> Result<(), CompactionPlanningError> {
    validate_plan_shape(plan)?;
    if context.active_checkpoint().is_some_and(|checkpoint| {
        checkpoint.covered_through_sequence() >= plan.covered_through_sequence
    }) {
        return Err(CompactionPlanningError::InvalidPlan(
            "covered boundary does not advance the active checkpoint".to_owned(),
        ));
    }
    planning::validate_explicit_boundary(context, plan.covered_through_sequence)
}

fn validate_plan_shape(plan: &CompactionPlan) -> Result<(), CompactionPlanningError> {
    if plan.summary_request.messages.is_empty() {
        return Err(CompactionPlanningError::InvalidPlan(
            "summary request has no model input".to_owned(),
        ));
    }
    if !plan.summary_request.tools.is_empty() {
        return Err(CompactionPlanningError::InvalidPlan(
            "summary request advertises tools".to_owned(),
        ));
    }
    Ok(())
}

/// Deterministic model-aware sizing for one provider-neutral request.
///
/// Estimates must not decrease when a request is extended without removing
/// existing content. The planner relies on that monotonicity for logarithmic
/// cut selection. Implementations should overestimate when exact provider
/// tokenization is unavailable.
pub trait ContextSizer: Send + Sync {
    /// Estimates provider input tokens for the exact request supplied.
    fn estimate_input_tokens(&self, request: &ModelRequest) -> u64;
}

fn checkpoint_message(summary: &str) -> Message {
    Message::user_text(format!("{CHECKPOINT_PREFIX}{summary}{CHECKPOINT_SUFFIX}"))
}

/// Invalid ordering among compaction token or request-byte limits.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum CompactionLimitsError {
    #[error(
        "reserved tokens ({reserved_tokens}) consume the context window ({context_window_tokens})"
    )]
    ReservedTokensExhaustWindow {
        context_window_tokens: u64,
        reserved_tokens: u64,
    },
    #[error(
        "post-compaction target ({target_input_tokens}) must be below the dispatch limit ({dispatch_limit_tokens})"
    )]
    TargetNotBelowDispatchLimit {
        target_input_tokens: u64,
        dispatch_limit_tokens: u64,
    },
    #[error(
        "checkpoint summary limit ({max_summary_tokens}) must be below the post-compaction target ({target_input_tokens})"
    )]
    SummaryNotBelowTarget {
        max_summary_tokens: u64,
        target_input_tokens: u64,
    },
    #[error(
        "automatic compaction trigger ({automatic_compaction_input_tokens}) must not exceed the dispatch limit ({dispatch_limit_tokens})"
    )]
    AutomaticCompactionAboveDispatchLimit {
        automatic_compaction_input_tokens: u64,
        dispatch_limit_tokens: u64,
    },
    #[error(
        "post-compaction target ({target_input_tokens}) must be below the automatic compaction trigger ({automatic_compaction_input_tokens})"
    )]
    TargetNotBelowAutomaticCompaction {
        target_input_tokens: u64,
        automatic_compaction_input_tokens: u64,
    },
    #[error(
        "automatic compaction byte trigger ({automatic_compaction_bytes}) must not exceed the dispatch byte limit ({dispatch_limit_bytes})"
    )]
    AutomaticBytesAboveDispatchLimit {
        automatic_compaction_bytes: u64,
        dispatch_limit_bytes: u64,
    },
    #[error(
        "retained-tail byte budget ({tail_budget_bytes}) must be below the automatic compaction byte trigger ({automatic_compaction_bytes})"
    )]
    TailBytesNotBelowAutomaticCompaction {
        tail_budget_bytes: u64,
        automatic_compaction_bytes: u64,
    },
}

/// A pure compaction plan could not be derived safely.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CompactionPlanningError {
    #[error("context history is invalid: {0}")]
    InvalidHistory(String),
    #[error("active operation has no durable user message")]
    MissingActiveUser,
    #[error("active operation does not start with a user message")]
    InvalidActiveUser,
    #[error("active context checkpoint is invalid: {0}")]
    InvalidCheckpoint(String),
    #[error("compaction plan is invalid: {0}")]
    InvalidPlan(String),
    #[error("context projection failed: {0}")]
    Projection(#[source] ContextStrategyError),
    #[error("compaction request encoding failed: {0}")]
    RequestEncoding(#[source] serde_json::Error),
}
