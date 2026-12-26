use std::{num::NonZeroU32, sync::Arc};

use renoa_agent::{Message, ModelRequest, ModelResponse};

use super::{
    CompactionLimits, CompactionPlanner, ContextSizer, byte_budget::request_visible_json_bytes,
    checkpoint_message, validation,
};
use crate::context::{
    CompactionValidationError, ContextEventScope, ContextInput, ContextPreparation,
    ContextProjector, ContextStrategy, ContextStrategyError, ExplicitCompactionPreparation,
};

/// Renoa's researched portable-summary context strategy.
///
/// This is an ordinary replaceable loop component. It performs no external
/// work: it sizes exact candidate requests, projects an activated checkpoint,
/// and returns a summary plan for the loop to execute through the kernel.
pub struct CompactingContextStrategy {
    planner: CompactionPlanner,
    max_attempts: NonZeroU32,
    sizer: Arc<dyn ContextSizer>,
    projector: Arc<dyn ContextProjector>,
}

struct UnchangedMessages;

impl ContextProjector for UnchangedMessages {
    fn project(&self, messages: Vec<Message>) -> Result<Vec<Message>, ContextStrategyError> {
        Ok(messages)
    }
}

impl CompactingContextStrategy {
    /// Binds validated context limits, a bounded summary-attempt count, and a
    /// deterministic model-aware request sizer.
    #[must_use]
    pub fn new(
        limits: CompactionLimits,
        max_attempts: NonZeroU32,
        sizer: Arc<dyn ContextSizer>,
    ) -> Self {
        Self::with_projector(limits, max_attempts, sizer, Arc::new(UnchangedMessages))
    }

    /// Binds the compactor to a replaceable deterministic message projector.
    ///
    /// The projector runs before every normal and retained-tail size estimate,
    /// making the estimate describe the exact message set that would be sent.
    #[must_use]
    pub fn with_projector(
        limits: CompactionLimits,
        max_attempts: NonZeroU32,
        sizer: Arc<dyn ContextSizer>,
        projector: Arc<dyn ContextProjector>,
    ) -> Self {
        Self {
            planner: CompactionPlanner::new(limits),
            max_attempts,
            sizer,
            projector,
        }
    }

    fn projected_messages(input: &ContextInput) -> Result<Vec<Message>, ContextStrategyError> {
        let Some(checkpoint) = input.active_checkpoint() else {
            return Ok(input.messages().to_vec());
        };
        let anchor = input
            .entries()
            .find(|entry| entry.operation_id() == input.active_operation_id())
            .ok_or_else(|| {
                ContextStrategyError::new("active operation has no durable user message")
            })?;
        if !matches!(anchor.message(), Message::User { .. }) {
            return Err(ContextStrategyError::new(
                "active operation does not start with a user message",
            ));
        }
        let mut messages = vec![checkpoint_message(checkpoint.summary())];
        if anchor.sequence() <= checkpoint.covered_through_sequence() {
            messages.push(anchor.message().clone());
        }
        messages.extend(
            input
                .entries()
                .filter(|entry| entry.sequence() > checkpoint.covered_through_sequence())
                .map(|entry| entry.message().clone()),
        );
        Ok(messages)
    }

    fn projected_idle_messages(
        &self,
        input: &ContextInput,
    ) -> Result<Vec<Message>, ContextStrategyError> {
        let messages = match input.active_checkpoint() {
            None => input.messages().to_vec(),
            Some(checkpoint) => {
                let mut messages = vec![checkpoint_message(checkpoint.summary())];
                messages.extend(
                    input
                        .entries()
                        .filter(|entry| entry.sequence() > checkpoint.covered_through_sequence())
                        .map(|entry| entry.message().clone()),
                );
                messages
            }
        };
        self.projector.project(messages)
    }

    fn estimate_request(&self, input: &ContextInput, messages: Vec<Message>) -> u64 {
        self.sizer.estimate_input_tokens(&ModelRequest {
            system_prompt: input.system_prompt().to_owned(),
            messages,
            tools: input.tools().to_vec(),
        })
    }

    /// Whether compacting at `plan`, which the request does not need to be
    /// dispatched, both keeps the newest tool results in front of the model
    /// and brings what remains under the automatic triggers.
    fn optional_compaction_helps(
        &self,
        input: &ContextInput,
        plan: &super::CompactionPlan,
    ) -> Result<bool, ContextStrategyError> {
        let covered = plan.covered_through_sequence();
        let unanswered_covered = input.entries().next_back().is_some_and(|last| {
            matches!(last.message(), Message::Tool { .. }) && last.sequence() <= covered
        });
        if unanswered_covered {
            return Ok(false);
        }
        let mut retained = Vec::new();
        if let Some(anchor) = input
            .entries()
            .find(|entry| entry.operation_id() == input.active_operation_id())
            .filter(|anchor| anchor.sequence() <= covered)
        {
            retained.push(anchor.message().clone());
        }
        retained.extend(
            input
                .entries()
                .filter(|entry| entry.sequence() > covered)
                .map(|entry| entry.message().clone()),
        );
        let tail = ModelRequest {
            system_prompt: input.system_prompt().to_owned(),
            messages: crate::context::model_visible_messages(self.projector.project(retained)?),
            tools: input.tools().to_vec(),
        };
        let limits = &self.planner.limits;
        let token_trigger = limits.automatic_compaction_input_tokens();
        if token_trigger != limits.dispatch_limit_tokens()
            && self
                .sizer
                .estimate_input_tokens(&tail)
                .saturating_add(limits.max_summary_tokens().get())
                >= token_trigger.get()
        {
            return Ok(false);
        }
        let Some(budget) = limits.request_byte_budget() else {
            return Ok(true);
        };
        if budget.automatic_compaction_bytes() == budget.dispatch_limit_bytes() {
            return Ok(true);
        }
        let tail_bytes = request_visible_json_bytes(&tail).map_err(|error| {
            ContextStrategyError::new(format!("measure request bytes: {error}"))
        })?;
        Ok(tail_bytes < budget.automatic_compaction_bytes().get())
    }

    fn checkpoint_is_current(input: &ContextInput) -> bool {
        let latest = input.entries().next_back().map(|entry| entry.sequence());
        match (latest, input.active_checkpoint()) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(latest), Some(checkpoint)) => checkpoint.covered_through_sequence() >= latest,
        }
    }
}

impl ContextStrategy for CompactingContextStrategy {
    fn event_scope(&self) -> ContextEventScope {
        ContextEventScope::FromLatestCheckpoint
    }

    fn project(&self, input: ContextInput) -> Result<Vec<Message>, ContextStrategyError> {
        self.projector.project(Self::projected_messages(&input)?)
    }

    fn prepare(&self, input: ContextInput) -> Result<ContextPreparation, ContextStrategyError> {
        let messages = crate::context::model_visible_messages(
            self.projector.project(Self::projected_messages(&input)?)?,
        );
        let candidate = ModelRequest {
            system_prompt: input.system_prompt().to_owned(),
            messages,
            tools: input.tools().to_vec(),
        };
        let estimated_input_tokens = self.sizer.estimate_input_tokens(&candidate);
        let dispatch_limit_tokens = self.planner.limits.dispatch_limit_tokens().get();
        let automatic_compaction_input_tokens = self
            .planner
            .limits
            .automatic_compaction_input_tokens()
            .get();
        let below_automatic_trigger = estimated_input_tokens < automatic_compaction_input_tokens
            || automatic_compaction_input_tokens == dispatch_limit_tokens;
        let byte_budget = self.planner.limits.request_byte_budget();
        let candidate_bytes = byte_budget
            .is_some()
            .then(|| request_visible_json_bytes(&candidate))
            .transpose()
            .map_err(|error| {
                ContextStrategyError::new(format!("measure request bytes: {error}"))
            })?;
        let below_byte_trigger = byte_budget
            .zip(candidate_bytes)
            .is_none_or(|(budget, bytes)| {
                bytes < budget.automatic_compaction_bytes().get()
                    || budget.automatic_compaction_bytes() == budget.dispatch_limit_bytes()
            });
        let over_byte_dispatch = byte_budget
            .zip(candidate_bytes)
            .is_some_and(|(budget, bytes)| bytes > budget.dispatch_limit_bytes().get());
        if !input.compaction_required()
            && estimated_input_tokens <= dispatch_limit_tokens
            && below_automatic_trigger
            && below_byte_trigger
            && !over_byte_dispatch
        {
            return Ok(ContextPreparation::Model {
                messages: candidate.messages,
            });
        }
        let dispatchable = !input.compaction_required()
            && estimated_input_tokens <= dispatch_limit_tokens
            && !over_byte_dispatch;
        let plan = self
            .planner
            .plan_projected(
                &input,
                self.sizer.as_ref(),
                self.projector.as_ref(),
                dispatchable,
            )
            .map_err(|error| ContextStrategyError::new(error.to_string()))?;
        // Compaction the request could do without is skipped when it would
        // summarize tool results the model has not answered yet, or would
        // leave a request still over the trigger, and so run again next step.
        let plan = match plan {
            Some(plan) if dispatchable && !self.optional_compaction_helps(&input, &plan)? => None,
            plan => plan,
        };
        Ok(match plan {
            Some(plan) => ContextPreparation::Compact {
                plan,
                max_attempts: self.max_attempts,
            },
            None if dispatchable => ContextPreparation::Model {
                messages: candidate.messages,
            },
            None if over_byte_dispatch && estimated_input_tokens <= dispatch_limit_tokens => {
                ContextPreparation::PayloadLimitExceeded {
                    estimated_bytes: candidate_bytes.unwrap_or(0),
                    dispatch_limit_bytes: byte_budget
                        .map_or(0, |budget| budget.dispatch_limit_bytes().get()),
                }
            }
            None => ContextPreparation::CapacityExceeded {
                estimated_input_tokens,
                dispatch_limit_tokens,
            },
        })
    }

    fn prepare_explicit_compaction(
        &self,
        input: &ContextInput,
    ) -> Result<ExplicitCompactionPreparation, ContextStrategyError> {
        let current = crate::context::model_visible_messages(self.projected_idle_messages(input)?);
        let candidate = ModelRequest {
            system_prompt: input.system_prompt().to_owned(),
            messages: current,
            tools: input.tools().to_vec(),
        };
        let estimated_input_tokens = self.sizer.estimate_input_tokens(&candidate);
        if Self::checkpoint_is_current(input) {
            return Ok(ExplicitCompactionPreparation::UpToDate {
                estimated_input_tokens,
            });
        }
        let byte_budget = self.planner.limits.request_byte_budget();
        let candidate_bytes = byte_budget
            .is_some()
            .then(|| request_visible_json_bytes(&candidate))
            .transpose()
            .map_err(|error| {
                ContextStrategyError::new(format!("measure request bytes: {error}"))
            })?;
        let over_byte_dispatch = byte_budget
            .zip(candidate_bytes)
            .is_some_and(|(budget, bytes)| bytes > budget.dispatch_limit_bytes().get());
        let plan = self
            .planner
            .plan_explicit(input, input.active_checkpoint(), self.sizer.as_ref())
            .map_err(|error| ContextStrategyError::new(error.to_string()))?;
        Ok(match plan {
            Some(plan) => ExplicitCompactionPreparation::Compact {
                plan,
                max_attempts: self.max_attempts,
            },
            None if over_byte_dispatch => ExplicitCompactionPreparation::PayloadLimitExceeded {
                estimated_bytes: candidate_bytes.unwrap_or(0),
                dispatch_limit_bytes: byte_budget
                    .map_or(0, |budget| budget.dispatch_limit_bytes().get()),
            },
            None => ExplicitCompactionPreparation::CapacityExceeded {
                estimated_input_tokens,
                dispatch_limit_tokens: self.planner.limits.dispatch_limit_tokens().get(),
            },
        })
    }

    fn estimate_after_explicit_compaction(
        &self,
        input: &ContextInput,
        plan: &super::CompactionPlan,
        summary: &str,
    ) -> Result<u64, ContextStrategyError> {
        let mut messages = vec![checkpoint_message(summary)];
        messages.extend(
            input
                .entries()
                .filter(|entry| entry.sequence() > plan.covered_through_sequence())
                .map(|entry| entry.message().clone()),
        );
        let messages = crate::context::model_visible_messages(self.projector.project(messages)?);
        Ok(self.estimate_request(input, messages))
    }

    fn validate_compaction(
        &self,
        _plan: &super::CompactionPlan,
        response: &ModelResponse,
    ) -> Result<String, CompactionValidationError> {
        validation::summary(
            response,
            self.planner.limits.max_summary_tokens(),
            self.sizer.as_ref(),
        )
    }

    fn receipt(&self, messages: &[Message]) -> Result<String, ContextStrategyError> {
        self.projector.receipt(messages)
    }
}
