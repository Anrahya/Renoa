use std::collections::BTreeSet;

use renoa_rcp_wire::HostMethod::{self, Delete, Get, Post, Put};

use super::{Operation, reject_delete_body, resolve};

/// Exhaustive on purpose: a new operation must be named here and routed below.
fn name(operation: &Operation) -> &'static str {
    match operation {
        Operation::Observe => "observe",
        Operation::AgentOptions => "agent_options",
        Operation::AgentDefinition(_) => "agent_definition",
        Operation::AgentCreate => "agent_create",
        Operation::AppearanceRead(_) => "appearance_read",
        Operation::PictureRead(_) => "picture_read",
        Operation::PictureSet(_) => "picture_set",
        Operation::HeartbeatRead(_) => "heartbeat_read",
        Operation::HeartbeatSet(_) => "heartbeat_set",
        Operation::AppsList(_) => "apps_list",
        Operation::AppSet(..) => "app_set",
        Operation::AppAuthorize(..) => "app_authorize",
        Operation::ProfileRead => "profile_read",
        Operation::ProfileReplace => "profile_replace",
        Operation::MemoryRead => "memory_read",
        Operation::DictationToken => "dictation_token",
        Operation::DiscordStatus => "discord_status",
        Operation::DiscordInspect => "discord_inspect",
        Operation::DiscordConnect => "discord_connect",
        Operation::DiscordChannels => "discord_channels",
        Operation::DiscordBind => "discord_bind",
        Operation::AutomationEnabled(_) => "automation_enabled",
        Operation::AutomationRun(_) => "automation_run",
        Operation::MainAgentSet => "main_agent_set",
        Operation::FeedList(None) => "feed_list",
        Operation::FeedList(Some(_)) => "feed_list_before",
        Operation::FeedSee => "feed_see",
        Operation::FeedDismiss(_) => "feed_dismiss",
        Operation::UploadStart(_) => "upload_start",
        Operation::UploadPart(..) => "upload_part",
        Operation::ShareDescribe(_) => "share_describe",
        Operation::SharePart(..) => "share_part",
        Operation::SitesList => "sites_list",
        Operation::SiteUnpublish(_) => "site_unpublish",
        Operation::LiveAppsList => "live_apps_list",
        Operation::LiveAppStop(_) => "live_app_stop",
        Operation::LibraryList(None) => "library_list",
        Operation::LibraryList(Some(_)) => "library_list_after",
        Operation::LibraryGet(_) => "library_get",
        Operation::LibraryUpsert(_) => "library_upsert",
        Operation::LibraryPatch(_) => "library_patch",
        Operation::LibraryDelete(_) => "library_delete",
        Operation::SecretsList => "secrets_list",
        Operation::SecretsCreate => "secrets_create",
        Operation::SecretsDelete(_) => "secrets_delete",
    }
}

fn status(method: HostMethod, path: &str) -> u16 {
    resolve(method, path).expect_err("no operation").status
}

/// One route to each operation, with the operation's name.
fn routes() -> Vec<(HostMethod, String, &'static str)> {
    let id = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
    let mut routes = vec![
        (Get, "/v1/host".to_owned(), "observe"),
        (Get, "/v1/host/agents/options".to_owned(), "agent_options"),
        (Get, format!("/v1/host/agents/{id}"), "agent_definition"),
        (Post, "/v1/host/agents".to_owned(), "agent_create"),
        (
            Get,
            format!("/v1/host/agents/{id}/appearance"),
            "appearance_read",
        ),
        (Get, format!("/v1/host/agents/{id}/picture"), "picture_read"),
        (Put, format!("/v1/host/agents/{id}/picture"), "picture_set"),
        (
            Get,
            format!("/v1/host/agents/{id}/heartbeat"),
            "heartbeat_read",
        ),
        (
            Put,
            format!("/v1/host/agents/{id}/heartbeat"),
            "heartbeat_set",
        ),
        (Get, format!("/v1/host/agents/{id}/apps"), "apps_list"),
        (
            Post,
            format!("/v1/host/agents/{id}/apps/agentmail/enabled"),
            "app_set",
        ),
        (
            Post,
            format!("/v1/host/agents/{id}/apps/agentmail/authorize"),
            "app_authorize",
        ),
        (Get, "/v1/host/profile".to_owned(), "profile_read"),
        (Put, "/v1/host/profile".to_owned(), "profile_replace"),
        (Get, "/v1/host/memory".to_owned(), "memory_read"),
        (
            Post,
            "/v1/host/dictation/token".to_owned(),
            "dictation_token",
        ),
        (Get, "/v1/host/discord".to_owned(), "discord_status"),
        (
            Post,
            "/v1/host/discord/inspection".to_owned(),
            "discord_inspect",
        ),
        (
            Post,
            "/v1/host/discord/connection".to_owned(),
            "discord_connect",
        ),
        (
            Get,
            "/v1/host/discord/channels".to_owned(),
            "discord_channels",
        ),
        (Post, "/v1/host/discord/bindings".to_owned(), "discord_bind"),
        (
            Post,
            format!("/v1/host/automations/{id}/enabled"),
            "automation_enabled",
        ),
        (
            Post,
            format!("/v1/host/automations/{id}/run"),
            "automation_run",
        ),
        (Post, "/v1/host/main-agent".to_owned(), "main_agent_set"),
        (Get, "/v1/host/feed".to_owned(), "feed_list"),
        (
            Get,
            "/v1/host/feed/before/120".to_owned(),
            "feed_list_before",
        ),
        (Post, "/v1/host/feed/seen".to_owned(), "feed_see"),
        (
            Post,
            format!("/v1/host/feed/items/{id}/dismissal"),
            "feed_dismiss",
        ),
        (Put, format!("/v1/host/uploads/{id}"), "upload_start"),
        (Put, format!("/v1/host/uploads/{id}/parts/0"), "upload_part"),
        (Get, format!("/v1/host/shares/{id}"), "share_describe"),
        (Get, format!("/v1/host/shares/{id}/parts/0"), "share_part"),
        (Get, "/v1/host/sites".to_owned(), "sites_list"),
        (
            Post,
            "/v1/host/sites/demo/unpublish".to_owned(),
            "site_unpublish",
        ),
        (Get, "/v1/host/apps".to_owned(), "live_apps_list"),
        (Get, "/v1/host/secrets".to_owned(), "secrets_list"),
        (Post, "/v1/host/secrets".to_owned(), "secrets_create"),
        (Delete, format!("/v1/host/secrets/{id}"), "secrets_delete"),
        (Post, "/v1/host/apps/demo/stop".to_owned(), "live_app_stop"),
    ];
    routes.extend(library_routes());
    routes
}

fn library_routes() -> Vec<(HostMethod, String, &'static str)> {
    use HostMethod::{Get, Post, Put};
    vec![
        (Get, "/v1/host/library".to_owned(), "library_list"),
        (
            Get,
            "/v1/host/library/after/0:0:100:recipes".to_owned(),
            "library_list_after",
        ),
        (Get, "/v1/host/library/recipes".to_owned(), "library_get"),
        (Put, "/v1/host/library/recipes".to_owned(), "library_upsert"),
        (
            Post,
            "/v1/host/library/recipes/patch".to_owned(),
            "library_patch",
        ),
        (
            Post,
            "/v1/host/library/recipes/delete".to_owned(),
            "library_delete",
        ),
    ]
}

#[test]
fn every_operation_has_a_route_and_every_route_one_operation() {
    let mut reached = BTreeSet::new();
    for (method, path, expected) in &routes() {
        let operation = resolve(*method, path).expect("route resolves");
        assert_eq!(name(&operation), *expected, "{method:?} {path}");
        reached.insert(*expected);
    }
    let every_operation: BTreeSet<_> = [
        "observe",
        "agent_options",
        "agent_definition",
        "agent_create",
        "appearance_read",
        "picture_read",
        "picture_set",
        "heartbeat_read",
        "heartbeat_set",
        "apps_list",
        "app_set",
        "app_authorize",
        "profile_read",
        "profile_replace",
        "memory_read",
        "dictation_token",
        "discord_status",
        "discord_inspect",
        "discord_connect",
        "discord_channels",
        "discord_bind",
        "automation_enabled",
        "automation_run",
        "main_agent_set",
        "feed_list",
        "feed_list_before",
        "feed_see",
        "feed_dismiss",
        "upload_start",
        "upload_part",
        "share_describe",
        "share_part",
        "sites_list",
        "site_unpublish",
        "live_apps_list",
        "live_app_stop",
        "library_list",
        "library_list_after",
        "library_get",
        "library_upsert",
        "library_patch",
        "library_delete",
        "secrets_list",
        "secrets_create",
        "secrets_delete",
    ]
    .into_iter()
    .collect();
    assert_eq!(reached, every_operation);
}

#[test]
fn a_known_path_with_another_method_is_refused_and_an_unknown_path_is_not_found() {
    assert_eq!(status(Post, "/v1/host"), 405);
    assert_eq!(status(Get, "/v1/host/agents"), 405);
    assert_eq!(status(Put, "/v1/host/agents/options"), 405);
    assert_eq!(status(Put, "/v1/host/agents/a/appearance"), 405);
    assert_eq!(status(Post, "/v1/host/agents/a/picture"), 405);
    assert_eq!(status(Get, "/v1/host/discord/inspection"), 405);
    assert_eq!(status(Get, "/v1/host/dictation/token"), 405);
    assert_eq!(status(Get, "/v1/host/main-agent"), 405);
    assert_eq!(status(Post, "/v1/host/feed"), 405);
    assert_eq!(status(Get, "/v1/host/feed/seen"), 405);
    assert_eq!(status(Get, "/v1/host/automations/a/run"), 405);
    assert_eq!(status(Get, "/v1/host/uploads/a"), 405);
    assert_eq!(status(Post, "/v1/host/uploads/a/parts/0"), 405);
    assert_eq!(status(Put, "/v1/host/shares/a"), 405);
    assert_eq!(status(Post, "/v1/host/shares/a/parts/0"), 405);
    assert_eq!(
        status(Get, "/v1/host/agents/a/apps/agentmail/authorize"),
        405
    );
    assert_eq!(status(Post, "/v1/host/sites"), 405);
    assert_eq!(status(Get, "/v1/host/sites/demo/unpublish"), 405);
    assert_eq!(status(Post, "/v1/host/apps"), 405);
    assert_eq!(status(Get, "/v1/host/apps/demo/stop"), 405);
    assert_eq!(status(Post, "/v1/host/library"), 405);
    assert_eq!(status(Post, "/v1/host/library/recipes"), 405);
    assert_eq!(status(Get, "/v1/host/library/recipes/patch"), 405);
    assert_eq!(status(Get, "/v1/host/library/recipes/delete"), 405);
    assert_eq!(status(Put, "/v1/host/secrets"), 405);
    assert_eq!(
        status(Get, "/v1/host/secrets/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0"),
        405
    );
    assert_eq!(
        status(
            Post,
            "/v1/host/secrets/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0"
        ),
        405
    );
    assert_eq!(status(Get, "/v1/host/library/after/patch"), 405);
    assert_eq!(status(Get, "/v1/host/library/after/delete"), 405);
    assert_eq!(status(Post, "/v1/host/library/after/0:0:100:recipes"), 405);
    assert_eq!(
        name(&resolve(Post, "/v1/host/library/after/patch").expect("patch after")),
        "library_patch"
    );
    assert_eq!(
        name(&resolve(Post, "/v1/host/library/after/delete").expect("delete after")),
        "library_delete"
    );
    for path in [
        "/v1/hostile",
        "/v1/host/",
        "/v1/host/unknown",
        "/v1/host/agents/a/b",
        "/v1/host/automations/a/disabled",
        "/v1/host//agents",
        "/v1/identity/session",
        "/",
    ] {
        assert_eq!(status(Get, path), 404, "{path}");
    }
}

#[test]
fn delete_with_a_body_is_rejected_with_400_at_the_node() {
    let reply = reject_delete_body(Delete, Some("{}")).expect_err("DELETE body refused");
    assert_eq!(reply.status, 400);
    let body: serde_json::Value = serde_json::from_str(&reply.body).expect("refusal JSON");
    assert_eq!(body["code"], "invalid_request");
    assert!(reject_delete_body(Delete, None).is_ok());
    assert!(reject_delete_body(Delete, Some("")).is_err());
}
