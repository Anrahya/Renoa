//! Provider-neutral model/tool behavior for the durable Renoa kernel.

mod adapters;
mod code_mode;
mod compaction;
mod configuration;
mod context;
mod decision;
mod format;
mod pending_tools;
mod quiet;
mod turn_context;
mod turn_timing;

pub use code_mode::{
    CodeCallOutcome, CodePluginCall, CodeStep, CodeStepOutput, CodeStepRequest,
    MAX_CODE_CALLS_PER_WAVE, MAX_CODE_PLUGIN_ARGUMENT_BYTES, MAX_CODE_PLUGIN_REFERENCE_BYTES,
    MAX_CODE_RESULT_BYTES, MAX_CODE_SNAPSHOT_BYTES, MAX_CODE_WAVE_RESULTS_BYTES,
    spec as code_mode_spec,
};
pub use compaction::{
    CompactingContextStrategy, CompactionCheckpoint, CompactionLimits, CompactionLimitsError,
    CompactionPlan, CompactionPlanner, CompactionPlanningError, ContextSizer, RequestByteBudget,
};
pub use configuration::{
    AgentLoopBuildError, AgentLoopConfig, AgentToolBinding, CodeModeBinding, ContextBinding,
    ModelBinding, ToolConcurrency, build_runtime, build_runtime_with_code_mode,
    build_runtime_with_code_mode_and_events, build_runtime_with_events,
};
pub use context::{
    CompactionValidationError, ContextEntry, ContextEventScope, ContextInput, ContextPreparation,
    ContextProjector, ContextStrategy, ContextStrategyError, ExplicitCompactionPreparation,
    FullHistoryStrategy,
};
pub use format::{
    AgentCommand, COMPACTION_RESULT_EVENT_KIND, CONTEXT_CHECKPOINT_EVENT_KIND, CompactionResult,
    MESSAGE_EVENT_KIND, RECEIPTED_EVENT_KIND, TURN_CONTEXT_EVENT_KIND, TURN_TIMING_EVENT_KIND,
};
pub use turn_context::{ContextContribution, TurnContext, TurnContextError};
mod usage;
pub use usage::recorded_token_usage;
