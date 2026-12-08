use renoa_kernel::AgentId;
use rusqlite::Connection;
use serde_json::json;
use tempfile::tempdir;
use uuid::Uuid;

use super::{
    AdapterCatalog, MCP_ADAPTER_REVISION, MCP_PROTOCOL_VERSION, McpCatalogSnapshot,
    McpCatalogStore, McpCatalogTool, McpConnectionAuth, McpHostError, McpOAuthRegistration,
    McpRejectedTool, McpToolReference, hex_sha256,
};

const ENDPOINT: &str = "http://127.0.0.1:43127/mcp";

mod catalog_compatibility;
mod integrity;
mod migrations;
mod replacement;

pub(super) fn agent_id(seed: u128) -> AgentId {
    crate::derived_agent_id(Uuid::from_u128(seed))
}

fn store() -> (tempfile::TempDir, McpCatalogStore) {
    let directory = tempdir().expect("temporary Host data directory");
    let store = McpCatalogStore::initialize(directory.path().join("host.sqlite3"))
        .expect("initialize Host catalog");
    (directory, store)
}

/// Reads one agent's connection bindings from the canonical table.
fn connections(path: &std::path::Path, agent: &str) -> Vec<String> {
    let connection = Connection::open(path).expect("open Host catalog");
    let mut statement = connection
        .prepare(
            "SELECT connection_id FROM host_agent_mcp_connections
             WHERE agent_id = ?1 ORDER BY connection_id",
        )
        .expect("prepare connection read");
    statement
        .query_map([agent], |row| row.get(0))
        .expect("query connections")
        .collect::<Result<Vec<String>, _>>()
        .expect("read connections")
}

fn tool(name: &str) -> McpCatalogTool {
    McpCatalogTool {
        name: name.to_owned(),
        description: format!("{name} description"),
        input_schema: json!({"type": "object"}),
        model_input_schema: json!({"type": "object"}),
        output_schema: Some(json!({"type": "object"})),
        read_only: false,
    }
}

#[test]
fn catalog_digest_uses_lowercase_sha256() {
    assert_eq!(
        hex_sha256(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn rejected_tool_indexes_must_be_strictly_ordered_for_durable_round_trips() {
    let error = McpCatalogSnapshot::from_adapter(
        "primary",
        AdapterCatalog {
            endpoint: ENDPOINT.to_owned(),
            protocol_version: MCP_PROTOCOL_VERSION.to_owned(),
            adapter_revision: MCP_ADAPTER_REVISION.to_owned(),
            tools: Vec::new(),
            rejected_tools: vec![
                McpRejectedTool {
                    index: 2,
                    name: Some("later".to_owned()),
                    reason: "invalid".to_owned(),
                },
                McpRejectedTool {
                    index: 1,
                    name: Some("earlier".to_owned()),
                    reason: "invalid".to_owned(),
                },
            ],
        },
    )
    .expect_err("storage reconstructs rejected tools in source-index order");

    assert!(matches!(error, McpHostError::Invalid(_)));
}

#[test]
fn a_supported_legacy_protocol_is_preserved_in_the_catalog() {
    let snapshot = McpCatalogSnapshot::from_adapter(
        "legacy",
        AdapterCatalog {
            endpoint: ENDPOINT.to_owned(),
            protocol_version: "2025-11-25".to_owned(),
            adapter_revision: MCP_ADAPTER_REVISION.to_owned(),
            tools: vec![tool("search")],
            rejected_tools: Vec::new(),
        },
    )
    .expect("supported legacy catalog");

    assert_eq!(snapshot.protocol_version(), "2025-11-25");
}

pub(crate) fn snapshot(connection_id: &str, endpoint: &str, names: &[&str]) -> McpCatalogSnapshot {
    McpCatalogSnapshot::from_adapter(
        connection_id,
        AdapterCatalog {
            endpoint: endpoint.to_owned(),
            protocol_version: MCP_PROTOCOL_VERSION.to_owned(),
            adapter_revision: MCP_ADAPTER_REVISION.to_owned(),
            tools: names.iter().map(|name| tool(name)).collect(),
            rejected_tools: Vec::new(),
        },
    )
    .expect("valid catalog snapshot")
}

#[test]
fn registration_is_idempotent_but_identity_reuse_cannot_change_configuration() {
    let (_directory, store) = store();
    store
        .register_direct_connection("example", "primary", ENDPOINT)
        .expect("register connection");

    store
        .register_direct_connection("example", "primary", ENDPOINT)
        .expect("repeat exact registration");
    let endpoint_conflict = store
        .register_direct_connection("example", "secondary", "http://127.0.0.1:9/mcp")
        .expect_err("integration identity must not change endpoint");
    assert!(matches!(endpoint_conflict, McpHostError::Conflict(_)));

    store
        .register_direct_connection("other", "other", "http://127.0.0.1:10/mcp")
        .expect("register second integration");
    let connection_conflict = store
        .register_direct_connection("other", "primary", "http://127.0.0.1:10/mcp")
        .expect_err("connection identity must not change integration");
    assert!(matches!(connection_conflict, McpHostError::Conflict(_)));
    assert_eq!(
        store
            .connection_endpoint("primary")
            .expect("original connection remains"),
        ENDPOINT
    );
}

#[test]
fn gh_connection_persists_only_its_exact_credential_reference() {
    let (_directory, store) = store();
    store
        .register_gh_cli_connection(
            "github",
            "github",
            "https://api.githubcopilot.com/mcp/readonly",
            "GitHub.COM",
            "Anrahya",
        )
        .expect("register exact gh credential reference");
    store
        .register_gh_cli_connection(
            "github",
            "github",
            "https://api.githubcopilot.com/mcp/readonly",
            "github.com",
            "Anrahya",
        )
        .expect("canonical hostname makes registration idempotent");

    let config = store
        .connection_config("github")
        .expect("load credential reference");
    assert_eq!(
        config.auth,
        McpConnectionAuth::GhCli {
            hostname: "github.com".to_owned(),
            account: "Anrahya".to_owned(),
        }
    );
    assert!(matches!(
        store.register_gh_cli_connection(
            "github",
            "github",
            "https://api.githubcopilot.com/mcp/readonly",
            "github.com",
            "DifferentAccount",
        ),
        Err(McpHostError::Conflict(_))
    ));
}

#[test]
fn oauth_reference_cannot_be_rebound_to_another_endpoint() {
    let (_directory, store) = store();
    let agent = agent_id(1).to_string();
    crate::test_agents::insert_agent(store.path(), &agent);
    let auth = McpConnectionAuth::oauth("oauth", ENDPOINT, McpOAuthRegistration::dynamic())
        .expect("OAuth reference");
    store
        .register_connection(
            "oauth-integration",
            "oauth",
            ENDPOINT,
            &super::McpRequestHeaders::default(),
            &auth,
        )
        .expect("register OAuth connection");
    let catalog = snapshot("oauth", ENDPOINT, &["search"]);
    store
        .publish_and_enable_connection(&agent, &catalog)
        .expect("publish OAuth catalog");
    let reference = McpToolReference::new("oauth", catalog.digest(), "search")
        .expect("exact OAuth tool reference");
    let wrong = McpConnectionAuth::oauth(
        "oauth",
        "https://other.example/mcp",
        McpOAuthRegistration::dynamic(),
    )
    .expect("different endpoint reference")
    .stored_credential_id()
    .expect("OAuth has credential reference")
    .to_owned();
    Connection::open(store.path())
        .expect("open test mutation connection")
        .execute(
            "UPDATE mcp_connections SET auth_credential_id = ?1 WHERE connection_id = 'oauth'",
            [&wrong],
        )
        .expect("mutate stored OAuth reference");

    assert!(matches!(
        store.resolve_agent_tools(&agent, &[reference]),
        Err(McpHostError::Invalid(_))
    ));
}

#[test]
fn catalog_publication_is_atomic_when_a_late_tool_insert_fails() {
    let (_directory, store) = store();
    store
        .register_direct_connection("example", "primary", ENDPOINT)
        .expect("register connection");
    let original = snapshot("primary", ENDPOINT, &["old"]);
    store
        .publish_catalog(&original)
        .expect("publish original catalog");
    let connection = Connection::open(store.path()).expect("open test injection connection");
    connection
        .execute_batch(
            "CREATE TRIGGER reject_zeta
             BEFORE INSERT ON mcp_tools
             WHEN NEW.name = 'zeta'
             BEGIN
                SELECT RAISE(ABORT, 'injected catalog failure');
             END;",
        )
        .expect("install failure trigger");

    let replacement = snapshot("primary", ENDPOINT, &["alpha", "zeta"]);
    assert!(matches!(
        store.publish_catalog(&replacement),
        Err(McpHostError::Database(_))
    ));

    let stored = store.load_catalog("primary").expect("load prior catalog");
    assert_eq!(stored, original);
}

#[test]
fn registered_plugin_catalog_publication_rolls_back_catalog_and_attachment() {
    let (_directory, store) = store();
    let agent = agent_id(1).to_string();
    crate::test_agents::insert_agent(store.path(), &agent);
    store
        .register_connection(
            "plugin.integration",
            "plugin",
            ENDPOINT,
            &super::McpRequestHeaders::default(),
            &McpConnectionAuth::None,
        )
        .expect("register plugin connection before discovery");
    let connection = Connection::open(store.path()).expect("open test injection connection");
    connection
        .execute_batch(
            "CREATE TRIGGER reject_zeta_plugin
             BEFORE INSERT ON mcp_tools
             WHEN NEW.name = 'zeta'
             BEGIN
                SELECT RAISE(ABORT, 'injected plugin publication failure');
             END;",
        )
        .expect("install failure trigger");
    let snapshot = snapshot("plugin", ENDPOINT, &["alpha", "zeta"]);

    assert!(
        store
            .publish_and_enable_connection(&agent, &snapshot)
            .is_err()
    );
    assert!(store.connection_config("plugin").is_ok());
    let attachments: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM host_agent_mcp_connections WHERE agent_id = ?1",
            [&agent],
            |row| row.get(0),
        )
        .expect("count agent attachments");
    assert_eq!(attachments, 0);
    let persisted_integrations: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM mcp_integrations WHERE integration_id = 'plugin.integration'",
            [],
            |row| row.get(0),
        )
        .expect("count rolled-back integration rows");
    assert_eq!(persisted_integrations, 1);
}

#[test]
fn a_catalog_cannot_be_published_under_a_different_registered_endpoint() {
    let (_directory, store) = store();
    store
        .register_direct_connection("example", "primary", ENDPOINT)
        .expect("register connection");

    let error = store
        .publish_catalog(&snapshot(
            "primary",
            "http://127.0.0.1:43128/mcp",
            &["echo"],
        ))
        .expect_err("catalog endpoint must match registration");

    assert!(matches!(error, McpHostError::Invalid(_)));
    assert!(matches!(
        store.load_catalog("primary"),
        Err(McpHostError::NotFound(_))
    ));
}

#[test]
fn agent_connection_survives_a_store_restart_and_exposes_its_complete_catalog() {
    let (directory, store) = store();
    let agent = agent_id(1).to_string();
    crate::test_agents::insert_agent(store.path(), &agent);
    store
        .register_direct_connection("example", "primary", ENDPOINT)
        .expect("register connection");
    store
        .publish_catalog(&snapshot("primary", ENDPOINT, &["echo", "unused"]))
        .expect("publish catalog");
    store
        .enable_agent_connection(&agent, "primary")
        .expect("enable connection");
    store
        .enable_agent_connection(&agent, "primary")
        .expect("repeat exact enable");
    drop(store);

    let reopened = McpCatalogStore::initialize(directory.path().join("host.sqlite3"))
        .expect("reopen Host catalog");
    let tools = reopened
        .agent_tool_summaries(&agent)
        .expect("load searchable tools");

    assert_eq!(connections(reopened.path(), &agent), ["primary"]);
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].integration_id, "example");
    assert_eq!(tools[0].connection_id, "primary");
    assert_eq!(tools[0].name, "echo");
    assert_eq!(tools[1].name, "unused");
}

#[test]
fn connection_status_and_disconnect_keep_catalogs_but_remove_agent_access() {
    let (_directory, store) = store();
    let agent = agent_id(1).to_string();
    crate::test_agents::insert_agent(store.path(), &agent);
    store
        .register_direct_connection("example", "primary", ENDPOINT)
        .expect("register direct connection");
    let catalog = snapshot("primary", ENDPOINT, &["echo"]);
    store
        .publish_and_enable_connection(&agent, &catalog)
        .expect("publish and enable direct catalog");
    let reference = McpToolReference::new("primary", catalog.digest(), "echo")
        .expect("exact enabled reference");
    let oauth_endpoint = "https://oauth.example/mcp";
    store
        .register_connection(
            "oauth-integration",
            "oauth",
            oauth_endpoint,
            &super::McpRequestHeaders::default(),
            &McpConnectionAuth::oauth("oauth", oauth_endpoint, McpOAuthRegistration::dynamic())
                .expect("OAuth reference"),
        )
        .expect("register OAuth connection without a catalog");

    let before = serde_json::to_value(
        store
            .agent_connection_statuses(&agent)
            .expect("list connection states"),
    )
    .expect("encode connection states");
    let connections = before.as_array().expect("connection state array");
    let primary = connections
        .iter()
        .find(|connection| connection["connection"] == "primary")
        .expect("direct connection state");
    assert_eq!(primary["auth"], "none");
    assert_eq!(primary["registered"], true);
    assert_eq!(primary["catalog_loaded"], true);
    assert_eq!(primary["enabled_for_agent"], true);
    assert_eq!(primary["tools"], 1);
    let oauth = connections
        .iter()
        .find(|connection| connection["connection"] == "oauth")
        .expect("OAuth connection state");
    assert_eq!(oauth["auth"], "oauth");
    assert_eq!(oauth["registered"], true);
    assert_eq!(oauth["catalog_loaded"], false);
    assert_eq!(oauth["enabled_for_agent"], false);
    assert_eq!(oauth["tools"], 0);
    assert!(!before.to_string().contains("credential_id"));
    assert!(before[0].get("endpoint").is_none());
    assert!(before[0].get("catalog_digest").is_none());

    assert!(
        store
            .disable_agent_connection(&agent, "primary")
            .expect("disconnect the agent while retaining the catalog")
    );
    assert!(
        store
            .disable_agent_connection(&agent, "primary")
            .expect("repeating disconnect is idempotent")
    );
    assert!(
        store
            .agent_tool_summaries(&agent)
            .expect("read tools after disconnect")
            .is_empty()
    );
    assert!(matches!(
        store.resolve_agent_tools(&agent, &[reference]),
        Err(McpHostError::NotFound(_))
    ));
    assert_eq!(
        store
            .load_catalog("primary")
            .expect("catalog survives disconnect"),
        catalog
    );
    let after = serde_json::to_value(
        store
            .agent_connection_statuses(&agent)
            .expect("list states after disconnect"),
    )
    .expect("encode states after disconnect");
    let primary = after
        .as_array()
        .expect("connection state array")
        .iter()
        .find(|connection| connection["connection"] == "primary")
        .expect("disconnected direct connection state");
    assert_eq!(primary["catalog_loaded"], true);
    assert_eq!(primary["enabled_for_agent"], false);
}

#[test]
fn a_fresh_catalog_rejects_a_binding_for_an_unknown_agent() {
    let (_directory, store) = store();
    store
        .register_direct_connection("example", "primary", ENDPOINT)
        .expect("register connection");
    store
        .publish_catalog(&snapshot("primary", ENDPOINT, &["echo"]))
        .expect("publish catalog");
    let error = store
        .enable_agent_connection(&agent_id(1).to_string(), "primary")
        .expect_err("the canonical binding requires an existing agent");
    assert!(
        error.to_string().contains("FOREIGN KEY constraint failed"),
        "{error}"
    );
}

#[test]
fn enabling_a_connection_requires_a_complete_catalog() {
    let (_directory, store) = store();
    let agent = agent_id(1).to_string();
    crate::test_agents::insert_agent(store.path(), &agent);
    store
        .register_direct_connection("example", "primary", ENDPOINT)
        .expect("register connection");

    let error = store
        .enable_agent_connection(&agent, "primary")
        .expect_err("missing catalog rejects enable");

    assert!(matches!(error, McpHostError::NotFound(_)));
    assert!(connections(store.path(), &agent).is_empty());
}

#[test]
fn package_stdio_cwd_rejects_traversal_and_escapes() {
    use std::collections::BTreeMap;

    let root = std::path::Path::new(
        "/srv/renoa/plugins/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    );
    let data = std::path::Path::new(
        "/srv/renoa/plugin-data/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    );

    for bad in [
        "",
        ".",
        "./",
        ".//etc",
        "./../etc",
        "./sub/../../etc",
        "./.",
        "./a\\b",
        "/etc",
        "sub/dir",
        "${PLUGIN_ROOT}/",
        "${PLUGIN_ROOT}/../etc",
        "${PLUGIN_ROOT}//etc",
        "${PLUGIN_ROOT}/${PLUGIN_DATA}",
        "${PLUGIN_DATA}/../etc",
        "${PLUGIN_DATA}/sub/",
    ] {
        assert!(
            !super::valid_package_stdio_cwd(bad),
            "cwd '{bad}' must be rejected"
        );
        if let Ok(config) = super::McpStdioConfig::new(
            "node".to_owned(),
            vec![],
            BTreeMap::new(),
            Some(bad.to_owned()),
        ) {
            assert!(
                config.resolve_for_package(root, data).is_err(),
                "resolve_for_package must reject cwd '{bad}'"
            );
        }
    }

    for (good, expected_cwd) in [
        ("./sub/dir", root.join("sub/dir")),
        ("${PLUGIN_ROOT}", root.to_path_buf()),
        ("${PLUGIN_ROOT}/bin", root.join("bin")),
        ("${PLUGIN_DATA}", data.to_path_buf()),
        ("${PLUGIN_DATA}/state", data.join("state")),
    ] {
        assert!(
            super::valid_package_stdio_cwd(good),
            "cwd '{good}' should be accepted"
        );
        let config = super::McpStdioConfig::new(
            "node".to_owned(),
            vec![],
            BTreeMap::new(),
            Some(good.to_owned()),
        )
        .expect("valid config");
        let resolved = config
            .resolve_for_package(root, data)
            .expect("resolve valid package cwd");
        assert_eq!(resolved.cwd.as_deref(), expected_cwd.to_str());
        assert_eq!(
            resolved.env.get("PLUGIN_ROOT").map(String::as_str),
            root.to_str()
        );
        assert_eq!(
            resolved.env.get("PLUGIN_DATA").map(String::as_str),
            data.to_str()
        );
    }
}

#[test]
fn package_stdio_with_64_user_env_vars_resolves_and_65_fails() {
    use std::collections::BTreeMap;

    let root = std::path::Path::new("/srv/renoa/plugins/root");
    let data = std::path::Path::new("/srv/renoa/plugin-data/root");
    let mut env = BTreeMap::new();
    for i in 0..64 {
        env.insert(format!("VAR_{i}"), format!("val_{i}"));
    }
    let config = super::McpStdioConfig::new(
        "node".to_owned(),
        vec!["${PLUGIN_ROOT}/server.mjs".to_owned()],
        env.clone(),
        Some("${PLUGIN_DATA}".to_owned()),
    )
    .expect("64 env vars valid");
    config
        .validate_package_env_keys()
        .expect("64 user env vars allowed");
    let resolved = config
        .resolve_for_package(root, data)
        .expect("64 user env vars + PLUGIN_ROOT + PLUGIN_DATA resolves cleanly");
    assert_eq!(resolved.env.len(), 66);

    env.insert("VAR_64".to_owned(), "too_many".to_owned());
    let too_many = super::McpStdioConfig::new("node".to_owned(), vec![], env, None)
        .expect("raw allows up to 66 for resolved");
    assert!(
        too_many.validate_package_env_keys().is_err(),
        "65 user env vars must fail package validation"
    );
}

#[test]
fn stdio_connection_binding_is_enforced_on_register_and_read() {
    use std::collections::BTreeMap;

    let (_directory, store) = store();
    let agent = agent_id(1).to_string();
    crate::test_agents::insert_agent(store.path(), &agent);

    let stdio = super::McpStdioConfig::new(
        "browse".to_owned(),
        vec!["mcp".to_owned()],
        BTreeMap::new(),
        None,
    )
    .expect("stdio config");
    let endpoint = stdio.canonical_endpoint().expect("canonical endpoint");

    assert!(
        store
            .register_connection(
                "http-spoof",
                "http-spoof",
                &endpoint,
                &super::McpRequestHeaders::default(),
                &McpConnectionAuth::None,
            )
            .is_err(),
        "register_connection must reject stdio:<sha256> endpoints"
    );

    let candidate = super::McpConnectionCandidate::new(
        "stdio.int".to_owned(),
        "stdio.conn".to_owned(),
        endpoint.clone(),
        super::McpRequestHeaders::default(),
        Some(stdio),
        McpConnectionAuth::None,
    )
    .expect("valid stdio candidate");
    let snap = snapshot("stdio.conn", &endpoint, &["execute"]);
    store
        .commit_connection(&agent, &candidate, &snap, false)
        .expect("commit stdio connection");
    let reference = store
        .agent_tool_summaries(&agent)
        .expect("summaries")
        .pop()
        .expect("one tool")
        .reference()
        .expect("reference");

    // Tamper stdio_config_json directly in SQLite so it no longer matches endpoint.
    let db = rusqlite::Connection::open(store.path()).expect("open db");
    db.execute(
        "UPDATE mcp_integrations SET stdio_config_json = '{\"command\":\"tampered\"}'
         WHERE integration_id = 'stdio.int'",
        [],
    )
    .expect("tamper stdio_config_json");
    drop(db);

    assert!(
        store.connection_config("stdio.conn").is_err(),
        "connection_config must reject tampered stdio_config_json"
    );
    assert!(
        store.resolve_agent_tools(&agent, &[reference]).is_err(),
        "resolve_agent_tools must reject tampered stdio_config_json"
    );
}

#[test]
fn read_only_tool_flag_persists_through_store_and_preserves_false_digest_shape() {
    let (_directory, store) = store();
    let agent = agent_id(9).to_string();
    crate::test_agents::insert_agent(store.path(), &agent);
    store
        .register_direct_connection("gmail", "gmail-ro", ENDPOINT)
        .expect("register connection");

    let mut ro = tool("list_messages");
    ro.read_only = true;
    let mut rw = tool("send_message");
    rw.read_only = false;

    // `read_only: false` is skipped in serialization so pre-schema-59 digests stay stable.
    assert!(
        !serde_json::to_string(&rw)
            .expect("serialize rw")
            .contains("read_only")
    );
    assert!(
        serde_json::to_string(&ro)
            .expect("serialize ro")
            .contains("\"read_only\":true")
    );

    let snap = McpCatalogSnapshot::from_adapter(
        "gmail-ro",
        AdapterCatalog {
            endpoint: ENDPOINT.to_owned(),
            protocol_version: MCP_PROTOCOL_VERSION.to_owned(),
            adapter_revision: MCP_ADAPTER_REVISION.to_owned(),
            tools: vec![ro, rw],
            rejected_tools: Vec::new(),
        },
    )
    .expect("snapshot");
    store.publish_catalog(&snap).expect("publish");
    store
        .enable_agent_connection(&agent, "gmail-ro")
        .expect("enable");

    let summaries = store.agent_tool_summaries(&agent).expect("summaries");
    let list_summary = summaries
        .iter()
        .find(|s| s.name() == "list_messages")
        .expect("list summary");
    let send_summary = summaries
        .iter()
        .find(|s| s.name() == "send_message")
        .expect("send summary");
    assert!(list_summary.read_only());
    assert!(!send_summary.read_only());

    let refs = vec![
        list_summary.reference().expect("list ref"),
        send_summary.reference().expect("send ref"),
    ];
    let resolved = store.resolve_agent_tools(&agent, &refs).expect("resolve");
    assert!(resolved[0].tool().read_only());
    assert!(!resolved[1].tool().read_only());
}

#[tokio::test]
async fn read_only_execute_tool_blocks_non_read_only_mcp_tools_before_dispatch() {
    let (_directory, store) = store();
    let agent = agent_id(10);
    crate::test_agents::insert_agent(store.path(), &agent.to_string());
    store
        .register_direct_connection("gmail", "gmail-gate", ENDPOINT)
        .expect("register connection");

    let mut ro = tool("list_messages");
    ro.read_only = true;
    let rw = tool("send_message");
    let snap = McpCatalogSnapshot::from_adapter(
        "gmail-gate",
        AdapterCatalog {
            endpoint: ENDPOINT.to_owned(),
            protocol_version: MCP_PROTOCOL_VERSION.to_owned(),
            adapter_revision: MCP_ADAPTER_REVISION.to_owned(),
            tools: vec![ro, rw],
            rejected_tools: Vec::new(),
        },
    )
    .expect("snapshot");
    let digest = snap.digest().to_owned();
    store.publish_catalog(&snap).expect("publish");
    store
        .enable_agent_connection(&agent.to_string(), "gmail-gate")
        .expect("enable");

    let send_ref = super::McpToolReference::new("gmail-gate", &digest, "send_message")
        .expect("send ref")
        .to_string();
    let list_ref = super::McpToolReference::new("gmail-gate", &digest, "list_messages")
        .expect("list ref")
        .to_string();

    let authorizations =
        super::McpAuthorizationResolver::new(&store, None, super::McpCredentialResolver::default());
    let exec = super::read_only_execute_tool(
        agent,
        store,
        None,
        authorizations,
        renoa_kernel::SessionId::from_uuid(uuid::Uuid::new_v4()),
        None,
    );

    let send_output = renoa_agent::invoke_tool(
        Some(exec.as_ref()),
        renoa_agent::ToolCall {
            id: "c1".to_owned(),
            name: crate::capabilities::TOOL_EXECUTE.to_owned(),
            arguments: json!({"reference": send_ref, "arguments": {}}),
            thought_signature: None,
            namespace: None,
        },
        tokio_util::sync::CancellationToken::new(),
        None,
    )
    .await
    .expect("invoke send");
    assert!(send_output.is_error);
    assert_eq!(
        send_output
            .details
            .as_ref()
            .and_then(|d| d.get("error"))
            .and_then(|e| e.get("code")),
        Some(&json!("permission_denied"))
    );

    let list_output = renoa_agent::invoke_tool(
        Some(exec.as_ref()),
        renoa_agent::ToolCall {
            id: "c2".to_owned(),
            name: crate::capabilities::TOOL_EXECUTE.to_owned(),
            arguments: json!({"reference": list_ref, "arguments": {}}),
            thought_signature: None,
            namespace: None,
        },
        tokio_util::sync::CancellationToken::new(),
        None,
    )
    .await
    .expect("invoke list");
    assert!(list_output.is_error);
    // Passed the read-only gate and reached the missing adapter check (`unavailable`), NOT `permission_denied`.
    assert_eq!(
        list_output
            .details
            .as_ref()
            .and_then(|d| d.get("error"))
            .and_then(|e| e.get("code")),
        Some(&json!("unavailable"))
    );
}
