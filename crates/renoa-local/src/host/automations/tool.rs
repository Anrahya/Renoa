use super::{AutomationMutation, AutomationSpec, LocalHost};
use crate::{capabilities, host::HostConfig};
use renoa_agent::{BoxFuture, Tool, ToolCall, ToolError, ToolOutput, ToolSpec, ToolUpdates};
use renoa_agent_loop::AgentToolBinding;
use renoa_kernel::{AgentId, CommandId, EffectRecovery, SessionId};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) fn binding(
    host: Arc<HostConfig>,
    actor: AgentId,
    session: SessionId,
    command: Option<CommandId>,
) -> AgentToolBinding {
    AgentToolBinding::new("renoa-automation-manage-v12",Arc::new(Manage{host:LocalHost{config:host},actor,session,command,spec:ToolSpec{
        name:capabilities::AUTOMATION_MANAGE.to_owned(),
        description:"Manage Host-owned scheduled tasks. List first for compact automation summaries and current_agent. Use get to read the full standing task (and live check_status for checked automations) before editing. An agent manages its own automations; managing another agent's automations needs the enabled renoa.agents plugin. Create one when the user asks for scheduled work or an event watch. To check back on something later in this conversation, use follow_up instead; use a kind=once automation for yourself when it must run at an exact date. Write its prompt as an instruction to your future self: what to do, why, and the facts you will need. Create repeating schedules only when the user asks. Optional check attaches a sandboxed 0-token Code Mode Python script (up to 8192 bytes) evaluated on the Host before waking the agent: injected globals are state (persisted dict, starts {}), now_ms, last_checked_ms, and last_triggered_ms; scripts may call await plugin(reference, arguments) on enabled Host or MCP tools marked read_only=true in plugin_search (max 4 waves / 8 calls, 15s deadline). Return False/None or {\"wake\": False, \"state\"?: {...}} to sleep without waking the agent, or True / {\"wake\": True, \"context\"?: ..., \"state\"?: {...}} to wake with bounded context framed as untrusted data. Set check.disarm_on_trigger=true for a one-shot watch, or check.cooldown_seconds (0..86400) to suppress duplicate wakes while checks keep running and updating state. Checked schedules support kind=interval with every_seconds (5..3600) and optional until auto-disarm cutoff, or kind=cron as frequent as 1 minute apart; unconditional cron schedules must be at least 5 minutes apart. Three consecutive check errors (including invalid or stale tool references) auto-pause the watch and record a failed run. Update the existing automation using its exact revision and full spec; enabled=false pauses future occurrences (changing check.script resets state). To remove an automation, use delete with its id and exact expected_revision. Deletion removes it from automation listings and prevents future scheduling or manual runs; any already-admitted run finishes, then the automation's results are deleted too. Delete only when requested, or when a follow-up you created for yourself is no longer needed. run_now queues one manual occurrence; for a one-time schedule it also disarms the future run. Explicit run_now can run a disabled task again. One-time schedules use kind=once with at set to an absolute future timestamp including a UTC offset or Z. They disarm atomically when queued, retain their result/history, and catch up once after downtime. To re-arm a consumed task, update it with a new future date and enabled=true. Repeating schedules use kind=cron with a 5-field expression and the IANA timezone its times are in, or kind=interval with every_seconds (requires check). No overlapping occurrences; downtime coalesces missed times into one run, an unconditional cron run more than half the gap to its next run late is skipped instead (automation_results shows why), and each run starts with a line naming the automation, its due time, and how late it started. Each run is sent as a message into the conversation where the agent created the automation for itself, so the result appears there and that conversation remembers it; an automation created for another agent, or outside a conversation, runs in a conversation of its own. Files must be written by an available tool to persist artifacts. Do not claim a schedule exists before this tool succeeds; if it fails, tell the user you could not set it.".to_owned(),
        input_schema:input_schema()
    }}),EffectRecovery::SafeToReplay)
}

pub(super) fn input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": ["list", "get", "create", "update", "run_now", "delete"],
                "description": "list: optional agent_id and cursor. get or run_now: id. create: spec. update: id, expected_revision, and spec. delete: id and expected_revision. Pass only fields for the selected action."
            },
            "agent_id": {"type": "string", "format": "uuid"},
            "cursor": {"type": "string", "format": "uuid"},
            "id": {"type": "string", "format": "uuid"},
            "expected_revision": {"type": "integer", "minimum": 1},
            "spec": {
                "type": "object",
                "properties": {
                    "agent_id": {"type": "string", "format": "uuid"},
                    "name": {"type": "string", "minLength": 1, "maxLength": 512},
                    "prompt": {"type": "string", "minLength": 1, "maxLength": 32768},
                    "enabled": {"type": "boolean"},
                    "schedule": {
                        "type": "object",
                        "description": "kind=once: pass at. kind=cron: pass expression and timezone. kind=interval (checked watches only): pass every_seconds (5..3600) and optional until. Pass only fields for that kind.",
                        "properties": {
                            "kind": {"type": "string", "enum": ["once", "cron", "interval"]},
                            "at": {"type": "string", "format": "date-time", "maxLength": 128, "description": "Future timestamp with a UTC offset or Z, e.g. 2026-10-01T09:00:00+05:30"},
                            "expression": {"type": "string", "maxLength": 128, "description": "minute hour day-of-month month weekday. Examples: \"0 9 * * *\" daily at 09:00; \"30 9 * * 1-5\" weekdays at 09:30; \"*/15 * * * *\" every 15 minutes; \"0 */6 * * *\" every 6 hours; \"* * * * *\" every minute (requires check)"},
                            "timezone": {"type": "string", "description": "IANA timezone the expression's times are in, e.g. Asia/Kolkata or Asia/Seoul"},
                            "every_seconds": {"type": "integer", "minimum": 5, "maximum": 3600, "description": "Seconds between check evaluations (5..3600). Requires check."},
                            "until": {"type": "string", "format": "date-time", "maxLength": 128, "description": "Optional auto-disarm cutoff timestamp with a UTC offset or Z, e.g. 2026-10-01T11:00:00+05:30"}
                        },
                        "required": ["kind"],
                        "additionalProperties": false
                    },
                    "check": {
                        "type": "object",
                        "description": "Optional 0-token Code Mode gate evaluated on the Host before waking the agent. Uses globals state, now_ms, last_checked_ms, last_triggered_ms and read-only host:* or mcp:* plugin(reference, arguments) calls.",
                        "properties": {
                            "script": {"type": "string", "minLength": 1, "maxLength": 8192},
                            "disarm_on_trigger": {"type": "boolean", "description": "When true, automatically disables the automation once the check triggers a wake."},
                            "cooldown_seconds": {"type": "integer", "minimum": 0, "maximum": 86400, "description": "Minimum seconds between wakes (0..86400). Checks still run and update state during cooldown; duplicate wakes are suppressed."}
                        },
                        "required": ["script"],
                        "additionalProperties": false
                    }
                },
                "required": ["agent_id", "name", "prompt", "schedule", "enabled"],
                "additionalProperties": false
            }
        },
        "required": ["action"],
        "additionalProperties": false
    })
}
struct Manage {
    host: LocalHost,
    actor: AgentId,
    session: SessionId,
    command: Option<CommandId>,
    spec: ToolSpec,
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Input {
    List {
        agent_id: Option<AgentId>,
        cursor: Option<Uuid>,
    },
    Get {
        id: Uuid,
    },
    Create {
        spec: AutomationSpec,
    },
    Update {
        id: Uuid,
        expected_revision: i64,
        spec: AutomationSpec,
    },
    RunNow {
        id: Uuid,
    },
    Delete {
        id: Uuid,
        expected_revision: i64,
    },
}

impl Tool for Manage {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn execute(
        &self,
        call: ToolCall,
        cancellation: CancellationToken,
        _: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(ToolError::cancelled(
                    "automation management cancelled",
                    false,
                ));
            }
            if call.name != capabilities::AUTOMATION_MANAGE {
                return Err(ToolError::invalid_input("wrong automation tool binding"));
            }
            let input: Input = serde_json::from_value(call.arguments)
                .map_err(|e| ToolError::invalid_input(e.to_string()))?;
            let actor = self.actor;
            let result = match input {
                Input::List { agent_id, cursor } => {
                    self.execute_list(actor, agent_id.unwrap_or(actor), cursor)
                        .await?
                }
                Input::Get { id } => {
                    let (automation, check_status) = self
                        .host
                        .automation_with_check_status(actor, id)
                        .await
                        .map_err(|e| ToolError::invalid_input(e.to_string()))?;
                    if let Some(check_status) = check_status {
                        json!({"automation": automation, "check_status": check_status})
                    } else {
                        json!({"automation": automation})
                    }
                }
                other => {
                    self.execute_mutation(actor, &call.id, other, cancellation)
                        .await?
                }
            };
            Ok(ToolOutput {
                content: vec![renoa_agent::ContentBlock::text(result.to_string())],
                details: None,
                is_error: false,
                closing: None,
            })
        })
    }
}

impl Manage {
    async fn execute_list(
        &self,
        actor: AgentId,
        target_agent: AgentId,
        cursor: Option<Uuid>,
    ) -> Result<serde_json::Value, ToolError> {
        let records = self
            .host
            .list_automations_with_check_status(actor, target_agent, cursor)
            .await
            .map_err(|e| ToolError::invalid_input(e.to_string()))?;
        let next_cursor = (records.len() == 20)
            .then(|| records.last().map(|(r, _)| r.id))
            .flatten();
        let summaries: Vec<_> = records
            .iter()
            .map(|(r, status)| list_summary_item(r, status.as_ref()))
            .collect();
        Ok(json!({"current_agent": actor, "automations": summaries, "next_cursor": next_cursor}))
    }

    async fn execute_mutation(
        &self,
        actor: AgentId,
        call_id: &str,
        input: Input,
        cancellation: CancellationToken,
    ) -> Result<serde_json::Value, ToolError> {
        let mutation = match input {
            Input::Create { spec } => AutomationMutation::Create { spec },
            Input::Update {
                id,
                expected_revision,
                spec,
            } => AutomationMutation::Update {
                id,
                expected_revision,
                spec,
            },
            Input::RunNow { id } => AutomationMutation::RunNow { id },
            Input::Delete {
                id,
                expected_revision,
            } => AutomationMutation::Delete {
                id,
                expected_revision,
            },
            Input::List { .. } | Input::Get { .. } => {
                return Err(ToolError::invalid_input("invalid mutation"));
            }
        };
        let deleting = matches!(mutation, AutomationMutation::Delete { .. });
        let operation = crate::mcp::oauth_operation_id(self.session, self.command, call_id);
        // Reuse the Host's stable operation identity, independent of model/surface.
        let operation =
            crate::stable_id::stable_id(&format!("renoa.automation.manage.v1:{operation}"));
        let now = crate::TurnObservation::now()
            .map_err(|e| ToolError::invalid_input(e.to_string()))?
            .unix_milliseconds();
        let record = self
            .host
            .manage_automation_from(
                actor,
                Some(self.session),
                operation,
                mutation,
                now,
                cancellation,
            )
            .await
            .map_err(|error| match error {
                crate::LocalHostError::Automation(super::AutomationError::Cancelled) => {
                    ToolError::cancelled("automation management cancelled before commit", false)
                }
                error => ToolError::invalid_input(error.to_string()),
            })?;
        if deleting {
            Ok(json!({"deleted":true,"id":record.id,"revision":record.revision}))
        } else {
            let next_due = jiff::Timestamp::from_millisecond(record.next_due_ms)
                .map_err(|e| ToolError::invalid_input(e.to_string()))?
                .to_string();
            Ok(json!({"automation":record,"next_due":next_due}))
        }
    }
}

fn list_summary_item(
    r: &super::AutomationRecord,
    status: Option<&super::AutomationCheckStatus>,
) -> serde_json::Value {
    let mut item = json!({
        "id": r.id,
        "agent_id": r.spec.agent_id,
        "revision": r.revision,
        "name": r.spec.name,
        "schedule": r.spec.schedule,
        "enabled": r.spec.enabled,
        "next_due_ms": r.next_due_ms,
    });
    if let Some(check) = &r.spec.check {
        let obj = item.as_object_mut().expect("summary object");
        obj.insert("has_check".to_owned(), json!(true));
        obj.insert(
            "disarm_on_trigger".to_owned(),
            json!(check.disarm_on_trigger),
        );
        if check.cooldown_seconds > 0 {
            obj.insert("cooldown_seconds".to_owned(), json!(check.cooldown_seconds));
        }
        if let Some(status) = status {
            if let Some(checked) = status.last_checked_ms {
                obj.insert("last_checked_ms".to_owned(), json!(checked));
            }
            if let Some(error) = &status.last_error {
                obj.insert("last_error".to_owned(), json!(error));
            }
        }
    }
    item
}

#[cfg(test)]
mod input_tests {
    use serde_json::json;
    use uuid::Uuid;

    use super::Input;

    #[test]
    fn action_and_schedule_variants_still_reject_foreign_or_missing_fields() {
        assert!(
            serde_json::from_value::<Input>(json!({"action": "list", "id": Uuid::nil()})).is_err()
        );
        assert!(serde_json::from_value::<Input>(json!({"action": "create"})).is_err());
        assert!(
            serde_json::from_value::<Input>(json!({
                "action": "create",
                "spec": {
                    "agent_id": Uuid::nil(),
                    "name": "Digest",
                    "prompt": "Summarize",
                    "schedule": {"kind": "cron", "expression": "0 9 * * *"},
                    "enabled": true
                }
            }))
            .is_err()
        );
    }
}
