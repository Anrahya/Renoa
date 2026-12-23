use renoa_agent::{ContentBlock, ToolCall};
use renoa_kernel::{AgentId, SessionId};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::super::{OwnerTurn, TOOL_COUNT, bindings, turned_off};
use super::TOOL;
use crate::host::catalog;

fn setup() -> (
    tempfile::TempDir,
    [renoa_agent_loop::AgentToolBinding; TOOL_COUNT],
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("host.sqlite3");
    catalog::initialize(&db).expect("init catalog");
    let agent = AgentId::new();
    let conn = catalog::open_verified(&db).expect("open db");
    conn.execute(
        "INSERT INTO host_agents(agent_id, name, created_at_ms, created_via,
            preset_id, operational_json, creator_kind, creator_component)
         VALUES (?1, 'Renoa', 1, 'provisioning', NULL, '{}', 'system', 'test')",
        [agent.to_string()],
    )
    .expect("seed agent");
    let tools = bindings(OwnerTurn {
        database: db,
        agent,
        session: SessionId::new(),
        command: None,
        workspace: dir.path().to_path_buf(),
        principal: Some(Uuid::new_v4()),
        direct_principal: None,
        site_origin: None,
    });
    (dir, tools)
}

async fn run(
    tools: &[renoa_agent_loop::AgentToolBinding; TOOL_COUNT],
    args: serde_json::Value,
) -> Result<String, String> {
    let binding = tools
        .iter()
        .find(|b| b.tool().spec().name == TOOL)
        .expect("library binding");
    let out = renoa_agent::invoke_tool(
        Some(binding.tool().as_ref()),
        ToolCall {
            id: "call-1".into(),
            name: TOOL.into(),
            arguments: args,
            namespace: None,
            thought_signature: None,
        },
        CancellationToken::new(),
        None,
    )
    .await
    .expect("definite result");
    let text: String = out
        .content
        .into_iter()
        .map(|block| match block {
            ContentBlock::Text { text } => text,
            ContentBlock::Image { .. } => String::new(),
        })
        .collect();
    if out.is_error { Err(text) } else { Ok(text) }
}

#[tokio::test]
async fn library_tool_creates_appends_patches_lists_gets_and_deletes() {
    let (_dir, tools) = setup();

    let empty: serde_json::Value =
        serde_json::from_str(&run(&tools, json!({"action": "list"})).await.unwrap()).unwrap();
    assert_eq!(empty["items"], json!([]));

    let saved: serde_json::Value = serde_json::from_str(
        &run(
            &tools,
            json!({
                "action": "upsert",
                "slug": "food-safety",
                "title": "Food Safety",
                "subtitle": "Weekly pesticide lab verdicts",
                "kind": "living",
                "pinned": true,
                "blocks": [{
                    "type": "entries",
                    "id": "verdicts",
                    "title": "Lab Verdicts",
                    "items": []
                }]
            }),
        )
        .await
        .expect("upsert"),
    )
    .expect("json");
    assert_eq!(saved["action"], "upsert");
    assert_eq!(saved["slug"], "food-safety");
    assert_eq!(saved["kind"], "living");
    assert_eq!(saved["updated_by"], "agent");
    assert!(saved["revision"].as_str().unwrap().ends_with(":1"));

    // Blind upsert without expected_revision is rejected on an existing board.
    assert!(
        run(
            &tools,
            json!({
                "action": "upsert",
                "slug": "food-safety",
                "title": "Wiped",
                "blocks": []
            }),
        )
        .await
        .is_err()
    );

    // Weekly routine appends a verdict by stable id without rewriting the whole board.
    let appended: serde_json::Value = serde_json::from_str(
        &run(
            &tools,
            json!({
                "action": "append",
                "slug": "food-safety",
                "block_id": "verdicts",
                "entry": {
                    "id": "everest-chilli-2026-12-06",
                    "title": "Everest Kashmiri Lal Chilli",
                    "status": "danger",
                    "status_label": "Unsafe",
                    "date": "2026-12-06"
                }
            }),
        )
        .await
        .expect("append entry"),
    )
    .expect("json");
    assert_eq!(appended["action"], "append");
    assert_eq!(appended["block_id"], "verdicts");
    assert_eq!(appended["item_label"], "Everest Kashmiri Lal Chilli");
    assert!(appended["revision"].as_str().unwrap().ends_with(":2"));

    // List & get show the board and entry.
    let listed: serde_json::Value =
        serde_json::from_str(&run(&tools, json!({"action": "list"})).await.expect("list")).unwrap();
    assert_eq!(listed["items"][0]["slug"], "food-safety");
    assert_eq!(listed["items"][0]["pinned"], true);

    let fetched = run(&tools, json!({"action": "get", "slug": "food-safety"}))
        .await
        .expect("get");
    assert!(fetched.contains("Everest Kashmiri Lal Chilli"));
    assert_archive_invalid_and_delete(&tools).await;
}

async fn assert_archive_invalid_and_delete(
    tools: &[renoa_agent_loop::AgentToolBinding; TOOL_COUNT],
) {
    // Archive via patch hides from default list and appears with include_archived.
    run(
        tools,
        json!({"action": "patch", "slug": "food-safety", "archived": true}),
    )
    .await
    .expect("archive");
    let active_only: serde_json::Value =
        serde_json::from_str(&run(tools, json!({"action": "list"})).await.unwrap()).unwrap();
    assert_eq!(active_only["items"], json!([]));
    let with_archived: serde_json::Value = serde_json::from_str(
        &run(tools, json!({"action": "list", "include_archived": true}))
            .await
            .expect("list with archived"),
    )
    .unwrap();
    assert_eq!(with_archived["items"][0]["archived"], true);

    // Invalid and inapplicable inputs are refused cleanly.
    assert!(
        run(tools, json!({"action": "patch", "slug": "food-safety"}))
            .await
            .is_err()
    );
    assert!(
        run(
            tools,
            json!({"action": "patch", "slug": "food-safety", "pinned": false, "blocks": []})
        )
        .await
        .is_err()
    );
    assert!(
        run(
            tools,
            json!({"action": "delete", "slug": "food-safety", "expected_revision": 1})
        )
        .await
        .is_err()
    );
    assert!(
        run(
            tools,
            json!({"action": "append", "slug": "food-safety", "block_id": "verdicts"})
        )
        .await
        .is_err()
    );

    let deleted: serde_json::Value = serde_json::from_str(
        &run(tools, json!({"action": "delete", "slug": "food-safety"}))
            .await
            .expect("delete"),
    )
    .unwrap();
    assert_eq!(deleted["action"], "delete");
    assert_eq!(deleted["deleted"], true);
    assert!(turned_off(TOOL).contains("library is turned off"));
}
