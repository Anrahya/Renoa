//! Library entity and model tests against a deterministic Host stub.

use std::sync::Mutex;

use gpui_kit::{AppContext as _, Entity, TestAppContext};
use renoa_rcp_wire::HostMethod;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{
    Library,
    model::{Block, BoardKind, LibraryToolEvent, UpdatedBy, format_amount, is_valid_slug},
};
use crate::{
    link::{Command, host::Answer},
    sheets::Loaded,
};

struct Scripted {
    lib: Entity<Library>,
    asked: mpsc::UnboundedReceiver<Command>,
}

impl Scripted {
    fn open(cx: &mut TestAppContext) -> Self {
        let (commands, asked) = mpsc::unbounded_channel();
        let lib = cx.new(|cx| Library::new(commands, Vec::new(), cx));
        lib.update(cx, |lib, cx| lib.set_linked(true, cx));
        Self { lib, asked }
    }

    fn serve(
        &mut self,
        cx: &mut TestAppContext,
        answer: impl Fn(HostMethod, &str, Option<&str>) -> Answer<String>,
    ) {
        loop {
            cx.run_until_parked();
            let mut served = false;
            while let Ok(command) = self.asked.try_recv() {
                if let Command::Host(call) = command {
                    served = true;
                    let _ =
                        call.answered
                            .send(answer(call.method, &call.path, call.body.as_deref()));
                }
            }
            if !served {
                return;
            }
        }
    }
}

fn page_one_json(next_cursor: Option<&str>) -> String {
    serde_json::json!({
        "items": [{
            "slug": "shopping-cart",
            "title": "Shopping Cart",
            "subtitle": "Weekly groceries",
            "kind": "living",
            "pinned": true,
            "archived": false,
            "revision": "b1:1",
            "agent_id": null,
            "updated_by": "agent",
            "block_count": 1,
            "created_at_ms": 1_700_000_000_000_i64,
            "updated_at_ms": 1_700_000_100_000_i64
        }],
        "next_cursor": next_cursor
    })
    .to_string()
}

fn page_two_json() -> String {
    serde_json::json!({
        "items": [{
            "slug": "ipo-brief",
            "title": "IPO Brief",
            "subtitle": "Research snapshot",
            "kind": "brief",
            "pinned": false,
            "archived": false,
            "revision": "b2:1",
            "agent_id": null,
            "updated_by": "agent",
            "block_count": 2,
            "created_at_ms": 1_700_000_000_000_i64,
            "updated_at_ms": 1_700_000_050_000_i64
        }],
        "next_cursor": null
    })
    .to_string()
}

fn board_json(revision: &str, checked: bool, updated_by: &str) -> String {
    serde_json::json!({
        "slug": "shopping-cart",
        "title": "Shopping Cart",
        "subtitle": "Weekly groceries",
        "kind": "living",
        "pinned": true,
        "archived": false,
        "revision": revision,
        "agent_id": null,
        "updated_by": updated_by,
        "blocks": [{
            "type": "checklist",
            "id": "groceries",
            "title": "Groceries",
            "currency": "INR",
            "items": [{
                "id": "milk",
                "label": "Milk",
                "meta": "2L",
                "amount": 120.0,
                "checked": checked
            }]
        }],
        "created_at_ms": 1_700_000_000_000_i64,
        "updated_at_ms": 1_700_000_100_000_i64
    })
    .to_string()
}

#[test]
fn tool_output_parser_accepts_mutations_and_rejects_reads_and_bad_slugs() {
    let append = r#"{"action":"append","slug":"shopping-cart","title":"Shopping Cart","kind":"living","revision":"b1:2","block_count":1,"updated_by":"agent","block_id":"groceries","item_label":"Oats"}"#;
    let parsed = LibraryToolEvent::parse_tool_output(append).expect("append parses");
    assert_eq!(parsed.slug, "shopping-cart");
    assert_eq!(parsed.headline(), "Updated Shopping Cart");
    assert_eq!(parsed.detail().as_deref(), Some("Added Oats"));
    assert!(!parsed.is_deleted());

    let deleted = r#"{"action":"delete","slug":"shopping-cart","deleted":true}"#;
    let parsed_del = LibraryToolEvent::parse_tool_output(deleted).expect("delete parses");
    assert!(parsed_del.is_deleted());
    assert_eq!(parsed_del.headline(), "Removed shopping-cart");

    // Non-deleted delete, read-only list/get, and malformed slugs are ignored.
    assert!(
        LibraryToolEvent::parse_tool_output(r#"{"action":"delete","slug":"x","deleted":false}"#)
            .is_none()
    );
    assert!(LibraryToolEvent::parse_tool_output(r#"{"items":[],"next_cursor":null}"#).is_none());
    assert!(
        LibraryToolEvent::parse_tool_output(r#"{"action":"upsert","slug":"../escape"}"#).is_none()
    );

    assert!(is_valid_slug("shopping-cart"));
    assert!(is_valid_slug("q4-2026"));
    assert!(is_valid_slug("meal--plan"));
    assert!(!is_valid_slug(""));
    assert!(!is_valid_slug("Upper"));
    assert!(!is_valid_slug("-leading"));
    assert!(!is_valid_slug("trailing-"));
    assert_eq!(format_amount(120.0, Some("INR")), "₹120");
    assert_eq!(format_amount(12.5, Some("USD")), "$12.50");
}

#[gpui_kit::test]
fn paginated_list_auto_opens_first_board_and_loads_more_pages(cx: &mut TestAppContext) {
    let mut scripted = Scripted::open(cx);
    scripted.serve(cx, |method, path, _| {
        assert_eq!(method, HostMethod::Get);
        match path {
            "/v1/host/library" => {
                Answer::Said(page_one_json(Some("0:1:1700000100000:shopping-cart")))
            }
            "/v1/host/library/shopping-cart" => Answer::Said(board_json("b1:1", false, "agent")),
            _ => panic!("unexpected path: {path}"),
        }
    });

    scripted.lib.read_with(cx, |lib, _| {
        assert_eq!(lib.active_count(), 1);
        assert_eq!(
            lib.selected_board().map(|b| b.slug.as_str()),
            Some("shopping-cart")
        );
        assert_eq!(
            lib.next_cursor.as_deref(),
            Some("0:1:1700000100000:shopping-cart")
        );
    });

    scripted.lib.update(cx, |lib, cx| lib.load_more(cx));
    scripted.serve(cx, |method, path, _| {
        assert_eq!(method, HostMethod::Get);
        assert_eq!(
            path,
            "/v1/host/library/after/0:1:1700000100000:shopping-cart"
        );
        Answer::Said(page_two_json())
    });

    scripted.lib.read_with(cx, |lib, _| {
        assert_eq!(lib.active_count(), 2);
        assert!(lib.next_cursor.is_none());
        let Loaded::Ready(items) = &lib.list else {
            panic!("list ready");
        };
        assert_eq!(items[0].kind, BoardKind::Living);
        assert_eq!(items[1].slug, "ipo-brief");
        assert_eq!(items[1].kind, BoardKind::Brief);
    });

    // Polling after Load more preserves both loaded pages instead of collapsing back to page 1.
    scripted.lib.update(cx, |lib, cx| lib.read_list(cx));
    scripted.serve(cx, |method, path, _| {
        assert_eq!(method, HostMethod::Get);
        match path {
            "/v1/host/library" => {
                Answer::Said(page_one_json(Some("0:1:1700000100000:shopping-cart")))
            }
            "/v1/host/library/after/0:1:1700000100000:shopping-cart" => {
                Answer::Said(page_two_json())
            }
            other => panic!("unexpected path: {other}"),
        }
    });
    scripted.lib.read_with(cx, |lib, _| {
        assert_eq!(lib.active_count(), 2, "second page survives poll");
        assert!(lib.next_cursor.is_none());
    });
}

#[gpui_kit::test]
fn toggle_item_sends_idempotent_operation_id_and_expected_revision(cx: &mut TestAppContext) {
    let mut scripted = Scripted::open(cx);
    scripted.serve(cx, |_, path, _| match path {
        "/v1/host/library" => Answer::Said(page_one_json(None)),
        "/v1/host/library/shopping-cart" => Answer::Said(board_json("b1:1", false, "agent")),
        _ => Answer::Missing,
    });

    // First attempt loses connection: optimistic check must revert and keep operation_id.
    let op_ids = Mutex::new(Vec::new());
    scripted.lib.update(cx, |lib, cx| {
        lib.toggle_item("groceries".to_owned(), "milk".to_owned(), true, cx);
    });
    // Optimistically checked before Host responds.
    scripted.lib.read_with(cx, |lib, _| {
        let board = lib.selected_board().expect("board open");
        let Block::Checklist { items, .. } = &board.blocks[0] else {
            panic!("checklist");
        };
        assert!(items[0].checked, "optimistically checked immediately");
    });

    scripted.serve(cx, |method, path, body| {
        assert_eq!(method, HostMethod::Post);
        assert_eq!(path, "/v1/host/library/shopping-cart/patch");
        let parsed: serde_json::Value = serde_json::from_str(body.unwrap()).unwrap();
        assert_eq!(parsed["expected_revision"], "b1:1");
        assert_eq!(parsed["toggle_item"]["checked"], true);
        let op = Uuid::parse_str(parsed["operation_id"].as_str().unwrap()).unwrap();
        op_ids.lock().unwrap().push(op);
        Answer::Lost
    });

    // Reverted back to unchecked on Lost.
    scripted.lib.read_with(cx, |lib, _| {
        let board = lib.selected_board().expect("board open");
        let Block::Checklist { items, .. } = &board.blocks[0] else {
            panic!("checklist");
        };
        assert!(!items[0].checked, "reverted on lost connection");
        assert!(lib.notice.is_some());
    });

    // Retry reuses the exact same operation_id and settles with Owner attribution.
    scripted.lib.update(cx, |lib, cx| {
        lib.toggle_item("groceries".to_owned(), "milk".to_owned(), true, cx);
    });
    scripted.serve(cx, |_, _, body| {
        let parsed: serde_json::Value = serde_json::from_str(body.unwrap()).unwrap();
        let op = Uuid::parse_str(parsed["operation_id"].as_str().unwrap()).unwrap();
        op_ids.lock().unwrap().push(op);
        Answer::Said(board_json("b1:2", true, "owner"))
    });

    let recorded = op_ids.into_inner().unwrap();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0], recorded[1], "retry must reuse operation_id");

    scripted.lib.read_with(cx, |lib, _| {
        let board = lib.selected_board().expect("board open");
        assert_eq!(board.revision, "b1:2");
        assert_eq!(board.updated_by, UpdatedBy::Owner);
        assert!(lib.pending_ops.is_empty());
    });
}

#[gpui_kit::test]
fn revision_conflict_reloads_latest_board_and_shows_notice(cx: &mut TestAppContext) {
    let mut scripted = Scripted::open(cx);
    scripted.serve(cx, |_, path, _| match path {
        "/v1/host/library" => Answer::Said(page_one_json(None)),
        "/v1/host/library/shopping-cart" => Answer::Said(board_json("b1:1", false, "agent")),
        _ => Answer::Missing,
    });

    scripted.lib.update(cx, |lib, cx| {
        lib.toggle_item("groceries".to_owned(), "milk".to_owned(), true, cx);
    });
    scripted.serve(cx, |method, path, _| match (method, path) {
        (HostMethod::Post, "/v1/host/library/shopping-cart/patch") => Answer::Conflict,
        (HostMethod::Get, "/v1/host/library/shopping-cart") => {
            Answer::Said(board_json("b1:3", false, "agent"))
        }
        (HostMethod::Get, "/v1/host/library") => Answer::Said(page_one_json(None)),
        other => panic!("unexpected call: {other:?}"),
    });

    scripted.lib.read_with(cx, |lib, _| {
        let board = lib.selected_board().expect("reloaded board");
        assert_eq!(board.revision, "b1:3");
        assert!(
            lib.notice
                .as_deref()
                .is_some_and(|n| n.contains("reloaded")),
            "conflict notice shown"
        );
    });
}

#[gpui_kit::test]
fn delete_requires_two_steps_and_live_refresh_reloads_open_board(cx: &mut TestAppContext) {
    let mut scripted = Scripted::open(cx);
    scripted.serve(cx, |_, path, _| match path {
        "/v1/host/library" => Answer::Said(page_one_json(None)),
        "/v1/host/library/shopping-cart" => Answer::Said(board_json("b1:1", false, "agent")),
        _ => Answer::Missing,
    });

    // Live refresh reloads both list and currently open board immediately.
    let calls = Mutex::new(Vec::new());
    scripted.lib.update(cx, |lib, cx| {
        lib.refresh_live(Some("shopping-cart"), false, cx);
    });
    scripted.serve(cx, |method, path, _| {
        calls.lock().unwrap().push((method, path.to_owned()));
        match path {
            "/v1/host/library" => Answer::Said(page_one_json(None)),
            "/v1/host/library/shopping-cart" => Answer::Said(board_json("b1:4", true, "agent")),
            _ => Answer::Missing,
        }
    });
    let seen = calls.into_inner().unwrap();
    assert!(seen.contains(&(HostMethod::Get, "/v1/host/library".to_owned())));
    assert!(seen.contains(&(HostMethod::Get, "/v1/host/library/shopping-cart".to_owned())));
    scripted.lib.read_with(cx, |lib, _| {
        assert_eq!(lib.selected_board().unwrap().revision, "b1:4");
    });

    // First delete click only arms confirmation with the displayed revision without calling Host.
    scripted.lib.update(cx, |lib, cx| lib.request_delete(cx));
    scripted.serve(cx, |_, path, _| panic!("first click must not call {path}"));
    assert_eq!(
        scripted
            .lib
            .read_with(cx, |lib, _| lib.confirm_delete.clone()),
        Some(("shopping-cart".to_owned(), "b1:4".to_owned()))
    );

    // Second delete click gets 409 Conflict -> reloads newer revision and requires re-confirmation.
    scripted.lib.update(cx, |lib, cx| lib.request_delete(cx));
    scripted.serve(cx, |method, path, body| match (method, path) {
        (HostMethod::Post, "/v1/host/library/shopping-cart/delete") => {
            let parsed: serde_json::Value = serde_json::from_str(body.unwrap()).unwrap();
            assert_eq!(parsed["expected_revision"], "b1:4");
            Answer::Conflict
        }
        (HostMethod::Get, "/v1/host/library/shopping-cart") => {
            Answer::Said(board_json("b1:5", true, "agent"))
        }
        (HostMethod::Get, "/v1/host/library") => Answer::Said(page_one_json(None)),
        other => panic!("unexpected call: {other:?}"),
    });
    scripted.lib.read_with(cx, |lib, _| {
        assert_eq!(lib.selected_board().unwrap().revision, "b1:5");
        assert!(lib.confirm_delete.is_none());
        assert!(lib.notice.is_some());
    });

    // Re-arm and confirm against b1:5 deletes with operation_id + expected_revision.
    scripted.lib.update(cx, |lib, cx| lib.request_delete(cx));
    scripted.lib.update(cx, |lib, cx| lib.request_delete(cx));
    let deleted_body = Mutex::new(None);
    scripted.serve(cx, |method, path, body| {
        assert_eq!(method, HostMethod::Post);
        assert_eq!(path, "/v1/host/library/shopping-cart/delete");
        *deleted_body.lock().unwrap() = body.map(str::to_owned);
        Answer::Said(r#"{"slug":"shopping-cart","deleted":true}"#.to_owned())
    });
    let body: serde_json::Value =
        serde_json::from_str(&deleted_body.into_inner().unwrap().unwrap()).unwrap();
    assert!(Uuid::parse_str(body["operation_id"].as_str().unwrap()).is_ok());
    assert_eq!(body["expected_revision"], "b1:5");
    scripted.lib.read_with(cx, |lib, _| {
        assert_eq!(lib.active_count(), 0);
        assert!(lib.selected_board().is_none());
    });
}

#[gpui_kit::test]
fn rapid_successive_toggles_serialize_and_chain_revisions_without_conflict(
    cx: &mut TestAppContext,
) {
    let two_item_board = |rev: &str, milk: bool, eggs: bool| {
        serde_json::json!({
            "slug": "shopping-cart",
            "title": "Shopping Cart",
            "subtitle": "Weekly groceries",
            "kind": "living",
            "pinned": true,
            "archived": false,
            "revision": rev,
            "agent_id": null,
            "updated_by": "owner",
            "blocks": [{
                "type": "checklist",
                "id": "groceries",
                "title": "Groceries",
                "currency": "INR",
                "items": [
                    { "id": "milk", "label": "Milk", "checked": milk },
                    { "id": "eggs", "label": "Eggs", "checked": eggs }
                ]
            }],
            "created_at_ms": 1_700_000_000_000_i64,
            "updated_at_ms": 1_700_000_100_000_i64
        })
        .to_string()
    };

    let mut scripted = Scripted::open(cx);
    scripted.serve(cx, |_, path, _| match path {
        "/v1/host/library" => Answer::Said(page_one_json(None)),
        "/v1/host/library/shopping-cart" => Answer::Said(two_item_board("b1:1", false, false)),
        _ => Answer::Missing,
    });

    // Fire two toggles back-to-back before the first Host call returns.
    scripted.lib.update(cx, |lib, cx| {
        lib.toggle_item("groceries".to_owned(), "milk".to_owned(), true, cx);
        lib.toggle_item("groceries".to_owned(), "eggs".to_owned(), true, cx);
    });

    let seen_revs = Mutex::new(Vec::new());
    scripted.serve(cx, |method, path, body| {
        assert_eq!(method, HostMethod::Post);
        assert_eq!(path, "/v1/host/library/shopping-cart/patch");
        let parsed: serde_json::Value = serde_json::from_str(body.unwrap()).unwrap();
        let rev = parsed["expected_revision"].as_str().unwrap().to_owned();
        let item_id = parsed["toggle_item"]["item_id"]
            .as_str()
            .unwrap()
            .to_owned();
        seen_revs
            .lock()
            .unwrap()
            .push((item_id.clone(), rev.clone()));
        match (item_id.as_str(), rev.as_str()) {
            ("milk", "b1:1") => Answer::Said(two_item_board("b1:2", true, false)),
            ("eggs", "b1:2") => Answer::Said(two_item_board("b1:3", true, true)),
            other => panic!("unexpected revision chain: {other:?}"),
        }
    });

    assert_eq!(
        seen_revs.into_inner().unwrap(),
        vec![
            ("milk".to_owned(), "b1:1".to_owned()),
            ("eggs".to_owned(), "b1:2".to_owned()),
        ]
    );
    scripted.lib.read_with(cx, |lib, _| {
        let board = lib.selected_board().expect("board open");
        assert_eq!(board.revision, "b1:3");
        assert!(lib.notice.is_none());
        let Block::Checklist { items, .. } = &board.blocks[0] else {
            panic!("checklist");
        };
        assert!(items[0].checked && items[1].checked);
    });
}

#[gpui_kit::test]
fn failed_checklist_add_preserves_draft_for_restore(cx: &mut TestAppContext) {
    let mut scripted = Scripted::open(cx);
    scripted.serve(cx, |_, path, _| match path {
        "/v1/host/library" => Answer::Said(page_one_json(None)),
        "/v1/host/library/shopping-cart" => Answer::Said(board_json("b1:1", false, "agent")),
        _ => Answer::Missing,
    });

    scripted.lib.update(cx, |lib, cx| {
        lib.add_checklist_item("groceries".to_owned(), "Decaf coffee".to_owned(), cx);
    });
    scripted.serve(cx, |_, _, _| Answer::Lost);

    scripted.lib.read_with(cx, |lib, _| {
        assert_eq!(
            lib.restore_drafts.get("groceries").map(String::as_str),
            Some("Decaf coffee")
        );
        assert!(lib.notice.is_some());
    });
}

#[gpui_kit::test]
fn failed_patch_on_one_board_still_dispatches_queued_edit_for_another_board(
    cx: &mut TestAppContext,
) {
    let other_board = |rev: &str, checked: bool| {
        serde_json::json!({
            "slug": "ipo-brief",
            "title": "IPO Brief",
            "subtitle": "Research snapshot",
            "kind": "brief",
            "pinned": false,
            "archived": false,
            "revision": rev,
            "agent_id": null,
            "updated_by": "owner",
            "blocks": [{
                "type": "checklist",
                "id": "tasks",
                "title": "Tasks",
                "items": [{ "id": "read", "label": "Read S-1", "checked": checked }]
            }],
            "created_at_ms": 1_700_000_000_000_i64,
            "updated_at_ms": 1_700_000_100_000_i64
        })
        .to_string()
    };

    let mut scripted = Scripted::open(cx);
    scripted.serve(cx, |_, path, _| match path {
        "/v1/host/library" => Answer::Said(page_one_json(None)),
        "/v1/host/library/shopping-cart" => Answer::Said(board_json("b1:1", false, "agent")),
        _ => Answer::Missing,
    });

    // Start a failing patch on shopping-cart (leave it in flight).
    scripted.lib.update(cx, |lib, cx| {
        lib.add_checklist_item("groceries".to_owned(), "Will fail".to_owned(), cx);
    });
    cx.run_until_parked();
    let first_call = match scripted.asked.try_recv().expect("first patch call") {
        Command::Host(call) => call,
        other => panic!("expected Host call, got {other:?}"),
    };
    assert_eq!(first_call.path, "/v1/host/library/shopping-cart/patch");

    // Switch to ipo-brief while shopping-cart patch is still in flight, load it, and toggle an item.
    scripted.lib.update(cx, |lib, cx| {
        lib.open_board("ipo-brief".to_owned(), cx);
    });
    scripted.serve(cx, |_, path, _| match path {
        "/v1/host/library/ipo-brief" => Answer::Said(other_board("b2:1", false)),
        other => panic!("unexpected path: {other}"),
    });
    scripted.lib.update(cx, |lib, cx| {
        lib.toggle_item("tasks".to_owned(), "read".to_owned(), true, cx);
    });

    // Reject the first board's patch; the second board's queued edit must still dispatch.
    let _ = first_call.answered.send(Answer::Later);
    let patched_other = Mutex::new(false);
    scripted.serve(cx, |method, path, _| match (method, path) {
        (HostMethod::Post, "/v1/host/library/ipo-brief/patch") => {
            *patched_other.lock().unwrap() = true;
            Answer::Said(other_board("b2:2", true))
        }
        other => panic!("unexpected call: {other:?}"),
    });

    assert!(
        *patched_other.lock().unwrap(),
        "queued patch for ipo-brief must not be stranded after shopping-cart failure"
    );
    scripted.lib.read_with(cx, |lib, _| {
        assert_eq!(lib.selected_board().unwrap().revision, "b2:2");
    });
}

#[gpui_kit::test]
fn poll_reloads_open_board_when_edited_or_deleted_on_another_device(cx: &mut TestAppContext) {
    let mut scripted = Scripted::open(cx);
    scripted.serve(cx, |_, path, _| match path {
        "/v1/host/library" => Answer::Said(page_one_json(None)),
        "/v1/host/library/shopping-cart" => Answer::Said(board_json("b1:1", false, "agent")),
        _ => Answer::Missing,
    });
    scripted.lib.read_with(cx, |lib, _| {
        assert_eq!(lib.selected_board().unwrap().revision, "b1:1");
    });

    // Simulate an edit from another device (e.g. phone): list returns revision b1:2.
    let updated_page = page_one_json(None).replace("\"b1:1\"", "\"b1:2\"");
    scripted.lib.update(cx, |lib, cx| lib.read_list(cx));
    scripted.serve(cx, |method, path, _| {
        assert_eq!(method, HostMethod::Get);
        match path {
            "/v1/host/library" => Answer::Said(updated_page.clone()),
            "/v1/host/library/shopping-cart" => Answer::Said(board_json("b1:2", true, "owner")),
            other => panic!("unexpected path: {other}"),
        }
    });
    scripted.lib.read_with(cx, |lib, _| {
        let board = lib.selected_board().expect("auto-reloaded board");
        assert_eq!(board.revision, "b1:2");
        let Block::Checklist { items, .. } = &board.blocks[0] else {
            panic!("checklist");
        };
        assert!(items[0].checked, "phone edit appears automatically");
    });

    // Simulate deleting the open board while another board remains: desktop must keep
    // the removal notice visible and NOT silently auto-select the other board.
    scripted.lib.update(cx, |lib, cx| lib.read_list(cx));
    scripted.serve(cx, |_, path, _| match path {
        "/v1/host/library" => Answer::Said(page_two_json()),
        other => panic!("unexpected path: {other}"),
    });
    scripted.lib.read_with(cx, |lib, _| {
        assert!(
            lib.selected_board().is_none(),
            "must not silently switch to another board when the open board is deleted elsewhere"
        );
        assert!(
            lib.notice
                .as_deref()
                .is_some_and(|n| n.contains("removed elsewhere"))
        );
    });
}
