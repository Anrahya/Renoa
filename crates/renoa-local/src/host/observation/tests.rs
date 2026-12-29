use std::path::Path;

use renoa_kernel::{AgentId, Command, CommandId, Kernel, SessionId};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    AgentCreateRequest, AgentCreationOrigin, AgentCreator, AgentPresetId, AutomationMutation,
    AutomationSchedule, AutomationSpec, LocalHost, LocalHostAdapters, LocalModelConfiguration,
    ModelProvider, ReasoningLevel, host_storage::create_session_storage,
    selection::RuntimeSelection,
};

fn host(root: &Path) -> LocalHost {
    LocalHost::new(
        root,
        LocalModelConfiguration::new(
            root.join("model-does-not-exist"),
            vec![ModelProvider::Xai],
            ModelProvider::Xai,
            "unavailable-model",
            root.join("credentials-do-not-exist"),
        ),
        LocalHostAdapters::default(),
    )
    .expect("Host without model startup")
}

async fn agent(host: &LocalHost) -> AgentId {
    host.create_agent(
        AgentCreator::System {
            component: "observation-fixture".to_owned(),
        },
        AgentCreationOrigin::Provisioning,
        AgentCreateRequest::from_preset(
            Uuid::new_v4(),
            AgentPresetId::new(crate::presets::ALPHA_PRESET_ID).expect("preset"),
            "Operator",
        ),
        CancellationToken::new(),
    )
    .await
    .expect("agent")
    .id
}

fn seed_plugin_connection(db: &rusqlite::Connection) {
    db.execute_batch(
        "INSERT INTO installed_plugins(plugin_digest,name)
         VALUES('cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc','fixture-plugin');
         INSERT INTO mcp_integrations(integration_id,kind,endpoint,request_headers_json)
         VALUES('plugin.cccccccccccccccccccccccc.b3eacd33433b31b525235103',
                'direct_streamable_http','https://plugin.example/mcp','{}');
         INSERT INTO plugin_mcp_servers(plugin_digest,server_id,integration_id,transport,endpoint,request_headers_json)
         VALUES('cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc','server',
                'plugin.cccccccccccccccccccccccc.b3eacd33433b31b525235103',
                'streamable_http','https://plugin.example/mcp','{}');
         INSERT INTO mcp_connections(connection_id,integration_id,auth_kind)
         VALUES('z-plugin-api','plugin.cccccccccccccccccccccccc.b3eacd33433b31b525235103','none');",
    )
    .expect("record plugin connection");
}

fn session(root: &Path, agent_id: AgentId) -> (Uuid, Kernel) {
    let id = Uuid::new_v4();
    create_session_storage(
        &root.join("sessions"),
        agent_id,
        SessionId::from_uuid(id),
        root.to_owned(),
        &RuntimeSelection {
            provider: ModelProvider::Xai,
            model: "unavailable".to_owned(),
            reasoning: ReasoningLevel::High,
        },
    )
    .expect("published session");
    let owner = Kernel::open(
        root.join("sessions")
            .join(id.to_string())
            .join("kernel.sqlite3"),
    )
    .expect("execution owner");
    (id, owner)
}

#[tokio::test]
async fn observes_owned_sessions_without_loading_models_or_repairing_runtime_logs() {
    let root = tempfile::tempdir().expect("root");
    let host = host(root.path());
    let agent = agent(&host).await;
    let (id, owner) = session(root.path(), agent);
    let runtime_file = root
        .path()
        .join("sessions")
        .join(id.to_string())
        .join("runtime.jsonl");
    std::fs::write(&runtime_file, "torn record, must remain untouched").expect("torn metadata");
    owner
        .submit(
            SessionId::from_uuid(id),
            Command::new(
                CommandId::new(),
                serde_json::json!({"prompt":"PRIVATE PAYLOAD"}),
            ),
        )
        .expect("admit");
    let observer = HostObserver::open(root.path()).expect("observer");
    let snapshot = observer.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.host_id, host.host_id().await.expect("identity"));
    assert_eq!(snapshot.agents.len(), 1);
    assert!(matches!(
        snapshot.sessions[0].state,
        ObservedSessionState::Available {
            queued_operations: 1,
            ..
        }
    ));
    assert!(
        !serde_json::to_string(&snapshot)
            .expect("json")
            .contains("PRIVATE PAYLOAD")
    );
    assert_eq!(
        std::fs::read_to_string(runtime_file).expect("metadata"),
        "torn record, must remain untouched"
    );
    drop(owner);
    let restarted = HostObserver::open(root.path()).expect("observer restart");
    assert_eq!(
        serde_json::to_value(snapshot).expect("before"),
        serde_json::to_value(restarted.snapshot().await.expect("after")).expect("json")
    );
}

#[tokio::test]
async fn projects_shared_inventory_and_automation_mutations_without_copying_secrets() {
    let root = tempfile::tempdir().expect("root");
    let host = host(root.path());
    let creator = agent(&host).await;
    let db =
        catalog::open_verified(&root.path().join(catalog::HOST_DATABASE)).expect("fixture catalog");
    db.execute_batch("INSERT INTO mcp_integrations(integration_id,kind,endpoint,request_headers_json)
        VALUES('x','direct_streamable_http','https://example.com/mcp','{\"Authorization\":\"SECRET HEADER\"}');
        INSERT INTO mcp_connections(connection_id,integration_id,auth_kind) VALUES('x-api','x','none');
        INSERT INTO mcp_catalogs(connection_id,endpoint,request_headers_json,protocol_version,adapter_revision,catalog_digest)
        VALUES('x-api','https://example.com/mcp','{}','2025-03-26','fixture',printf('%064d',0));
        ").expect("record connection without network");
    seed_plugin_connection(&db);
    let bot = host
        .create_agent(
            AgentCreator::Agent { agent_id: creator },
            AgentCreationOrigin::AgentTool,
            AgentCreateRequest::from_preset(
                Uuid::new_v4(),
                AgentPresetId::new(crate::presets::GENERAL_PRESET_ID).expect("preset"),
                "X Desk",
            )
            .with_instructions("PRIVATE INSTRUCTIONS")
            .with_tools(["read_file".to_owned()])
            .with_connections(["x-api".to_owned()]),
            CancellationToken::new(),
        )
        .await
        .expect("specialist");
    let id = Uuid::new_v4();
    let automation = host
        .manage_automation(
            bot.id,
            id,
            AutomationMutation::Create {
                spec: AutomationSpec {
                    agent_id: bot.id,
                    name: "Digest".to_owned(),
                    prompt: "PRIVATE AUTOMATION PROMPT".to_owned(),
                    schedule: AutomationSchedule::Cron {
                        expression: "0 9 * * *".to_owned(),
                        timezone: "Asia/Kolkata".to_owned(),
                    },
                    enabled: true,
                    check: None,
                },
            },
            1_789_000_000_000,
            CancellationToken::new(),
        )
        .await
        .expect("automation");
    let observer = HostObserver::open(root.path()).expect("observer");
    let snapshot = observer.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.automations.len(), 1);
    assert_eq!(snapshot.automations[0].revision, automation.revision);
    assert_eq!(
        snapshot.connections[0].selected_by_agents,
        vec![bot.id.to_string()]
    );
    assert!(snapshot.connections[0].catalog_available);
    assert_eq!(snapshot.connections[0].auth, ConnectionAuthKind::None);
    assert_eq!(snapshot.connections[0].name, None);
    assert_eq!(snapshot.connections.len(), 2);
    assert_eq!(
        snapshot.connections[1].name.as_deref(),
        Some("fixture-plugin"),
        "a connection served by a plugin carries that plugin's name"
    );
    assert_eq!(snapshot.connections[1].auth, ConnectionAuthKind::None);
    let encoded = serde_json::to_string(&snapshot).expect("json");
    for secret in [
        "SECRET HEADER",
        "PRIVATE INSTRUCTIONS",
        "PRIVATE AUTOMATION PROMPT",
        "https://example.com",
    ] {
        assert!(!encoded.contains(secret));
    }
    host.manage_automation(
        bot.id,
        Uuid::new_v4(),
        AutomationMutation::Delete {
            id,
            expected_revision: 1,
        },
        1_789_000_000_001,
        CancellationToken::new(),
    )
    .await
    .expect("delete");
    assert!(
        observer
            .snapshot()
            .await
            .expect("after delete")
            .automations
            .is_empty()
    );
}

#[tokio::test]
async fn reports_sessions_without_an_agent_row_and_isolates_corrupt_metadata() {
    let root = tempfile::tempdir().expect("root");
    let _host = host(root.path());
    let missing_agent = AgentId::new();
    let (id, _owner) = session(root.path(), missing_agent);
    let db = catalog::open_verified(&root.path().join(catalog::HOST_DATABASE)).expect("catalog");
    let bad = root
        .path()
        .join("sessions")
        .join(Uuid::new_v4().to_string());
    std::fs::create_dir(&bad).expect("bad session");
    std::fs::write(bad.join("session.json"), "invalid").expect("corrupt metadata");
    let snapshot = HostObserver::open(root.path())
        .expect("observer")
        .snapshot()
        .await
        .expect("partial snapshot");
    assert!(snapshot.agents.is_empty());
    assert_eq!(snapshot.sessions.len(), 2);
    let orphan = snapshot
        .sessions
        .iter()
        .find(|s| s.id == id)
        .expect("session without an agent row");
    assert_eq!(
        orphan.agent_id.map(|id| id.to_string()),
        Some(missing_agent.to_string())
    );
    assert!(matches!(
        orphan.state,
        ObservedSessionState::Unavailable { .. }
    ));
    assert!(
        snapshot
            .sessions
            .iter()
            .all(|s| matches!(s.state, ObservedSessionState::Unavailable { .. }))
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM host_agents", [], |r| r
            .get::<_, i64>(0))
            .expect("count"),
        0
    );
}

#[tokio::test]
async fn pins_host_identity_and_never_initializes_an_empty_root() {
    let root = tempfile::tempdir().expect("root");
    assert!(HostObserver::open(root.path()).is_err());
    assert!(!root.path().join(catalog::HOST_DATABASE).exists());
    let _host = host(root.path());
    let observer = HostObserver::open(root.path()).expect("observer");
    let db = catalog::open_verified(&root.path().join(catalog::HOST_DATABASE)).expect("catalog");
    db.execute(
        "UPDATE host_identity SET host_id=?1",
        [Uuid::new_v4().to_string()],
    )
    .expect("replace identity");
    assert!(observer.snapshot().await.is_err());
}
