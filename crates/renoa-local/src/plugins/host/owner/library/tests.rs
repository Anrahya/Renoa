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

    assert_eq!(
        run(&tools, json!({"action": "list"})).await.unwrap(),
        "Library is empty."
    );

    let saved = run(
        &tools,
        json!({
            "action": "upsert",
            "slug": "food-safety",
            "title": "Food Safety",
            "subtitle": "Weekly pesticide lab verdicts",
            "kind": "reused",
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
    .expect("upsert");
    assert!(saved.contains("[Food Safety](renoa-library:food-safety)"));
    assert!(saved.contains("rev 1"));

    // Weekly routine appends a verdict by stable id without rewriting the whole board.
    let appended = run(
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
    .expect("append entry");
    assert!(appended.contains("rev 2"));

    // List & get show the board and entry.
    let listed = run(&tools, json!({"action": "list"})).await.expect("list");
    assert!(listed.contains("[Food Safety](renoa-library:food-safety)"));
    assert!(listed.contains("[pinned]"));

    let fetched = run(&tools, json!({"action": "get", "slug": "food-safety"}))
        .await
        .expect("get");
    assert!(fetched.contains("Everest Kashmiri Lal Chilli"));

    // Archive via patch hides from default list and appears with include_archived.
    run(
        &tools,
        json!({"action": "patch", "slug": "food-safety", "archived": true}),
    )
    .await
    .expect("archive");
    assert_eq!(
        run(&tools, json!({"action": "list"})).await.unwrap(),
        "Library is empty."
    );
    let with_archived = run(&tools, json!({"action": "list", "include_archived": true}))
        .await
        .expect("list with archived");
    assert!(with_archived.contains("[archived]"));

    // Invalid and inapplicable inputs are refused cleanly.
    assert!(
        run(&tools, json!({"action": "patch", "slug": "food-safety"}))
            .await
            .is_err()
    );
    assert!(
        run(
            &tools,
            json!({"action": "patch", "slug": "food-safety", "pinned": false, "blocks": []})
        )
        .await
        .is_err()
    );
    assert!(
        run(
            &tools,
            json!({"action": "delete", "slug": "food-safety", "expected_revision": 1})
        )
        .await
        .is_err()
    );
    assert!(
        run(
            &tools,
            json!({"action": "append", "slug": "food-safety", "block_id": "verdicts"})
        )
        .await
        .is_err()
    );

    let deleted = run(&tools, json!({"action": "delete", "slug": "food-safety"}))
        .await
        .expect("delete");
    assert!(deleted.contains("Deleted"));
    assert!(turned_off(TOOL).contains("library is turned off"));
}
