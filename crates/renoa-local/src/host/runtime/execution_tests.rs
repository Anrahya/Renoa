use std::{fs, path::PathBuf, sync::Arc};

use renoa_agent::{AgentEvent, AgentEventSink, BoxFuture, ContentBlock, ToolCall, ToolOutput};
use renoa_agent_loop::AgentToolBinding;
use renoa_kernel::SessionId;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::protocol_bindings;
use crate::plugins::host::HostPluginId;
use crate::speaker::ToolAccess;
use crate::{
    AgentCreateRequest, AgentCreationOrigin, AgentCreator, AgentDocuments, AgentPresetId,
    LocalHost, LocalHostAdapters, LocalModelConfiguration, LocalTurnOutcome, ModelProvider,
    ReasoningLevel, Speaker, TurnObservation,
};

struct Quiet;
impl AgentEventSink for Quiet {
    fn emit(&self, _: AgentEvent) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}
fn host(root: &std::path::Path, worker: Option<&std::path::Path>) -> LocalHost {
    fs::write(root.join("model.mjs"), include_str!("model.mjs")).expect("model");
    fs::write(root.join("auth.sqlite"), "").expect("credential boundary");
    LocalHost::new(
        root.join("home"),
        LocalModelConfiguration::new(
            root.join("model.mjs"),
            vec![ModelProvider::Xai],
            ModelProvider::Xai,
            "fallback",
            root.join("auth.sqlite"),
        ),
        LocalHostAdapters::new(None).with_code_mode_worker(worker),
    )
    .expect("Host")
}
async fn create(host: &LocalHost, request: AgentCreateRequest) -> crate::AgentDefinition {
    host.create_agent(
        AgentCreator::System {
            component: "protocol-fixture".to_owned(),
        },
        AgentCreationOrigin::Provisioning,
        request,
        CancellationToken::new(),
    )
    .await
    .expect("create")
}
async fn invoke(
    bindings: &[AgentToolBinding],
    name: &str,
    id: &str,
    arguments: Value,
) -> Result<ToolOutput, renoa_agent::ToolError> {
    let tool = bindings
        .iter()
        .find(|binding| binding.tool_name() == name)
        .expect("binding")
        .tool();
    let result = renoa_agent::invoke_tool(
        Some(tool.as_ref()),
        ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments,
            namespace: None,
            thought_signature: None,
        },
        CancellationToken::new(),
        None,
    )
    .await
    .expect("known outcome");
    if result.is_error {
        return Err(renoa_agent::ToolError::invalid_input(
            "plugin rejected invocation",
        ));
    }
    Ok(ToolOutput {
        content: result.content,
        details: result.details,
        is_error: false,
        closing: None,
    })
}
fn value(output: &ToolOutput) -> Value {
    let [ContentBlock::Text { text }] = output.content.as_slice() else {
        panic!("JSON result")
    };
    serde_json::from_str(text).expect("JSON")
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one real protocol scenario follows discovery, creation receipt replay, grant isolation, and live disabling"
)]
async fn discovered_host_plugins_create_children_without_changing_the_callers_machine_grants() {
    let directory = tempfile::tempdir().expect("fixture");
    let host = host(directory.path(), None);
    let parent = create(
        &host,
        AgentCreateRequest::new(Uuid::new_v4(), "Parent", "Manage agents."),
    )
    .await;
    let definition = host.resolve_definition(parent.id).await.expect("resolve");
    let workspace = host.agent_workspace(parent.id).await.expect("workspace");
    let bindings = protocol_bindings(
        &host.config,
        &definition,
        &workspace,
        SessionId::from_uuid(Uuid::new_v4()),
        None,
        ToolAccess::Granted,
        Vec::new(),
    )
    .expect("protocol");
    assert_eq!(
        bindings
            .iter()
            .map(AgentToolBinding::tool_name)
            .collect::<Vec<_>>(),
        [
            "plugin_search",
            "plugin_manage",
            "tool_execute",
            "follow_up",
            "ask_owner",
            "notify_owner",
            "set_today",
            "share_file",
            "stop_sharing",
            "library"
        ]
    );
    let browse = value(
        &invoke(&bindings, "plugin_search", "browse", json!({"query":"*"}))
            .await
            .expect("browse"),
    );
    assert_eq!(browse["total"], HostPluginId::ALL.len());
    assert!(
        browse["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|card| card.get("input_schema").is_none())
    );
    let nested = value(
        &invoke(
            &bindings,
            "plugin_search",
            "inspect",
            json!({"plugin":"renoa.agents"}),
        )
        .await
        .expect("inspect"),
    );
    let reference = nested["items"][0]["reference"].as_str().expect("reference");
    assert!(nested["items"][0].get("input_schema").is_none());
    let exact = value(
        &invoke(
            &bindings,
            "plugin_search",
            "schema",
            json!({"references":[reference]}),
        )
        .await
        .expect("schema"),
    );
    assert_eq!(
        exact["tools"][0]["input_schema"]["properties"]["tools"]["items"]["enum"],
        json!([
            "read_file",
            "edit_file",
            "write_file",
            "bash",
            "grep",
            "find"
        ])
    );
    let args = json!({"reference":reference,"arguments":{"action":"create","name":"Child","instructions":"Review the repository.","purpose":"Review my pull requests.","tools":["read_file"]}});
    let child = invoke(&bindings, "tool_execute", "create-once", args.clone())
        .await
        .expect("create via plugin");
    assert_eq!(value(&child)["tools"], json!(["read_file"]));
    assert_eq!(
        value(
            &invoke(&bindings, "tool_execute", "create-once", args)
                .await
                .expect("replay")
        ),
        value(&child)
    );
    assert_eq!(host.list_agents().await.expect("agents").len(), 2);
    assert!(
        host.agent_definition(parent.id)
            .await
            .unwrap()
            .unwrap()
            .tool_selection
            .tools
            .is_empty()
    );
    let child_id = renoa_kernel::AgentId::from_uuid(
        Uuid::parse_str(value(&child)["id"].as_str().unwrap()).unwrap(),
    );
    let child_stored = host.agent_definition(child_id).await.unwrap().unwrap();
    assert_eq!(
        child_stored.preset_id.as_ref().map(AgentPresetId::as_str),
        Some(crate::presets::APP_PRESET_ID)
    );
    assert_eq!(
        child_stored.operational.purpose.as_deref(),
        Some("Review my pull requests.")
    );
    assert_eq!(
        child_stored.operational.job.as_deref(),
        Some("Review the repository.")
    );
    let child_definition = host.resolve_definition(child_id).await.unwrap();
    assert_eq!(
        protocol_bindings(
            &host.config,
            &child_definition,
            &workspace,
            SessionId::from_uuid(Uuid::new_v4()),
            None,
            ToolAccess::Granted,
            Vec::new()
        )
        .unwrap()
        .len(),
        11,
        "agent_documents, the three plugin tools, the six resident owner tools and follow_up"
    );
    assert!(
        invoke(
            &bindings,
            "tool_execute",
            "self-grant",
            json!({"reference":reference,"arguments":{"action":"set_tools","tools":["bash"]}})
        )
        .await
        .is_err()
    );
    invoke(
        &bindings,
        "plugin_manage",
        "disable",
        json!({"action":"deactivate","plugin_id":"renoa.agents"}),
    )
    .await
    .expect("disable");
    assert!(
        invoke(
            &bindings,
            "tool_execute",
            "blocked",
            json!({"reference":reference,"arguments":{"action":"list"}})
        )
        .await
        .is_err()
    );
    invoke(
        &bindings,
        "plugin_manage",
        "enable",
        json!({"action":"enable_plugin","plugin_id":"renoa.agents"}),
    )
    .await
    .expect("enable");
    assert!(
        invoke(
            &bindings,
            "tool_execute",
            "enabled",
            json!({"reference":reference,"arguments":{"action":"list"}})
        )
        .await
        .is_ok()
    );
    let stale = reference.replacen(reference.split(':').nth(2).unwrap(), &"0".repeat(64), 1);
    assert!(
        invoke(
            &bindings,
            "tool_execute",
            "stale",
            json!({"reference":stale,"arguments":{"action":"list"}})
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn explicit_creation_overrides_template_tools_and_consumes_its_model_default() {
    let directory = tempfile::tempdir().expect("fixture");
    let host = host(directory.path(), None);
    let request = AgentCreateRequest::from_preset(
        Uuid::new_v4(),
        AgentPresetId::new(crate::presets::ALPHA_PRESET_ID).unwrap(),
        "Custom",
    )
    .with_instructions("Use these caller instructions.")
    .with_tools(Vec::new())
    .with_model(crate::AgentModelSelection {
        provider: ModelProvider::Xai,
        model: "selected".to_owned(),
        reasoning: Some(ReasoningLevel::High),
    });
    let agent = create(&host, request.clone()).await;
    assert_eq!(
        agent.operational.instructions,
        "Use these caller instructions."
    );
    assert!(agent.tool_selection.tools.is_empty());
    let workspace = host.agent_workspace(agent.id).await.unwrap();
    let session = host
        .ensure_agent_session(agent.id, &workspace, Uuid::new_v4())
        .await
        .expect("model session");
    let config = session.configuration().unwrap();
    assert_eq!(config.model, "xai/selected");
    assert_eq!(config.reasoning, ReasoningLevel::High);
    fs::remove_file(directory.path().join("model.mjs")).unwrap();
    assert_eq!(
        create(&host, request).await,
        agent,
        "receipt replay must not require a new model catalog"
    );
}

async fn run_creation_through_model(worker: Option<&std::path::Path>) {
    let directory = tempfile::tempdir().expect("fixture");
    let host = host(directory.path(), worker);
    let parent = create(
        &host,
        AgentCreateRequest::new(Uuid::new_v4(), "Parent", "Create an agent using plugins."),
    )
    .await;
    let workspace = host.agent_workspace(parent.id).await.unwrap();
    let session = host
        .ensure_agent_session(parent.id, &workspace, Uuid::new_v4())
        .await
        .unwrap();
    let request = Uuid::new_v4();
    let prompt = vec![ContentBlock::text("Create a child without machine tools.")];
    let result = session
        .execute_turn(request, prompt.clone(), Arc::new(Quiet))
        .await
        .expect("execute");
    assert!(
        matches!(&result,LocalTurnOutcome::Completed {output,..} if output=="Child created without machine access.")
    );
    assert_eq!(host.list_agents().await.unwrap().len(), 2);
    assert_eq!(
        session
            .execute_turn(request, prompt, Arc::new(Quiet))
            .await
            .unwrap(),
        result
    );
    assert_eq!(host.list_agents().await.unwrap().len(), 2);
}
#[tokio::test]
async fn direct_plugin_protocol_completes_an_agent_creation_turn() {
    run_creation_through_model(None).await;
}
#[tokio::test]
async fn monty_invokes_host_plugins_without_an_mcp_adapter() {
    let Some(worker) = std::env::var_os("RENOA_TEST_MONTY_WORKER").map(PathBuf::from) else {
        return;
    };
    run_creation_through_model(Some(&worker)).await;
}

#[tokio::test]
async fn monty_skill_activation_reattaches_one_body_without_expanding_the_next_turn() {
    let Some(worker) = std::env::var_os("RENOA_TEST_MONTY_WORKER").map(PathBuf::from) else {
        return;
    };
    let directory = tempfile::tempdir().expect("fixture");
    let host = host(directory.path(), Some(&worker));
    let parent = create(
        &host,
        AgentCreateRequest::new(Uuid::new_v4(), "Parent", "Use discovered skills."),
    )
    .await;
    let workspace = host.agent_workspace(parent.id).await.unwrap();
    let skill = workspace.join(".agents/skills/review");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: review\ndescription: Review guidance\n---\nPINNED_REVIEW_INSTRUCTION\n",
    )
    .unwrap();
    let session = host
        .ensure_agent_session(parent.id, &workspace, Uuid::new_v4())
        .await
        .unwrap();
    for (prompt, expected) in [
        ("Activate a review skill.", "Review skill activated."),
        (
            "Check current review guidance.",
            "Review guidance appears once.",
        ),
    ] {
        let outcome = session
            .execute_turn(
                Uuid::new_v4(),
                vec![ContentBlock::text(prompt)],
                Arc::new(Quiet),
            )
            .await
            .expect("skill turn");
        assert!(
            matches!(&outcome, LocalTurnOutcome::Completed {output,..} if output==expected),
            "{prompt}: {outcome:?}; history={:?}",
            session.history()
        );
    }
    assert!(session.history().unwrap().iter().any(|entry| matches!(&entry.message,renoa_agent::Message::Tool {result} if result.name=="code_mode" && result.content.iter().any(|content|matches!(content,ContentBlock::Text {text} if text.contains("PINNED_REVIEW_INSTRUCTION"))))),"projection must preserve the full durable result");
}

#[tokio::test]
async fn a_turn_reads_the_profile_of_the_person_it_comes_from() {
    let directory = tempfile::tempdir().expect("fixture");
    let host = host(directory.path(), None);
    let mut request = AgentCreateRequest::new(Uuid::new_v4(), "Profiled", "Answer the person.");
    request.documents = Some(AgentDocuments {
        soul: true,
        user: true,
    });
    let agent = create(&host, request).await;
    let owner = Uuid::new_v4();
    let profile = host.home().path().join("users").join(owner.to_string());
    fs::create_dir_all(&profile).expect("profile directory");
    fs::write(profile.join("USER.md"), "PROFILE_OWNER\n").expect("profile");
    let workspace = host.agent_workspace(agent.id).await.unwrap();
    for (speaker, seen) in [
        (Speaker::Principal(owner), "PROFILE_OWNER"),
        (Speaker::Principal(Uuid::new_v4()), "none"),
        (Speaker::Unidentified, "none"),
        (Speaker::Guest, "none"),
    ] {
        // One session per person, as RCP gives each task a single principal.
        let session = host
            .ensure_agent_session(agent.id, &workspace, Uuid::new_v4())
            .await
            .unwrap();
        let outcome = session
            .execute_turn_observed_with_cancellation(
                Uuid::new_v4(),
                vec![ContentBlock::text("Which profile do you see?")],
                TurnObservation::now().expect("time"),
                Arc::new(Quiet),
                CancellationToken::new(),
                speaker,
            )
            .await
            .expect("execute");
        assert!(
            matches!(&outcome, LocalTurnOutcome::Completed { output, .. } if output == seen),
            "{speaker:?} saw {outcome:?}"
        );
    }
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end flow proves agent_manage create -> first model request prompt, tools, and 400K compaction"
)]
async fn agent_manage_create_with_app_preset_and_bash_reaches_first_model_request_with_job_and_compaction()
 {
    let directory = tempfile::tempdir().expect("fixture");
    let root = directory.path();
    let recorded_path = root.join("first_request.json");
    let bridge = root.join("record_model.mjs");
    let record_js = format!(
        r#"import {{createHash}} from "node:crypto";
import {{writeFileSync}} from "node:fs";
const id = process.env.RENOA_MODEL ?? "fallback";
const spec = JSON.stringify({{id}});
if (process.env.RENOA_MODEL_ACTION === "catalog") {{
  process.stdout.write(JSON.stringify({{ok:true,response:{{models:[{{id,name:id,reasoning_levels:["high"],context_window_tokens:500000,model_spec:{{id}}}}]}}}}));
  process.exit(0);
}}
if (process.env.RENOA_MODEL_ACTION === "describe") {{
  process.stdout.write(JSON.stringify({{ok:true,response:{{context_window_tokens:500000,max_output_tokens:32768,model_spec:spec,model_binding_id:createHash("sha256").update(spec).digest("hex"),reasoning_level:"high"}}}}));
  process.exit(0);
}}
let input = "";
for await (const chunk of process.stdin) input += chunk;
writeFileSync({}, input);
process.stdout.write(JSON.stringify({{event:"completed",response:{{content:[{{type:"text",text:"First turn complete."}}],stop_reason:"stop",usage:{{input:10,output:2,cache_read:0,cache_write:0}},metadata:{{api:"test",provider:"xai",model:id}}}}}}) + "\n");
"#,
        serde_json::to_string(&recorded_path.display().to_string()).expect("js string")
    );
    fs::write(&bridge, record_js).expect("write recording bridge");
    fs::write(root.join("auth.sqlite"), "").expect("credential boundary");
    let host = LocalHost::new(
        root.join("home"),
        LocalModelConfiguration::new(
            bridge.clone(),
            vec![ModelProvider::Xai],
            ModelProvider::Xai,
            "fallback",
            root.join("auth.sqlite"),
        ),
        LocalHostAdapters::new(None),
    )
    .expect("Host");

    let parent = create(
        &host,
        AgentCreateRequest::new(Uuid::new_v4(), "Parent", "Manage agents."),
    )
    .await;
    let parent_def = host.resolve_definition(parent.id).await.expect("resolve");
    let parent_ws = host.agent_workspace(parent.id).await.expect("workspace");
    let bindings = protocol_bindings(
        &host.config,
        &parent_def,
        &parent_ws,
        SessionId::from_uuid(Uuid::new_v4()),
        None,
        ToolAccess::Granted,
        Vec::new(),
    )
    .expect("bindings");
    let inspected = value(
        &invoke(
            &bindings,
            "plugin_search",
            "inspect",
            json!({"plugin": "renoa.agents"}),
        )
        .await
        .expect("inspect"),
    );
    let manage_ref = inspected["items"][0]["reference"]
        .as_str()
        .expect("agent_manage reference");
    let created = value(
        &invoke(
            &bindings,
            "tool_execute",
            "create-media",
            json!({
                "reference": manage_ref,
                "arguments": {
                    "action": "create",
                    "preset_id": crate::presets::APP_PRESET_ID,
                    "name": "Media",
                    "purpose": "Run FFmpeg and shell jobs.",
                    "instructions": "Keep audio levels normalized.",
                    "tools": ["bash"]
                }
            }),
        )
        .await
        .expect("create child through tool_execute"),
    );
    let child_id = renoa_kernel::AgentId::from_uuid(
        Uuid::parse_str(created["id"].as_str().expect("id")).expect("uuid"),
    );
    let child_def = host
        .agent_definition(child_id)
        .await
        .expect("read")
        .expect("child exists");
    let compaction = child_def
        .operational
        .behavior
        .automatic_compaction
        .expect("400K compaction set");
    assert_eq!(compaction.trigger_input_tokens.get(), 400_000);
    assert_eq!(compaction.target_input_tokens.get(), 128_000);

    let child_ws = host.agent_workspace(child_id).await.expect("workspace");
    let resolved_child = host.resolve_definition(child_id).await.expect("resolve");
    let local_ws = crate::LocalWorkspace::open(&child_ws).expect("open workspace");
    let runtime = crate::build_local_runtime(
        crate::LocalRuntimeConfig::for_definition(
            &bridge,
            "xai",
            "fallback",
            root.join("auth.sqlite"),
            &resolved_child,
            &local_ws,
        )
        .expect("runtime config"),
        &local_ws,
    )
    .await
    .expect("build runtime");
    let uncompacted_runtime = crate::build_local_runtime(
        crate::LocalRuntimeConfig::for_definition(
            &bridge,
            "xai",
            "fallback",
            root.join("auth.sqlite"),
            &resolved_child,
            &local_ws,
        )
        .expect("runtime config")
        .without_automatic_compaction(),
        &local_ws,
    )
    .await
    .expect("build uncompacted runtime");
    assert_ne!(
        runtime.manifest().config_digest,
        uncompacted_runtime.manifest().config_digest,
        "runtime manifest must freeze 400K compaction context into config_digest"
    );
    let effective_compaction = crate::runtime::compaction_settings(
        std::num::NonZeroU64::new(500_000).expect("context window"),
        std::num::NonZeroU32::new(32_768).expect("max output"),
        resolved_child.automatic_compaction(),
        None,
    )
    .expect("compaction settings");
    assert_eq!(effective_compaction.automatic_compaction.get(), 400_000);
    assert_eq!(effective_compaction.target.get(), 128_000);

    let session = host
        .ensure_agent_session(child_id, &child_ws, Uuid::new_v4())
        .await
        .expect("ensure session");
    let outcome = session
        .execute_turn(
            Uuid::new_v4(),
            vec![ContentBlock::text("Normalize clip.mp4.")],
            Arc::new(Quiet),
        )
        .await
        .expect("first turn");
    assert!(matches!(
        outcome,
        LocalTurnOutcome::Completed { ref output, .. } if output == "First turn complete."
    ));

    let recorded: Value =
        serde_json::from_str(&fs::read_to_string(&recorded_path).expect("recorded request"))
            .expect("valid request JSON");
    let sys = recorded["system_prompt"].as_str().expect("system_prompt");
    let app_seed =
        crate::presets::preset(&AgentPresetId::new(crate::presets::APP_PRESET_ID).expect("id"))
            .expect("preset")
            .seed();
    assert!(
        sys.starts_with(app_seed.instructions.trim_end()),
        "first model request must keep app preset base first: {sys}"
    );
    let identity = sys
        .find("<identity>\nYour name is Media.\n</identity>")
        .expect("identity");
    let purpose = sys
        .find("<purpose>\nWhat you were made for:\nRun FFmpeg and shell jobs.\n</purpose>")
        .expect("purpose");
    let job = sys
        .find("<job>\nKeep audio levels normalized.\n</job>")
        .expect("job");
    let soul = sys.find("<soul source=\"SOUL.md\"").expect("soul");
    assert!(
        identity < purpose && purpose < job && job < soul,
        "unexpected block order: {sys}"
    );

    let tool_names: std::collections::BTreeSet<&str> = recorded["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name"))
        .collect();
    assert!(
        tool_names.contains("bash"),
        "tools missing bash: {tool_names:?}"
    );
    for unselected in ["read_file", "edit_file", "write_file", "grep", "find"] {
        assert!(
            !tool_names.contains(unselected),
            "unselected tool {unselected} leaked: {tool_names:?}"
        );
    }
}
