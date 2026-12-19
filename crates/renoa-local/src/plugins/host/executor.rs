use std::sync::Arc;

use renoa_agent::{BoxFuture, Tool, ToolCall, ToolError, ToolOutput, ToolSpec, ToolUpdates};
use renoa_agent_loop::AgentToolBinding;
use renoa_kernel::{AgentId, CommandId, EffectRecovery, SessionId};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::HostPlugins;
use crate::host::HostConfig;

#[derive(Clone, Copy)]
enum ExecutionMode {
    Full,
    ReadOnly,
}

fn executor_spec() -> ToolSpec {
    ToolSpec {
        name: crate::capabilities::TOOL_EXECUTE.to_owned(),
        description: "Invoke one enabled plugin tool. Copy the exact reference and full input_schema from plugin_search, and pass a matching arguments object. If input_schema was absent, first request plugin_search with references alone. Stale references require a new search.".to_owned(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "reference": {"type": "string"},
                "arguments": {"type": "object"}
            },
            "required": ["reference", "arguments"],
            "additionalProperties": false
        }),
    }
}

pub(crate) fn binding(
    plugins: Arc<HostPlugins>,
    mcp: &AgentToolBinding,
) -> Result<AgentToolBinding, ToolError> {
    let revision = format!(
        "renoa-plugin-executor-v1/{}/{}",
        plugins.revision()?,
        mcp.revision()
    );
    Ok(AgentToolBinding::new(
        revision,
        Arc::new(Execute {
            plugins,
            mcp: mcp.tool(),
            spec: executor_spec(),
            mode: ExecutionMode::Full,
        }),
        EffectRecovery::NeverReplay,
    ))
}

/// Read-only unified executor for Host-evaluated Code Mode automation checks:
/// dispatches `host:*` references to read-only compiled Host tools and all
/// other references to the read-only MCP executor.
pub(crate) fn read_only(plugins: Arc<HostPlugins>, mcp: Arc<dyn Tool>) -> Arc<dyn Tool> {
    Arc::new(Execute {
        plugins,
        mcp,
        spec: executor_spec(),
        mode: ExecutionMode::ReadOnly,
    })
}

/// Assembles the read-only unified Host + MCP executor for one automation check.
pub(crate) fn read_only_for_check(
    host: &Arc<HostConfig>,
    agent: AgentId,
    session: SessionId,
    command: Option<CommandId>,
) -> Result<Arc<dyn Tool>, ToolError> {
    let plugins = Arc::new(HostPlugins::read_only_for_check(
        host, agent, session, command,
    )?);
    let mcp = crate::mcp::read_only_execute_tool(
        agent,
        host.mcp_catalog.clone(),
        host.mcp_adapter.clone(),
        host.mcp_authorizations.clone(),
        session,
        command,
    );
    Ok(read_only(plugins, mcp))
}

struct Execute {
    plugins: Arc<HostPlugins>,
    mcp: Arc<dyn Tool>,
    spec: ToolSpec,
    mode: ExecutionMode,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    reference: String,
    arguments: Value,
}
impl Tool for Execute {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn execute(
        &self,
        call: ToolCall,
        cancellation: CancellationToken,
        updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            if call.name != self.spec.name {
                return Err(ToolError::invalid_input("wrong plugin executor binding"));
            }
            let input: Input = serde_json::from_value(call.arguments.clone())
                .map_err(|error| ToolError::invalid_input(error.to_string()))?;
            if !input.arguments.is_object() {
                return Err(ToolError::invalid_input(
                    "plugin arguments must be an object",
                ));
            }
            if cancellation.is_cancelled() {
                return Err(ToolError::cancelled(
                    "plugin call cancelled before execution",
                    false,
                ));
            }
            if input.reference.starts_with("host:") {
                let tool = match self.mode {
                    ExecutionMode::Full => self.plugins.resolve(&input.reference)?,
                    ExecutionMode::ReadOnly => self.plugins.resolve_read_only(&input.reference)?,
                };
                tool.execute(
                    ToolCall {
                        name: tool.spec().name.clone(),
                        arguments: input.arguments,
                        ..call
                    },
                    cancellation,
                    updates,
                )
                .await
            } else {
                self.mcp.execute(call, cancellation, updates).await
            }
        })
    }
}
