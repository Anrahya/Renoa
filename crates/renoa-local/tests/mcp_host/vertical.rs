use std::{
    fs,
    io::Write as _,
    net::{SocketAddr, TcpListener, TcpStream},
    path::Path,
    sync::Arc,
    thread,
    time::Duration,
};

use renoa_agent::{AgentEvent, AgentEventSink, BoxFuture, ContentBlock, Message};
use renoa_kernel::{EffectRecovery, Kernel, SessionId};
use renoa_local::{AgentId, LocalHost, LocalModelConfiguration, LocalTurnOutcome, ModelProvider};
use serde_json::{Value, json};
use tempfile::tempdir;
use uuid::Uuid;

use super::{
    ALPHA_PRESET_ID, compiled_adapter, provision_agent, read_http_request, workspace_root,
};

#[path = "vertical/code_mode.rs"]
mod code_mode;
#[path = "vertical/model.rs"]
mod model;

use self::model::{read_json_lines, write_model_bridge};

#[tokio::test]
async fn deferred_mcp_tool_runs_through_alpha_and_is_not_replayed_after_restart() {
    let repository = workspace_root();
    let adapter = compiled_adapter(&repository);
    let directory = tempdir().expect("temporary directory");
    let data = directory.path().join("data");
    let workspace = directory.path().join("workspace");
    let bridge = directory.path().join("model-bridge.mjs");
    let credentials = directory.path().join("credentials.sqlite3");
    let model_requests = directory.path().join("model-requests.jsonl");
    fs::create_dir(&workspace).expect("create Alpha workspace");
    fs::write(&credentials, "").expect("create credential placeholder");
    write_model_bridge(&bridge, &model_requests);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind MCP fixture");
    let address = listener.local_addr().expect("MCP fixture address");
    let endpoint = format!("http://127.0.0.1:{}/mcp", address.port());
    let server = thread::spawn(move || serve_vertical_mcp(&listener));
    let host = new_vertical_host(&data, &bridge, &credentials, &adapter, None);
    let alpha = provision_agent(&host, ALPHA_PRESET_ID, "Alpha", None).await;
    configure_echo_mcp(&host, &endpoint, alpha).await;

    let session = host
        .ensure_agent_session(alpha, &workspace, Uuid::new_v4())
        .await
        .expect("create composed Alpha session");
    let session_id = session.id();
    let request_id = Uuid::new_v4();
    let prompt = vec![ContentBlock::text("Use the echo tool.")];
    let outcome = execute_tool_turn(&session, request_id, prompt.clone(), address).await;
    assert_eq!(
        outcome,
        LocalTurnOutcome::Completed {
            output: "Echo completed.".to_owned(),
            stop_reason: renoa_agent::StopReason::Stop,
        }
    );
    let denied_request_id = Uuid::new_v4();
    let denied_outcome = execute_tool_turn(
        &session,
        denied_request_id,
        vec![ContentBlock::text("Use the denied echo tool.")],
        address,
    )
    .await;
    assert_eq!(
        denied_outcome,
        LocalTurnOutcome::Completed {
            output: "MCP error handled.".to_owned(),
            stop_reason: renoa_agent::StopReason::Stop,
        }
    );
    let lost_request_id = Uuid::new_v4();
    let lost_prompt = vec![ContentBlock::text("Use the lost echo tool.")];
    let lost_outcome =
        execute_tool_turn(&session, lost_request_id, lost_prompt.clone(), address).await;
    assert_eq!(
        lost_outcome,
        LocalTurnOutcome::Completed {
            output: "MCP uncertainty handled.".to_owned(),
            stop_reason: renoa_agent::StopReason::Stop,
        }
    );

    let methods = server.join().expect("MCP fixture thread");
    assert_eq!(
        methods,
        [
            "server/discover",
            "tools/list",
            "server/discover",
            "tools/call",
            "server/discover",
            "tools/call",
            "server/discover",
            "tools/call",
        ]
    );
    let replayed_lost = session
        .execute_turn(lost_request_id, lost_prompt, Arc::new(NoopEvents))
        .await
        .expect("replay the abandoned outcome without another tool call");
    assert_eq!(replayed_lost, lost_outcome);
    assert_model_context(&model_requests, &endpoint);
    assert_durable_tool_result(&session.history().expect("load durable history"));

    drop(session);
    drop(host);
    assert_frozen_mcp_binding(&data, session_id);
    let reopened = new_vertical_host(&data, &bridge, &credentials, &adapter, None);
    let restored = reopened
        .load_session_for_agent(alpha, session_id, &workspace)
        .await
        .expect("restore exact Alpha session");
    let replayed = restored
        .execute_turn(request_id, prompt, Arc::new(NoopEvents))
        .await
        .expect("replay settled command from durable history");

    assert_eq!(replayed, outcome);
    assert_eq!(read_json_lines(&model_requests).len(), 9);
    assert_durable_tool_result(&restored.history().expect("reload durable history"));
}

async fn configure_echo_mcp(host: &LocalHost, endpoint: &str, agent: AgentId) {
    host.register_direct_mcp_connection("fixture", "primary", endpoint)
        .await
        .expect("register MCP integration");
    let catalog = host
        .refresh_mcp_catalog("primary")
        .await
        .expect("discover real MCP catalog");
    assert_eq!(
        catalog
            .tools()
            .iter()
            .map(renoa_local::McpCatalogTool::name)
            .collect::<Vec<_>>(),
        ["echo", "unused"]
    );
    host.enable_agent_connection(agent, "primary")
        .await
        .expect("enable fixture connection for Alpha");
}

async fn execute_tool_turn(
    session: &renoa_local::AgentSession,
    request_id: Uuid,
    prompt: Vec<ContentBlock>,
    server: SocketAddr,
) -> LocalTurnOutcome {
    let outcome = session
        .execute_turn(request_id, prompt, Arc::new(NoopEvents))
        .await;
    if outcome.is_err() {
        let _ignored = TcpStream::connect(server);
    }
    outcome.expect("run Alpha through MCP and the kernel")
}

fn new_vertical_host(
    data: &Path,
    bridge: &Path,
    credentials: &Path,
    adapter: &Path,
    worker: Option<&Path>,
) -> LocalHost {
    LocalHost::new(
        data,
        LocalModelConfiguration::new(
            bridge,
            vec![ModelProvider::Xai],
            ModelProvider::Xai,
            "fixture-model",
            credentials,
        ),
        renoa_local::LocalHostAdapters::new(Some(adapter)).with_code_mode_worker(worker),
    )
    .expect("create local Host")
}

fn assert_model_context(path: &Path, configured_endpoint: &str) {
    let requests = read_json_lines(path);
    assert_eq!(requests.len(), 9);
    for request in &requests {
        let tools = request["tools"].as_array().expect("model tools array");
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool["name"].as_str().expect("tool name"))
                .collect::<Vec<_>>(),
            [
                "read_file",
                "edit_file",
                "write_file",
                "bash",
                "grep",
                "find",
                "plugin_search",
                "plugin_manage",
                "tool_execute",
                "follow_up",
                "ask_owner",
                "notify_owner",
                "set_today",
                "share_file",
                "stop_sharing",
                "library",
            ]
        );
        let encoded_tools = serde_json::to_string(tools).expect("encode model-visible tools");
        assert!(!encoded_tools.contains("Echo one string."));
        assert!(!encoded_tools.contains("tenant"));
        assert!(!encoded_tools.contains("unused"));
        let encoded = serde_json::to_string(request).expect("encode model request");
        assert!(
            !encoded.contains(configured_endpoint),
            "model request leaked the configured MCP endpoint"
        );
        // An exact lookup is the one place echo's declared output schema
        // may reach the model; tool specifications and every other message
        // stay without it, escaped or not.
        let mut outside_lookup = request.clone();
        if let Some(messages) = outside_lookup["messages"].as_array_mut() {
            messages.retain(|message| {
                !(message["role"] == "tool" && message["result"]["name"] == "plugin_search")
            });
        }
        assert!(
            !serde_json::to_string(&outside_lookup)
                .expect("encode model request")
                .replace('\\', "")
                .contains(r#""properties":{"echoed""#),
            "an output schema reached the model outside an exact lookup"
        );
        for forbidden in [
            "adapter_revision",
            "connection_id",
            "integration_id",
            "x-mcp-header",
            "Must stay outside model context",
        ] {
            assert!(
                !encoded.contains(forbidden),
                "model request leaked {forbidden}"
            );
        }
    }
    assert!(
        requests[0]["messages"]
            .as_array()
            .expect("first messages")
            .iter()
            .all(|message| !message.to_string().contains("Echo one string."))
    );
    let searched_messages = requests[1]["messages"].to_string();
    assert!(searched_messages.contains("installed_plugin"));
    assert!(searched_messages.contains("Echo one string."));
    assert!(searched_messages.contains("\\\"input_schema\\\""));
    assert!(searched_messages.contains("\\\"tenant\\\""));
}

fn assert_durable_tool_result(history: &[renoa_local::LocalHistoryEntry]) {
    assert_eq!(
        history.len(),
        18,
        "durable replay must not duplicate history"
    );
    let Message::Tool { result } = &history[4].message else {
        panic!("fifth durable message must be the MCP result")
    };
    assert_eq!(result.name, "tool_execute");
    assert_eq!(result.call_id, "mcp-execute-ok");
    assert_eq!(result.content, vec![ContentBlock::text("echo: hello")]);
    assert_eq!(result.details.as_ref().unwrap()["mcp"]["tool_name"], "echo");
    assert_eq!(
        result.details.as_ref().unwrap()["mcp"]["structured_content"],
        json!({"echoed": "hello"})
    );
    assert!(!result.is_error);
    let Message::Tool { result } = &history[10].message else {
        panic!("eleventh durable message must be the MCP error result")
    };
    assert_eq!(result.name, "tool_execute");
    assert_eq!(result.call_id, "mcp-execute-denied");
    assert_eq!(
        result.content,
        vec![ContentBlock::text(
            "MCP tool `primary/echo` failed: MCP server returned HTTP 401: permission denied"
        )]
    );
    assert_eq!(result.details.as_ref().unwrap()["mcp"]["tool_name"], "echo");
    assert_eq!(
        result.details.as_ref().unwrap()["mcp"]["failure"]["certainty"],
        "definite"
    );
    assert_eq!(
        result.details.as_ref().unwrap()["mcp"]["failure"]["diagnostic"]["http_status"],
        401
    );
    assert!(result.is_error);
    let Message::Tool { result } = &history[16].message else {
        panic!("unknown MCP outcome must leave balanced durable tool history")
    };
    assert_eq!(result.name, "tool_execute");
    assert_eq!(result.call_id, "mcp-execute-lost");
    assert_eq!(
        result.content,
        vec![ContentBlock::text(
            "Renoa received no final response from MCP tool `primary/echo`. The call may or may not have succeeded. Renoa did not replay it. Do not retry blindly; explain the uncertainty or verify state with a safe read before deciding what to do. Boundary error: MCP adapter reported a remote failure: transport: The MCP response was lost after dispatch; the tool outcome is unknown."
        )]
    );
    assert_eq!(
        result.details.as_ref().unwrap()["mcp"]["failure"]["certainty"],
        "unknown"
    );
    assert_eq!(
        result.details.as_ref().unwrap()["mcp"]["failure"]["partial_changes_possible"],
        true
    );
    assert!(result.is_error);
}

fn assert_frozen_mcp_binding(data: &Path, session_uuid: Uuid) {
    let database = data
        .join("sessions")
        .join(session_uuid.to_string())
        .join("kernel.sqlite3");
    let kernel = Kernel::open(database).expect("open persisted kernel");
    let snapshot = kernel
        .inspect(SessionId::from_uuid(session_uuid))
        .expect("inspect persisted operation");
    assert_eq!(snapshot.operations.len(), 3);
    let operation = snapshot.operations.first().expect("first operation");
    let manifest = operation
        .manifest
        .as_ref()
        .expect("frozen runtime manifest");
    let revision = manifest
        .effect_bindings
        .get("renoa.agent.tool/tool_execute")
        .expect("frozen MCP execution binding");
    assert!(
        revision.starts_with("renoa-plugin-executor-v1/")
            && revision.contains("renoa-mcp-registry-v2/execute/")
    );
    assert!(
        manifest
            .effect_bindings
            .contains_key("renoa.agent.tool/plugin_search")
    );
    assert!(
        !manifest
            .effect_bindings
            .contains_key("renoa.agent.tool/tool_load")
    );
    assert!(
        !manifest
            .effect_bindings
            .contains_key("renoa.agent.tool/echo")
    );
    let effect = operation
        .effect_batches
        .iter()
        .flat_map(|batch| &batch.effects)
        .find(|effect| effect.binding == "renoa.agent.tool/tool_execute")
        .expect("durable MCP effect");
    assert_eq!(effect.recovery, EffectRecovery::NeverReplay);
    assert_eq!(effect.dispatch_count, 1);
    assert_eq!(effect.binding_revision, *revision);
    for operation in &snapshot.operations {
        let effect = operation
            .effect_batches
            .iter()
            .flat_map(|batch| &batch.effects)
            .find(|effect| effect.binding == "renoa.agent.tool/tool_execute")
            .expect("each operation has one durable MCP effect");
        assert_eq!(effect.recovery, EffectRecovery::NeverReplay);
        assert_eq!(effect.dispatch_count, 1);
    }
}

fn serve_vertical_mcp(listener: &TcpListener) -> Vec<String> {
    let expected = [
        "server/discover",
        "tools/list",
        "server/discover",
        "tools/call",
        "server/discover",
        "tools/call",
        "server/discover",
        "tools/call",
    ];
    let mut methods = Vec::new();
    for expected_method in expected {
        let (mut stream, _) = listener.accept().expect("accept MCP request");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("configure MCP request timeout");
        let request = read_http_request(&mut stream).expect("read MCP request");
        let header_end = request
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("MCP HTTP body");
        let headers = String::from_utf8_lossy(&request[..header_end]);
        let body = &request[header_end + 4..];
        let rpc: Value = serde_json::from_slice(body).expect("decode MCP JSON-RPC request");
        let method = rpc["method"].as_str().expect("MCP method");
        assert_eq!(method, expected_method);
        methods.push(method.to_owned());
        let (status, result) = match method {
            "server/discover" => (
                200,
                json!({
                    "resultType": "complete",
                    "supportedVersions": ["2026-07-28"],
                    "capabilities": {"tools": {}}
                }),
            ),
            "tools/list" => (200, vertical_tool_catalog()),
            "tools/call" => match tool_call_result(&rpc, &headers) {
                Some(result) => result,
                None => continue,
            },
            _ => unreachable!("expected methods are closed"),
        };
        let response = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": rpc["id"],
            "result": result
        }))
        .expect("encode MCP response");
        write!(
            stream,
            "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            if status == 200 { "OK" } else { "Unauthorized" },
            response.len()
        )
        .expect("write MCP response headers");
        stream.write_all(&response).expect("write MCP response");
        stream.flush().expect("flush MCP response");
    }
    methods
}

fn vertical_tool_catalog() -> Value {
    json!({
        "resultType": "complete",
        "tools": [
            {
                "name": "unused",
                "description": "Must stay outside model context.",
                "inputSchema": {"type": "object", "properties": {}}
            },
            {
                "name": "echo",
                "description": "Echo one string.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "tenant": {"type": "string", "x-mcp-header": "Tenant"},
                        "text": {"type": "string"}
                    },
                    "required": ["tenant", "text"]
                },
                "outputSchema": {
                    "type": "object",
                    "properties": {"echoed": {"type": "string"}},
                    "required": ["echoed"]
                }
            }
        ],
        "ttlMs": 0,
        "cacheScope": "private"
    })
}

fn tool_call_result(rpc: &Value, headers: &str) -> Option<(u16, Value)> {
    assert_eq!(rpc["params"]["name"], "echo");
    assert_eq!(rpc["params"]["arguments"]["tenant"], "alpha");
    let text = rpc["params"]["arguments"]["text"]
        .as_str()
        .expect("echo text");
    assert!(matches!(text, "hello" | "denied" | "lost"));
    assert!(
        headers.lines().any(|line| line
            .trim_end_matches('\r')
            .eq_ignore_ascii_case("mcp-param-tenant: alpha")),
        "frozen raw schema did not project its routing header"
    );
    if text == "lost" {
        return None;
    }
    Some((
        if text == "denied" { 401 } else { 200 },
        json!({
            "resultType": "complete",
            "content": [{
                "type": "text",
                "text": if text == "hello" { "echo: hello" } else { "permission denied" }
            }],
            "structuredContent": {"echoed": text},
            "isError": text == "denied"
        }),
    ))
}

struct NoopEvents;

impl AgentEventSink for NoopEvents {
    fn emit(&self, _event: AgentEvent) -> BoxFuture<'_, ()> {
        Box::pin(std::future::ready(()))
    }
}
