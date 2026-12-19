use std::num::NonZeroU32;

use renoa_agent::ToolSpec;
use renoa_kernel::EffectRecovery;
use serde::Serialize;

use super::{AgentLoopBuildError, AgentLoopConfig, ToolConcurrency};
use crate::format::sha256_hex;

#[derive(Serialize)]
struct DigestConfiguration<'a> {
    system_prompt: &'a str,
    max_model_turns: Option<NonZeroU32>,
    max_tool_calls_per_turn: u32,
    context_revision: &'a str,
    model_recovery: EffectRecovery,
    tools: &'a [DigestTool],
    code_mode: Option<&'a DigestCodeMode>,
}

#[derive(Serialize)]
pub(super) struct DigestTool {
    pub(super) revision: String,
    pub(super) spec: ToolSpec,
    pub(super) recovery: EffectRecovery,
    pub(super) concurrency: ToolConcurrency,
}

#[derive(Serialize)]
pub(super) struct DigestCodeMode {
    pub(super) revision: String,
    pub(super) spec: ToolSpec,
    pub(super) nested_revision: String,
    pub(super) nested_spec: ToolSpec,
    pub(super) nested_recovery: EffectRecovery,
}

pub(super) fn digest_configuration(
    config: &AgentLoopConfig,
    context_revision: &str,
    model_recovery: EffectRecovery,
    tools: &[DigestTool],
    code_mode: Option<&DigestCodeMode>,
) -> Result<String, AgentLoopBuildError> {
    let encoded = serde_json::to_vec(&DigestConfiguration {
        system_prompt: &config.system_prompt,
        max_model_turns: config.max_model_turns,
        max_tool_calls_per_turn: config.max_tool_calls_per_turn.get(),
        context_revision,
        model_recovery,
        tools,
        code_mode,
    })
    .map_err(AgentLoopBuildError::ConfigurationEncoding)?;
    Ok(sha256_hex(&encoded))
}
