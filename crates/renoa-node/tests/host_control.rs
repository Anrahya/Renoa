//! The owner's control of the Host through the whole path: a signed-in
//! browser, the coordinator that relays, and the node that answers from the
//! Host's own records.

#[allow(
    dead_code,
    unused_imports,
    reason = "the shared node fixture exposes helpers used by the other node suites"
)]
mod support;

use std::{
    future::Future,
    sync::Arc,
    time::{Duration, SystemTime},
};

use renoa_agent::{AgentEvent, AgentEventSink, BoxFuture, ContentBlock};
use renoa_control::BrowserSessions;
use renoa_kernel::AgentId;
use renoa_local::{
    AgentCreateRequest, AgentCreationOrigin, AgentCreator, AgentPresetId, AutomationMutation,
    AutomationRecord, AutomationSchedule, AutomationSpec, LocalHost, LocalHostAdapters,
    LocalModelConfiguration, LocalTurnOutcome, ModelProvider, RenameAgent, Speaker,
    TurnObservation,
};
use renoa_node::{NodeError, RenoaNode};
use renoa_protocol::PrincipalId;
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode};
use serde_json::{Value, json};
use support::TestSystem;
use tokio::{task::JoinHandle, time::timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const ORIGIN: &str = "http://localhost";

struct Quiet;

impl AgentEventSink for Quiet {
    fn emit(&self, _: AgentEvent) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// A signed-in browser of the Control Room.
struct Browser {
    client: Client,
    http: String,
    cookie: String,
}

impl Browser {
    async fn sign_in(system: &TestSystem, principal: PrincipalId) -> Self {
        let client = Client::new();
        let http = system.http_url();
        let token = BrowserSessions::open(system.files.path().join("control.sqlite"))
            .expect("session issuer")
            .create_pairing(principal, SystemTime::now() + Duration::from_mins(30))
            .await
            .expect("pairing code");
        let response = client
            .post(format!("{http}/v1/identity/pair"))
            .header("origin", ORIGIN)
            .json(&json!({"pairingToken": token, "browserNonce": "67".repeat(32)}))
            .send()
            .await
            .expect("pair")
            .error_for_status()
            .expect("paired");
        let cookie = response.headers()["set-cookie"]
            .to_str()
            .expect("cookie")
            .split(';')
            .next()
            .expect("cookie pair")
            .to_owned();
        Self {
            client,
            http,
            cookie,
        }
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.client
            .get(format!("{}{path}", self.http))
            .header("cookie", &self.cookie)
    }

    fn write(&self, method: Method, path: &str, origin: &str, body: &Value) -> RequestBuilder {
        self.client
            .request(method, format!("{}{path}", self.http))
            .header("origin", origin)
            .header("cookie", &self.cookie)
            .json(body)
    }

    async fn post(&self, path: &str, body: &Value) -> Response {
        self.write(Method::POST, path, ORIGIN, body)
            .send()
            .await
            .expect("POST")
    }

    async fn json_of(&self, path: &str) -> Value {
        self.get(path)
            .send()
            .await
            .expect("GET")
            .json()
            .await
            .expect("JSON")
    }
}

struct RunningNode {
    stop: CancellationToken,
    task: JoinHandle<Result<(), NodeError>>,
}

struct Fixture {
    system: TestSystem,
    host: Arc<LocalHost>,
    owner: PrincipalId,
    browser: Browser,
    node: Option<RunningNode>,
}

impl Fixture {
    /// The Host, the coordinator and a signed-in owner; no node yet.
    async fn new() -> Self {
        Self::with_setup(None, None, None).await
    }

    /// The same fixture with an optional site gateway origin, a remote
    /// credential/OAuth relay and an MCP adapter executable.
    async fn with_setup(
        site_origin: Option<&str>,
        oauth_relay: Option<(&str, &std::path::Path)>,
        mcp_adapter: Option<&std::path::Path>,
    ) -> Self {
        let system = TestSystem::start_with_browsers(ORIGIN).await;
        let root = system.files.path().join("home");
        let bridge = system.files.path().join("model.mjs");
        std::fs::write(&bridge, MODEL).expect("write model bridge");
        let mut adapters = LocalHostAdapters::new(mcp_adapter).with_site_origin(site_origin);
        if let Some((origin, credentials)) = oauth_relay {
            adapters = adapters.with_oauth_relay(origin, credentials);
        }
        let host = LocalHost::new(
            &root,
            LocalModelConfiguration::new(
                &bridge,
                vec![ModelProvider::Xai],
                ModelProvider::Xai,
                "fixture-model",
                root.join("credentials/models.sqlite3"),
            ),
            adapters,
        )
        .expect("assemble the Host");
        std::fs::write(root.join("credentials/models.sqlite3"), "").expect("credential file");
        let owner = system.principal_id();
        let browser = Browser::sign_in(&system, owner).await;
        Self {
            system,
            host: Arc::new(host),
            owner,
            browser,
            node: None,
        }
    }

    /// A Host with its node connected and reachable from the browser.
    async fn serving() -> Self {
        let mut fixture = Self::new().await;
        fixture.start_node().await;
        fixture
    }

    fn root(&self) -> std::path::PathBuf {
        self.system.files.path().join("home")
    }

    async fn start_node(&mut self) {
        let node = RenoaNode::open(
            self.system.url.clone(),
            self.system.enroll_node().await,
            Arc::clone(&self.host),
        )
        .expect("open node");
        let stop = CancellationToken::new();
        let task = tokio::spawn(node.run(stop.clone()));
        self.node = Some(RunningNode { stop, task });
        self.wait_until_served().await;
    }

    async fn stop_node(&mut self) {
        let node = self.node.take().expect("a running node");
        node.stop.cancel();
        node.task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
    }

    /// Until the Host answers an observation. A node that is still
    /// connecting, or a connection that is going away, answers with a refusal.
    async fn wait_until_served(&self) {
        for _ in 0..1000 {
            let observed = self.browser.get("/v1/host").send().await.expect("GET");
            if observed.status() == StatusCode::OK {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the Host never became reachable");
    }

    async fn close(mut self) {
        if self.node.is_some() {
            self.stop_node().await;
        }
        self.system.stop().await;
    }
}

async fn within<T>(test: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(60), test)
        .await
        .expect("the test timed out")
}

fn creation() -> Value {
    json!({
        "operation_id": Uuid::new_v4(),
        "name": "Desk",
        "instructions": "Carry out the owner creation proof.",
        "purpose": "Keep my desk in order.",
        "tools": ["read_file"],
        "connections": [],
        "preset_id": null,
        "automation": null,
        "behavior": null,
        "documents": {"soul": true, "user": true},
        "model": {"provider": "xai", "model": "fixture-model", "reasoning": "high"},
    })
}

#[tokio::test]
async fn owner_creation_is_usable_and_identical_retry_survives_a_lost_reply_and_node_restart() {
    within(Box::pin(async {
        let mut f = Fixture::serving().await;
        let options = f.browser.json_of("/v1/host/agents/options").await;
        assert_eq!(options["native_tools"].as_array().expect("tools").len(), 6);
        assert_eq!(options["default_model"]["provider"], "xai");
        assert_eq!(options["models"][0]["reasoning_levels"], json!(["high"]));

        let mut body = creation();
        body["instructions"] = json!("Follow the owner instructions. ".repeat(300));
        let first = f.browser.post("/v1/host/agents", &body).await;
        assert_eq!(first.status(), StatusCode::OK);
        let receipt: Value = first.json().await.expect("receipt");
        assert_eq!(receipt["operation_id"], body["operation_id"]);
        assert_eq!(receipt["record"]["created_via"], "management");
        assert_eq!(
            receipt["record"]["creator"]["principal_id"],
            f.owner.to_string(),
            "the creator is the owner the coordinator signed in"
        );
        let id = AgentId::from_uuid(
            Uuid::parse_str(receipt["record"]["id"].as_str().expect("agent id")).expect("uuid"),
        );
        let definition = f.browser.json_of(&format!("/v1/host/agents/{id}")).await;
        assert_eq!(definition, receipt["record"]);
        assert_eq!(
            definition["operational"]["instructions"],
            body["instructions"]
        );
        assert_eq!(definition["operational"]["purpose"], body["purpose"]);

        // The reply may be lost with the node's connection; the same request
        // finds the same receipt, and nothing is created twice.
        f.stop_node().await;
        f.start_node().await;
        let replayed = f.browser.post("/v1/host/agents", &body).await;
        assert_eq!(replayed.json::<Value>().await.expect("replay"), receipt);
        assert_eq!(f.host.list_agents().await.expect("agents").len(), 1);
        verify_execution(&f, id).await;

        let mut changed = body.clone();
        changed["name"] = "Other".into();
        let conflict = f.browser.post("/v1/host/agents", &changed).await;
        assert_eq!(conflict.status(), StatusCode::CONFLICT);
        let snapshot = f.browser.json_of("/v1/host").await;
        assert_eq!(snapshot["agents"].as_array().expect("agents").len(), 1);
        assert_eq!(
            f.browser.json_of("/v1/host/discord").await,
            json!({"status": "setup_required"})
        );
        verify_discord_setup_is_refused_locally(&f).await;
        f.close().await;
    }))
    .await;
}

/// Every refusal here is decided before Discord is contacted.
async fn verify_discord_setup_is_refused_locally(f: &Fixture) {
    let inspect = |origin: &str, token: &str| {
        f.browser
            .write(
                Method::POST,
                "/v1/host/discord/inspection",
                origin,
                &json!({"bot_token": token}),
            )
            .send()
    };
    assert_eq!(
        inspect("https://wrong.example", "fixture.token")
            .await
            .expect("foreign origin")
            .status(),
        StatusCode::FORBIDDEN
    );
    let refused = inspect(ORIGIN, "Bot fixture.token").await.expect("inspect");
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(
        refused.json::<Value>().await.expect("refusal")["code"],
        "discord_rejected"
    );
    let channels = f
        .browser
        .get("/v1/host/discord/channels")
        .send()
        .await
        .expect("channels");
    assert_eq!(channels.status(), StatusCode::CONFLICT);
    let connect = f
        .browser
        .post(
            "/v1/host/discord/connection",
            &json!({
                "operation_id": Uuid::new_v4(),
                "bot_token": "fixture.token",
                "guild_id": "10",
                "agent_id": Uuid::new_v4(),
            }),
        )
        .await;
    assert_eq!(connect.status(), StatusCode::CONFLICT);
    assert_eq!(
        connect.json::<Value>().await.expect("refusal")["message"],
        "The selected agent does not exist on this Host"
    );
    assert!(!f.root().join("credentials/discord.json").exists());
}

async fn verify_execution(f: &Fixture, id: AgentId) {
    let workspace = f.host.agent_workspace(id).await.expect("workspace");
    let session = f
        .host
        .ensure_agent_session(id, &workspace, Uuid::new_v4())
        .await
        .expect("session");
    let outcome = session
        .execute_turn_observed_with_cancellation(
            Uuid::new_v4(),
            vec![ContentBlock::text("Run the proof")],
            TurnObservation::now().expect("clock"),
            Arc::new(Quiet),
            CancellationToken::new(),
            Speaker::Unidentified,
        )
        .await
        .expect("turn");
    assert!(
        matches!(outcome, LocalTurnOutcome::Completed { ref output, .. } if output == "Owner-created agent ran."),
        "{outcome:?}"
    );
    let request: Value = serde_json::from_slice(
        &std::fs::read(f.system.files.path().join("request.json")).expect("request"),
    )
    .expect("request JSON");
    let tools: Vec<&str> = request["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name"))
        .collect();
    assert!(tools.contains(&"read_file"));
    assert!(tools.contains(&"plugin_manage"));
    assert!(!tools.contains(&"bash"));
}

#[tokio::test]
async fn unauthorized_and_invalid_creation_leave_no_agents_or_documents() {
    within(Box::pin(async {
        let f = Fixture::serving().await;
        let body = creation();
        let anonymous = Client::new();
        let post = |client: &Client, origin: &str, cookie: Option<&str>| {
            let mut request = client
                .post(format!("{}/v1/host/agents", f.browser.http))
                .header("origin", origin)
                .json(&body);
            if let Some(cookie) = cookie {
                request = request.header("cookie", cookie);
            }
            request.send()
        };
        assert_eq!(
            post(&anonymous, ORIGIN, None).await.expect("anon").status(),
            StatusCode::UNAUTHORIZED
        );
        for origin in ["https://wrong.example", "null"] {
            let refused = post(&anonymous, origin, Some(&f.browser.cookie))
                .await
                .expect("origin");
            assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        }
        let stranger = Browser::sign_in(&f.system, PrincipalId::new()).await;
        let foreign = post(&anonymous, ORIGIN, Some(&stranger.cookie))
            .await
            .expect("foreign owner");
        assert_eq!(foreign.status(), StatusCode::FORBIDDEN);

        for (field, value) in [
            ("tools", json!(["unknown"])),
            (
                "model",
                json!({"provider": "xai", "model": "absent", "reasoning": "high"}),
            ),
            ("instructions", json!(" ")),
            ("purpose", json!(" ")),
            ("creator", json!({"kind": "system", "component": "forged"})),
        ] {
            let mut invalid = body.clone();
            invalid[field] = value;
            let refused = f.browser.post("/v1/host/agents", &invalid).await;
            assert!(!refused.status().is_success(), "{field}");
        }
        assert!(f.host.list_agents().await.expect("agents").is_empty());
        assert_eq!(
            std::fs::read_dir(f.root().join("agents"))
                .expect("agents directory")
                .count(),
            0
        );
        f.close().await;
    }))
    .await;
}

#[tokio::test]
async fn an_address_the_host_does_not_control_is_refused_by_the_host() {
    within(Box::pin(async {
        let f = Fixture::serving().await;
        let unknown = f.browser.get("/v1/host/nothing").send().await.expect("GET");
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            unknown.json::<Value>().await.expect("refusal")["code"],
            "not_found"
        );
        let wrong_method = f
            .browser
            .write(Method::PUT, "/v1/host/agents", ORIGIN, &json!({}))
            .send()
            .await
            .expect("PUT");
        assert_eq!(wrong_method.status(), StatusCode::METHOD_NOT_ALLOWED);
        let not_an_id = f
            .browser
            .get("/v1/host/agents/not-a-uuid")
            .send()
            .await
            .expect("GET");
        assert_eq!(not_an_id.status(), StatusCode::BAD_REQUEST);
        let absent = f
            .browser
            .get(&format!("/v1/host/agents/{}", Uuid::new_v4()))
            .send()
            .await
            .expect("GET");
        assert_eq!(absent.status(), StatusCode::NOT_FOUND);
        f.close().await;
    }))
    .await;
}

#[tokio::test]
async fn a_host_whose_node_is_offline_is_unavailable_and_returns_with_the_node() {
    within(Box::pin(async {
        let mut f = Fixture::serving().await;
        f.stop_node().await;
        // The coordinator learns of the departure asynchronously.
        let mut offline = None;
        for _ in 0..1000 {
            let answer = f.browser.get("/v1/host").send().await.expect("GET");
            if answer.status() == StatusCode::SERVICE_UNAVAILABLE {
                let body: Value = answer.json().await.expect("refusal");
                if body["code"] == "host_offline" {
                    offline = Some(body);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(offline.is_some(), "the Host is reported offline");
        f.start_node().await;
        assert_eq!(
            f.browser
                .get("/v1/host")
                .send()
                .await
                .expect("GET")
                .status(),
            StatusCode::OK
        );
        f.close().await;
    }))
    .await;
}

#[tokio::test]
async fn the_owner_reads_the_notes_agents_keep_newest_first_without_corrected_ones() {
    within(Box::pin(async {
        let f = Fixture::serving().await;
        let person = f.root().join("users").join(f.owner.as_uuid().to_string());
        assert_eq!(
            f.browser.json_of("/v1/host/memory").await,
            json!({"notes": [], "total": 0})
        );
        assert!(!person.exists(), "reading creates no notebook");

        let notebook = mnem::memory::Memory::create(&person.join("mnem")).expect("notebook");
        let at = "2026-11-04T09:00".parse().expect("time");
        for (author, text) in [
            ("Renoa", "Dentist on Friday"),
            ("Kai", "Reads [on the bus] most days, since [on 2026-10-01]"),
            (
                "Renoa",
                "[updates #0] Dentist moved to Monday [at 2026-11-09T09:00]",
            ),
        ] {
            notebook.note(author, text, at).expect("note");
        }
        let read = f.browser.json_of("/v1/host/memory").await;
        assert_eq!(read["total"], 3);
        let shown: Vec<_> = read["notes"]
            .as_array()
            .expect("notes")
            .iter()
            .map(|note| {
                (
                    note["id"].clone(),
                    note["author"].clone(),
                    note["text"].clone(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                (json!(2), json!("Renoa"), json!("Dentist moved to Monday")),
                (
                    json!(1),
                    json!("Kai"),
                    json!("Reads [on the bus] most days, since")
                ),
            ],
            "{read}"
        );
        assert_eq!(read["notes"][0]["written"], "2026-11-04");
        assert_eq!(read["notes"][0]["due"], "2026-11-09T09:00");
        assert_eq!(read["notes"][1]["happened"], "2026-10-01");
        assert_eq!(read["notes"][1]["due"], Value::Null);

        // Past the newest hundred, older notes are counted, not sent.
        for n in 3..=renoa_local::MEMORY_PAGE {
            notebook
                .note("Renoa", &format!("Fact {n}"), at)
                .expect("note");
        }
        let read = f.browser.json_of("/v1/host/memory").await;
        let page = read["notes"].as_array().expect("notes");
        assert_eq!(read["total"], renoa_local::MEMORY_PAGE + 1);
        assert_eq!(page.len(), renoa_local::MEMORY_PAGE);
        assert_eq!(page[0]["id"], renoa_local::MEMORY_PAGE);
        assert_eq!(
            page[page.len() - 1]["id"],
            1,
            "the oldest, note 0, is past the page"
        );
        f.close().await;
    }))
    .await;
}

#[tokio::test]
async fn an_agents_apps_are_listed_and_switched_by_the_owner() {
    within(Box::pin(async {
        let f = Fixture::serving().await;
        let body = json!({
            "operation_id": Uuid::new_v4(),
            "preset_id": "renoa.app.v9",
            "name": "Kcal",
        });
        let (id, _) = make_agent(&f, &body).await;
        assert_eq!(
            f.browser
                .json_of(&format!("/v1/host/agents/{id}/apps"))
                .await,
            json!({"apps": []})
        );
        for enabled in [false, true] {
            let missing = f
                .browser
                .post(
                    &format!("/v1/host/agents/{id}/apps/missing/enabled"),
                    &json!({"enabled": enabled}),
                )
                .await;
            assert_eq!(missing.status(), StatusCode::NOT_FOUND);
            let missing: Value = missing.json().await.expect("refusal");
            assert_eq!(missing["code"], "app_not_found", "{missing}");
        }
        let unknown = f
            .browser
            .get(&format!("/v1/host/agents/{}/apps", Uuid::new_v4()))
            .send()
            .await
            .expect("GET");
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
        let off = json!({"enabled": false});
        let nobody = f
            .browser
            .post(
                &format!("/v1/host/agents/{}/apps/missing/enabled", Uuid::new_v4()),
                &off,
            )
            .await;
        assert_eq!(nobody.status(), StatusCode::NOT_FOUND);
        for (path, body) in [
            (
                format!("/v1/host/agents/{id}/apps/bad%20id/enabled"),
                off.clone(),
            ),
            (
                format!("/v1/host/agents/{id}/apps/missing/enabled"),
                json!({"enabled": false, "operation_id": Uuid::new_v4()}),
            ),
        ] {
            let refused = f.browser.post(&path, &body).await;
            assert!(
                matches!(
                    refused.status(),
                    StatusCode::UNPROCESSABLE_ENTITY | StatusCode::BAD_REQUEST
                ),
                "{path}: {}",
                refused.status()
            );
        }
        f.close().await;
    }))
    .await;
}

const OAUTH_ADAPTER_JS: &str = r"
let input = '';
for await (const chunk of process.stdin) input += chunk;
const request = JSON.parse(input);
const send = value => process.stdout.write(JSON.stringify(value) + '\n');
if (request.action === 'oauth_begin') {
  const authorization = new URL('https://accounts.example/authorize');
  authorization.searchParams.set('state', request.csrf_state);
  authorization.searchParams.set('redirect_uri', request.redirect_uri);
  send({
    wire_version: 10,
    event: 'oauth_redirect',
    authorization_url: authorization.href,
    oauth_state: {
      schema_version: 1,
      mcp_endpoint: request.endpoint,
      csrf_state: request.csrf_state,
      redirect_uri: request.redirect_uri,
      authorization_url: authorization.href
    }
  });
  process.exit(0);
}
if (request.action === 'oauth_exchange') {
  if (request.authorization_code !== 'sign-in-code') process.exit(23);
  send({
    wire_version: 10,
    event: 'oauth_authorized',
    authorization: {scheme: 'bearer', token: 'oauth-access'},
    oauth_state: {...request.oauth_state, access_token: 'oauth-access'}
  });
  process.exit(0);
}
if (request.action === 'oauth_token') {
  if (!request.oauth_state.access_token || request.oauth_state.access_token === 'expired-access') {
    send({wire_version: 10, event: 'oauth_refresh_required', oauth_state: request.oauth_state});
    process.exit(0);
  }
  send({
    wire_version: 10,
    event: 'oauth_authorized',
    authorization: {scheme: 'bearer', token: request.oauth_state.access_token},
    oauth_state: request.oauth_state
  });
  process.exit(0);
}
if (request.action === 'oauth_refresh') {
  send({
    wire_version: 10,
    event: 'oauth_failed',
    failure: {
      kind: 'protocol',
      certainty: 'definite',
      message: 'fixture refresh token was revoked',
      partial_changes_possible: false,
      diagnostic: {code: 'fixture_refresh_revoked', detail: 'revoked refresh token'}
    },
    oauth_state: request.oauth_state
  });
  process.exit(0);
}
if (request.action === 'discover') {
  if (request.credential?.name !== 'authorization' || request.credential?.prefix !== 'Bearer ' || request.credential?.secret !== 'oauth-access') process.exit(21);
  send({
    wire_version: 10,
    event: 'discovered',
    catalog: {
      endpoint: request.endpoint,
      protocol_version: '2026-07-28',
      adapter_revision: 'mcp-client-node-v0.12.0',
      tools: [{
        name: 'fixture_tool',
        description: 'Fixture tool.',
        input_schema: {type: 'object'},
        model_input_schema: {type: 'object'}
      }],
      rejected_tools: []
    }
  });
  process.exit(0);
}
process.exit(24);
";

fn make_private(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .expect("private file");
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn write_oauth_adapter(path: &std::path::Path) {
    std::fs::write(path, OAUTH_ADAPTER_JS).expect("write oauth adapter");
}

fn write_relay_credentials(path: &std::path::Path) {
    let content = json!({
        "deviceId": Uuid::new_v4(),
        "credential": "a".repeat(64),
    });
    std::fs::write(
        path,
        serde_json::to_vec(&content).expect("encode relay credentials"),
    )
    .expect("write relay credentials");
    make_private(path);
}

#[derive(Clone)]
struct RelayStubState {
    relays: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Value>>>,
    created: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    acknowledged: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    callback_uri: String,
    expires_at_ms: i64,
}

struct RelayStub {
    origin: String,
    relays: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Value>>>,
    created: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    acknowledged: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

async fn relay_stub_create(
    axum::extract::State(state): axum::extract::State<RelayStubState>,
    axum::Json(body): axum::Json<Value>,
) -> axum::Json<Value> {
    let id = body["relayId"].as_str().expect("relay id").to_owned();
    state
        .relays
        .lock()
        .expect("relays")
        .insert(id.clone(), json!({"status": "pending", "version": 1}));
    state.created.lock().expect("created").push(id.clone());
    axum::Json(json!({
        "version": 1,
        "relayId": id,
        "redirectUri": state.callback_uri,
        "expiresAtMs": state.expires_at_ms,
    }))
}

async fn relay_stub_status(
    axum::extract::State(state): axum::extract::State<RelayStubState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    let relay = state.relays.lock().expect("relays").get(&id).cloned();
    match relay {
        Some(relay) => axum::Json(relay).into_response(),
        None => (
            axum::http::StatusCode::NOT_FOUND,
            axum::Json(json!({"code": "not_found", "message": "unknown relay"})),
        )
            .into_response(),
    }
}

async fn relay_stub_acknowledge(
    axum::extract::State(state): axum::extract::State<RelayStubState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> axum::Json<Value> {
    state.acknowledged.lock().expect("acknowledged").push(id);
    axum::Json(json!({"version": 1}))
}

impl RelayStub {
    async fn start() -> Self {
        use axum::{
            Router,
            routing::{get, post},
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind relay stub");
        let origin = format!("http://{}", listener.local_addr().expect("relay address"));
        let now_ms = i64::try_from(
            SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_millis(),
        )
        .expect("clock fits");
        let relays = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let created = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let acknowledged = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let state = RelayStubState {
            relays: std::sync::Arc::clone(&relays),
            created: std::sync::Arc::clone(&created),
            acknowledged: std::sync::Arc::clone(&acknowledged),
            callback_uri: format!("{origin}/v1/oauth/callback"),
            expires_at_ms: now_ms + 600_000,
        };
        let app = Router::new()
            .route("/v1/oauth/relays", post(relay_stub_create))
            .route("/v1/oauth/relays/{id}", get(relay_stub_status))
            .route(
                "/v1/oauth/relays/{id}/acknowledge",
                post(relay_stub_acknowledge),
            )
            .with_state(state);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            origin,
            relays,
            created,
            acknowledged,
            task,
        }
    }

    fn created(&self) -> Vec<String> {
        self.created.lock().expect("created").clone()
    }

    fn acknowledged(&self) -> Vec<String> {
        self.acknowledged.lock().expect("acknowledged").clone()
    }

    fn complete(&self, relay: &str, code: &str) {
        self.relays.lock().expect("relays").insert(
            relay.to_owned(),
            json!({"status": "authorized", "version": 1, "authorization_code": code}),
        );
    }

    fn stop(self) {
        self.task.abort();
    }
}

fn host_database(f: &Fixture) -> rusqlite::Connection {
    rusqlite::Connection::open(f.root().join("state/host.sqlite3")).expect("open host database")
}

const OAUTH_CREDENTIAL_ID: &str =
    "oauth.fb107b64907c38958c0b62a7897cd3c08510b21fb007cb2b764617dedcdf4034";

fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

fn seed_oauth_connection(f: &Fixture, connection: &str) {
    let db = host_database(f);
    let integration = format!("{connection}-integration");
    db.execute(
        "INSERT INTO mcp_integrations(integration_id,kind,endpoint,request_headers_json)
         VALUES (?1,'direct_streamable_http','https://mcp.example/oauth','{}')",
        [&integration],
    )
    .expect("oauth integration");
    db.execute(
        "INSERT INTO mcp_connections(connection_id,integration_id,auth_kind,auth_credential_id,oauth_registration_json)
         VALUES (?1,?2,'oauth',?3,'{\"mode\":\"dynamic\"}')",
        rusqlite::params![connection, integration, OAUTH_CREDENTIAL_ID],
    )
    .expect("oauth connection");
}

fn seed_stored_oauth_secret(f: &Fixture) {
    let mut identity = b"renoa private oauth secret v1\0".to_vec();
    identity.extend_from_slice(OAUTH_CREDENTIAL_ID.as_bytes());
    let directory = f.root().join("credentials/oauth-secrets");
    std::fs::create_dir_all(&directory).expect("create private secret directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))
            .expect("private secret directory mode");
    }
    let path = directory.join(format!("{}.json", sha256_hex(&identity)));
    let bundle = json!({
        "schema_version": 1,
        "adapter_state": {
            "schema_version": 1,
            "mcp_endpoint": "https://mcp.example/oauth",
            "csrf_state": "stored-state",
            "redirect_uri": "http://127.0.0.1:9/oauth/callback",
            "authorization_url": "https://accounts.example/authorize?state=stored-state&redirect_uri=http%3A%2F%2F127.0.0.1%3A9%2Foauth%2Fcallback",
            "access_token": "expired-access",
            "refresh_token": "expired-refresh"
        }
    });
    std::fs::write(
        &path,
        serde_json::to_vec(&bundle).expect("encode stored OAuth secret"),
    )
    .expect("write stored OAuth secret");
    make_private(&path);
}

fn seed_pre_registered_connection(f: &Fixture, connection: &str) {
    let db = host_database(f);
    let integration = format!("{connection}-integration");
    let endpoint = "https://mcp.example/oauth";
    let registration = r#"{"mode":"pre_registered","credential_id":"fixture.oauth-client","issuer":"https://accounts.example"}"#;
    let binding = format!("{connection}\0{endpoint}\0{registration}");
    let auth_credential_id = format!("oauth.{}", sha256_hex(binding.as_bytes()));
    db.execute(
        "INSERT INTO mcp_integrations(integration_id,kind,endpoint,request_headers_json)
         VALUES (?1,'direct_streamable_http',?2,'{}')",
        rusqlite::params![integration, endpoint],
    )
    .expect("pre-registered integration");
    db.execute(
        "INSERT INTO mcp_connections(connection_id,integration_id,auth_kind,auth_credential_id,oauth_registration_json)
         VALUES (?1,?2,'oauth',?3,?4)",
        rusqlite::params![connection, integration, auth_credential_id, registration],
    )
    .expect("pre-registered connection");
}

fn seed_unconfigured_connection(f: &Fixture, connection: &str) {
    let db = host_database(f);
    let integration = format!("{connection}-integration");
    db.execute(
        "INSERT INTO mcp_integrations(integration_id,kind,endpoint,request_headers_json)
         VALUES (?1,'direct_streamable_http','https://mcp.example/none','{}')",
        [&integration],
    )
    .expect("unconfigured integration");
    db.execute(
        "INSERT INTO mcp_connections(connection_id,integration_id,auth_kind)
         VALUES (?1,?2,'none')",
        rusqlite::params![connection, integration],
    )
    .expect("unconfigured connection");
}

fn seed_blocked_connection(f: &Fixture, connection: &str) {
    let db = host_database(f);
    let digest = "b".repeat(64);
    // `integration_id` is the plugin revision's deterministic identity for
    // server `server`; the catalog verifies it on open.
    let integration = format!("plugin.{}.b3eacd33433b31b525235103", &digest[..24]);
    db.execute(
        "INSERT INTO mcp_integrations(integration_id,kind,endpoint,request_headers_json)
         VALUES (?1,'direct_streamable_http','https://mcp.example/blocked','{}')",
        [&integration],
    )
    .expect("blocked integration");
    db.execute(
        "INSERT INTO mcp_connections(connection_id,integration_id,auth_kind,auth_credential_id,oauth_registration_json)
         VALUES (?1,?2,'oauth','oauth.467756913be3e0ae940e6bc4edaa8b7ecf251570227b88be6d31e7c161ed2daa','{\"mode\":\"dynamic\"}')",
        rusqlite::params![connection, integration],
    )
    .expect("blocked connection");
    db.execute(
        "INSERT INTO installed_plugins(plugin_digest,name) VALUES (?1,'blocked')",
        [&digest],
    )
    .expect("installed plugin");
    db.execute(
        "INSERT INTO plugin_mcp_servers(plugin_digest,server_id,integration_id,transport,endpoint,request_headers_json)
         VALUES (?1,'server',?2,'streamable_http','https://mcp.example/blocked','{}')",
        rusqlite::params![digest, integration],
    )
    .expect("plugin server");
}

fn count_oauth_flows(f: &Fixture) -> i64 {
    host_database(f)
        .query_row("SELECT count(*) FROM mcp_oauth_flows", [], |row| row.get(0))
        .expect("count oauth flows")
}

fn authorization_path(id: &str, connection: &str) -> String {
    format!("/v1/host/agents/{id}/apps/{connection}/authorize")
}

async fn assert_app_authorization_refusals(f: &Fixture, agent: &str) {
    let wrong_method = f
        .browser
        .get(&authorization_path(agent, "oauth-conn"))
        .send()
        .await
        .expect("GET");
    assert_eq!(wrong_method.status(), StatusCode::METHOD_NOT_ALLOWED);

    let malformed_agent = f
        .browser
        .post(&authorization_path("not-a-uuid", "oauth-conn"), &json!({}))
        .await;
    assert_eq!(malformed_agent.status(), StatusCode::BAD_REQUEST);

    let unknown_agent = f
        .browser
        .post(
            &authorization_path(&Uuid::new_v4().to_string(), "oauth-conn"),
            &json!({}),
        )
        .await;
    assert_eq!(unknown_agent.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        unknown_agent.json::<Value>().await.expect("body")["code"],
        "not_found"
    );

    for (connection, status, code) in [
        ("missing-conn", StatusCode::NOT_FOUND, "app_not_found"),
        ("bad%20id", StatusCode::UNPROCESSABLE_ENTITY, "invalid_app"),
        (
            "plain-conn",
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_app",
        ),
        ("blocked-conn", StatusCode::CONFLICT, "app_unavailable"),
    ] {
        let response = f
            .browser
            .post(&authorization_path(agent, connection), &json!({}))
            .await;
        let actual_status = response.status();
        let body: Value = response.json().await.expect("body");
        assert_eq!(actual_status, status, "{connection}: {body}");
        assert_eq!(body["code"], code, "{connection}: {body}");
    }
    assert_eq!(
        count_oauth_flows(f),
        0,
        "every refusal leaves no saved authorization flow"
    );
}

async fn start_authorization_fixture() -> (Fixture, RelayStub, tempfile::TempDir) {
    let directory = tempfile::tempdir().expect("temp");
    let relay_credentials = directory.path().join("relay-device.json");
    write_relay_credentials(&relay_credentials);
    let adapter = directory.path().join("oauth-adapter.mjs");
    write_oauth_adapter(&adapter);
    let stub = RelayStub::start().await;
    let mut f = Fixture::with_setup(
        None,
        Some((stub.origin.as_str(), relay_credentials.as_path())),
        Some(adapter.as_path()),
    )
    .await;
    f.start_node().await;
    (f, stub, directory)
}

async fn create_authorization_agent(f: &Fixture) -> String {
    let created = f.browser.post("/v1/host/agents", &creation()).await;
    assert_eq!(created.status(), StatusCode::OK);
    let receipt: Value = created.json().await.expect("receipt");
    receipt["record"]["id"]
        .as_str()
        .expect("agent id")
        .to_owned()
}

async fn assert_authorization_agent_enabled(f: &Fixture, agent: &str, connection: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let ready = host_database(f)
            .query_row(
                "SELECT count(*) FROM mcp_catalogs AS catalog
                 JOIN host_agent_enabled_mcp_connections AS binding
                   ON binding.connection_id = catalog.connection_id
                 WHERE catalog.connection_id = ?1 AND binding.agent_id = ?2",
                rusqlite::params![connection, agent],
                |row| row.get::<_, i64>(0),
            )
            .expect("enabled catalog count");
        if ready == 1 && count_oauth_flows(f) == 0 {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the authorization watcher did not finish"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn the_owner_starts_an_apps_authorization_and_refusals_leave_no_state() {
    within(Box::pin(async {
        let (f, stub, _directory) = start_authorization_fixture().await;
        let agent = create_authorization_agent(&f).await;
        seed_oauth_connection(&f, "oauth-conn");
        seed_unconfigured_connection(&f, "plain-conn");
        seed_blocked_connection(&f, "blocked-conn");

        assert_app_authorization_refusals(&f, &agent).await;

        let authorized = f
            .browser
            .post(&authorization_path(&agent, "oauth-conn"), &json!({}))
            .await;
        assert_eq!(authorized.status(), StatusCode::OK);
        let body: Value = authorized.json().await.expect("authorization");
        assert_eq!(body["connection"], "oauth-conn");
        assert_eq!(body["status"], "setup_required");
        let setup_url = body["setup_url"].as_str().expect("setup url");
        assert!(
            setup_url.starts_with("https://accounts.example/authorize?"),
            "{setup_url}"
        );
        assert!(body["expires_at_ms"].as_i64().is_some());
        assert_eq!(count_oauth_flows(&f), 1);

        f.close().await;
        stub.stop();
    }))
    .await;
}

#[tokio::test]
async fn owner_reconnect_completes_through_the_relay_and_replaces_pending_watches() {
    within(Box::pin(async {
        let (f, stub, _directory) = start_authorization_fixture().await;
        let agent = create_authorization_agent(&f).await;
        seed_oauth_connection(&f, "oauth-conn");

        let first = f
            .browser
            .post(&authorization_path(&agent, "oauth-conn"), &json!({}))
            .await;
        assert_eq!(first.status(), StatusCode::OK);
        let first: Value = first.json().await.expect("first authorization");
        assert_eq!(first["status"], "setup_required");
        let first_relay = stub.created()[0].clone();

        // Retrying while pending cancels the old watch, acknowledges its relay
        // reservation and starts one fresh flow without leaking work.
        let second = f
            .browser
            .post(&authorization_path(&agent, "oauth-conn"), &json!({}))
            .await;
        assert_eq!(second.status(), StatusCode::OK);
        let second: Value = second.json().await.expect("second authorization");
        assert_eq!(second["status"], "setup_required");
        assert_ne!(second["setup_url"], first["setup_url"]);
        let relays = stub.created();
        assert_eq!(relays.len(), 2);
        assert_eq!(count_oauth_flows(&f), 1);
        assert!(
            stub.acknowledged().contains(&first_relay),
            "the abandoned flow's relay reservation is acknowledged"
        );

        // The owner finishes the sign-in in Chrome; the node's owned watch
        // exchanges the code, stores the credential and refreshes the catalog.
        stub.complete(&relays[1], "sign-in-code");
        assert_authorization_agent_enabled(&f, &agent, "oauth-conn").await;

        let again = f
            .browser
            .post(&authorization_path(&agent, "oauth-conn"), &json!({}))
            .await;
        assert_eq!(again.status(), StatusCode::OK);
        let again: Value = again.json().await.expect("third authorization");
        assert_eq!(again["connection"], "oauth-conn");
        assert_eq!(again["status"], "authorized");
        assert!(again.get("setup_url").is_none(), "{again}");
        assert_eq!(stub.created().len(), 2, "no new flow started");
        assert_eq!(count_oauth_flows(&f), 0);

        f.close().await;
        stub.stop();
    }))
    .await;
}

#[tokio::test]
async fn stopping_the_node_cancels_an_owner_authorization_watch_and_clears_its_flow() {
    within(Box::pin(async {
        let (mut f, stub, _directory) = start_authorization_fixture().await;
        let agent = create_authorization_agent(&f).await;
        seed_oauth_connection(&f, "oauth-conn");

        let started = f
            .browser
            .post(&authorization_path(&agent, "oauth-conn"), &json!({}))
            .await;
        assert_eq!(started.status(), StatusCode::OK);
        let started: Value = started.json().await.expect("authorization");
        assert_eq!(started["status"], "setup_required");
        let relay = stub.created()[0].clone();
        assert_eq!(count_oauth_flows(&f), 1);

        f.stop_node().await;
        assert_eq!(count_oauth_flows(&f), 0);
        assert!(
            stub.acknowledged().contains(&relay),
            "shutdown releases the abandoned relay reservation"
        );
        stub.stop();
    }))
    .await;
}

#[tokio::test]
async fn owner_reconnect_starts_a_new_flow_after_a_definite_refresh_failure() {
    within(Box::pin(async {
        let (f, stub, _directory) = start_authorization_fixture().await;
        let agent = create_authorization_agent(&f).await;
        seed_oauth_connection(&f, "oauth-conn");
        seed_stored_oauth_secret(&f);

        let started = f
            .browser
            .post(&authorization_path(&agent, "oauth-conn"), &json!({}))
            .await;
        assert_eq!(started.status(), StatusCode::OK);
        let started: Value = started.json().await.expect("authorization");
        assert_eq!(started["connection"], "oauth-conn");
        assert_eq!(started["status"], "setup_required", "{started}");
        let setup_url = started["setup_url"].as_str().expect("setup url");
        assert!(
            setup_url.starts_with("https://accounts.example/authorize?"),
            "{setup_url}"
        );
        assert_eq!(count_oauth_flows(&f), 1);

        let relay = stub.created()[0].clone();
        stub.complete(&relay, "sign-in-code");
        assert_authorization_agent_enabled(&f, &agent, "oauth-conn").await;

        let again = f
            .browser
            .post(&authorization_path(&agent, "oauth-conn"), &json!({}))
            .await;
        assert_eq!(again.status(), StatusCode::OK);
        let again: Value = again.json().await.expect("authorization");
        assert_eq!(again["status"], "authorized", "{again}");
        assert!(again.get("setup_url").is_none(), "{again}");
        assert_eq!(count_oauth_flows(&f), 0);
        assert_eq!(stub.created().len(), 1);

        f.close().await;
        stub.stop();
    }))
    .await;
}

#[tokio::test]
async fn owner_reconnect_refuses_a_pre_registered_oauth_client_that_is_not_set_up() {
    within(Box::pin(async {
        let (f, stub, _directory) = start_authorization_fixture().await;
        let agent = create_authorization_agent(&f).await;
        seed_pre_registered_connection(&f, "oauth-conn");

        let refused = f
            .browser
            .post(&authorization_path(&agent, "oauth-conn"), &json!({}))
            .await;
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        let body: Value = refused.json().await.expect("refusal");
        assert_eq!(body["code"], "app_unavailable", "{body}");
        let message = body["message"].as_str().expect("message");
        assert!(message.contains("pre-registered OAuth client"), "{body}");
        assert!(message.contains("set it up"), "{body}");
        assert_eq!(count_oauth_flows(&f), 0);
        assert!(stub.created().is_empty(), "no relay reservation was made");

        f.close().await;
        stub.stop();
    }))
    .await;
}

#[tokio::test]
async fn owner_reconnect_without_oauth_relay_refuses_and_leaves_no_flow() {
    within(Box::pin(async {
        let f = Fixture::serving().await;
        let agent = create_authorization_agent(&f).await;
        seed_oauth_connection(&f, "oauth-conn");

        let refused = f
            .browser
            .post(&authorization_path(&agent, "oauth-conn"), &json!({}))
            .await;
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        let body: Value = refused.json().await.expect("refusal");
        assert_eq!(body["code"], "app_unavailable");
        assert!(
            body["message"]
                .as_str()
                .expect("message")
                .contains("OAuth relay"),
            "{body}"
        );
        assert_eq!(count_oauth_flows(&f), 0);

        f.close().await;
    }))
    .await;
}

#[tokio::test]
async fn the_owner_reads_and_edits_their_profile_for_agent_creation() {
    within(Box::pin(async {
        let f = Fixture::serving().await;
        let users = f.root().join("users");
        let empty = f.browser.json_of("/v1/host/profile").await;
        assert_eq!(empty["content"], "");
        assert_eq!(empty["revision"].as_str().expect("revision").len(), 64);
        let save = |origin: &'static str, body: Value| {
            f.browser
                .write(Method::PUT, "/v1/host/profile", origin, &body)
                .send()
        };

        let guess = json!({"expected_revision": "0".repeat(64), "content": "Guessed.\n"});
        let stale = save(ORIGIN, guess).await.expect("stale");
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        assert!(!users.exists(), "a stale save must leave no profile behind");

        let first =
            json!({"expected_revision": empty["revision"], "content": "Prefers mornings.\n"});
        let foreign = save("https://elsewhere.example", first.clone())
            .await
            .expect("foreign");
        assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
        assert!(!users.exists(), "a foreign origin must not save");

        let saved = save(ORIGIN, first).await.expect("save");
        assert_eq!(saved.status(), StatusCode::OK);
        let saved: Value = saved.json().await.expect("saved profile");
        assert_eq!(saved["content"], "Prefers mornings.\n");
        let profile = users.join(f.owner.as_uuid().to_string()).join("USER.md");
        assert_eq!(
            std::fs::read_to_string(&profile).expect("profile"),
            "Prefers mornings.\n"
        );

        // An agent's later edit is what the next read shows, and a save based
        // on the older revision cannot overwrite it.
        std::fs::write(&profile, "Prefers mornings and tea.\n").expect("agent edit");
        assert_eq!(
            f.browser.json_of("/v1/host/profile").await["content"],
            "Prefers mornings and tea.\n"
        );
        let overwrite = json!({"expected_revision": saved["revision"], "content": "Overwrite.\n"});
        let outdated = save(ORIGIN, overwrite).await.expect("outdated");
        assert_eq!(outdated.status(), StatusCode::CONFLICT);
        assert_eq!(
            std::fs::read_to_string(&profile).expect("profile"),
            "Prefers mornings and tea.\n"
        );
        f.close().await;
    }))
    .await;
}

const APP_INSTRUCTIONS: &str = include_str!("../../renoa-local/prompts/app-v1/system.md");
const APP_SOUL: &str = include_str!("../../renoa-local/prompts/app-v1/SOUL.md");

/// Uploads `bytes` in parts through the owner's Host route, as an app does,
/// and returns the upload's id.
async fn upload(f: &Fixture, bytes: &[u8]) -> Uuid {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let sha256 = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .fold(String::new(), |mut hex, byte| {
            use std::fmt::Write as _;
            let _ = write!(hex, "{byte:02x}");
            hex
        });
    let id = Uuid::new_v4();
    let put = |path: String, body: Value| async move {
        let answer = f
            .browser
            .write(Method::PUT, &path, ORIGIN, &body)
            .send()
            .await
            .expect("PUT");
        (answer.status(), answer.json::<Value>().await.expect("JSON"))
    };
    let started = put(
        format!("/v1/host/uploads/{id}"),
        json!({"size": bytes.len(), "sha256": sha256}),
    )
    .await;
    assert_eq!(
        started,
        (
            StatusCode::OK,
            json!({"size": bytes.len(), "received": 0, "complete": false})
        )
    );
    let first = bytes.chunks(renoa_local::UPLOAD_PART_BYTES).next();
    let (status, _) = put(
        format!("/v1/host/uploads/{id}/parts/00"),
        json!({"data": STANDARD.encode(first.expect("a part"))}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a part has one spelling");
    for (index, part) in bytes.chunks(renoa_local::UPLOAD_PART_BYTES).enumerate() {
        let (status, answer) = put(
            format!("/v1/host/uploads/{id}/parts/{index}"),
            json!({"data": STANDARD.encode(part)}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    id
}

/// Sends `text` with `attachment` on `task` and returns the task's events
/// through the command's end.
async fn send_attached(
    surface: &mut support::Socket,
    task: renoa_rcp_wire::TaskId,
    text: &str,
    attachment: renoa_protocol::Attachment,
) -> Vec<renoa_rcp_wire::TaskEvent> {
    use renoa_protocol::{Author, CommandId, CommandInput};

    support::submit_input_when_node_is_online(
        surface,
        task,
        CommandId::new(),
        CommandInput::Text {
            text: text.to_owned(),
            context: None,
            author: Author::Principal,
            quiet: false,
            steer: false,
            attachments: vec![attachment],
        },
    )
    .await;
    support::collect_through_terminal(surface).await
}

/// What the fixture model last received from the owner.
fn last_user_content(f: &Fixture) -> Vec<Value> {
    let request: Value = serde_json::from_slice(
        &std::fs::read(f.system.files.path().join("request.json")).expect("request"),
    )
    .expect("request JSON");
    request["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .rfind(|message| message["role"] == "user")
        .expect("the owner's message")["content"]
        .as_array()
        .expect("content")
        .clone()
}

/// A whole part, the largest body an upload sends through the relay, and a
/// short last one reach the agent as one photo.
#[tokio::test]
async fn a_photo_uploaded_through_the_relay_reaches_the_agent_and_its_workspace() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use renoa_protocol::{Attachment, ExecutionEventKind};
    use renoa_rcp_wire::TaskEventKind;

    within(Box::pin(async {
        let f = Fixture::serving().await;
        let (id, _) = make_agent(&f, &creation()).await;
        let mut img = image::RgbImage::new(560, 560);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            let mix = x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(2_246_822_519);
            *pixel = image::Rgb([
                u8::try_from((mix ^ (mix >> 16)) % 256).expect("byte"),
                u8::try_from(((mix >> 8) ^ (mix >> 24)) % 256).expect("byte"),
                u8::try_from(((mix >> 4) ^ (mix >> 20)) % 256).expect("byte"),
            ]);
        }
        let mut photo = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut photo, 95)
            .encode_image(&img)
            .expect("encode multi-part jpeg fixture");
        assert!(
            photo.len() > renoa_local::UPLOAD_PART_BYTES,
            "fixture must span multiple upload parts: {}",
            photo.len()
        );
        let size = if photo.len() < 1_048_576 {
            format!("{} KB", photo.len().div_ceil(1024))
        } else {
            format!(
                "{}.{} MB",
                photo.len() / 1_048_576,
                photo.len() % 1_048_576 * 10 / 1_048_576
            )
        };
        let attachment = Attachment::new(upload(&f, &photo).await, "fridge.jpg".into(), "image/jpeg".into())
            .expect("attachment");
        let mut surface = f.system.connect_surface().await;
        support::wait_for_targets(&mut surface, 1).await;
        let task =
            support::open_task(&mut surface, f.system.node_id(), support::agent_target(id)).await;
        support::attach(&mut surface, task).await;

        let events = send_attached(&mut surface, task, "What can I cook?", attachment.clone()).await;
        assert!(events.iter().any(|event| matches!(
            &event.kind,
            TaskEventKind::ExecutionEvent { event, .. }
                if matches!(&event.kind, ExecutionEventKind::AssistantMessage { text, note: false } if text == "Owner-created agent ran.")
        )));
        assert!(
            events.iter().any(|event| matches!(
                &event.kind,
                TaskEventKind::CommandSubmitted { command }
                    if command.input.attachments() == [attachment.clone()]
            )),
            "the journal shows what was attached"
        );
        let line = json!({
            "type": "text",
            "text": format!("Attached image, included here so you can see it: attachments/fridge.jpg ({size}).")
        });
        let content = last_user_content(&f);
        assert_eq!(content[..2], [json!({"type": "text", "text": "What can I cook?"}), line.clone()]);
        // The Host's own turn context follows what the owner sent.
        assert_eq!(content.len(), 4);
        assert!(content[3]["text"].as_str().is_some_and(|text| text.starts_with("<turn_context>")));
        assert_eq!((&content[2]["type"], &content[2]["mime_type"]), (&json!("image"), &json!("image/jpeg")));
        let shown = STANDARD.decode(content[2]["data"].as_str().expect("image data")).expect("base64");
        assert!(shown.starts_with(&[0xFF, 0xD8, 0xFF]), "shown copy must remain a valid JPEG");
        assert!(shown.len() < photo.len(), "normalized copy must shrink from {} to {}", photo.len(), shown.len());
        let attachments = f.host.agent_workspace(id).await.expect("workspace").join("attachments");
        assert_eq!(std::fs::read(attachments.join("fridge.jpg")).expect("the copy"), photo);

        // The same photo again with no words: no blank text is sent, and the
        // copy already in the workspace is reused.
        send_attached(&mut surface, task, " ", attachment).await;
        let content = last_user_content(&f);
        assert_eq!((&content[0], &content[1]["type"]), (&line, &json!("image")));
        assert_eq!(std::fs::read_dir(attachments).expect("attachments").count(), 1);
        f.close().await;
    }))
    .await;
}

/// A page the agent shares reaches its owner through the Host routes as the
/// file is now, part by part, and only its owner can read it.
#[tokio::test]
async fn a_file_an_agent_shares_is_read_back_through_the_owners_host_routes() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    within(Box::pin(async {
        let f = Fixture::serving().await;
        let (id, _) = make_agent(&f, &creation()).await;
        let workspace = f.host.agent_workspace(id).await.expect("workspace");
        let page: Vec<u8> = (0..renoa_local::UPLOAD_PART_BYTES + 7)
            .map(|index| u8::try_from(index % 97).expect("a byte"))
            .collect();
        std::fs::write(workspace.join("page.html"), &page).expect("page");
        let (shared, _) = owner_turn(&f, id, Uuid::new_v4(), "Share the page.").await;
        let LocalTurnOutcome::Completed { output, .. } = shared else {
            panic!("{shared:?}");
        };
        let link = output
            .split_once("[page.html](/s/")
            .and_then(|(_, rest)| rest.strip_suffix(')'))
            .unwrap_or_else(|| panic!("{output}"));
        let share = Uuid::parse_str(link).expect("a share id");

        let described = f.browser.json_of(&format!("/v1/host/shares/{share}")).await;
        assert_eq!(described["name"], "page.html");
        assert_eq!(described["media_type"], "text/html");
        assert_eq!(described["size"], page.len());
        assert_eq!(described["parts"], 2);
        let mut read = Vec::new();
        for index in 0..2 {
            let part = f
                .browser
                .json_of(&format!("/v1/host/shares/{share}/parts/{index}"))
                .await;
            read.extend(
                STANDARD
                    .decode(part["data"].as_str().expect("data"))
                    .expect("base64"),
            );
        }
        assert!(
            read == page,
            "read {} bytes, not the page's {}",
            read.len(),
            page.len()
        );

        let browser = &f.browser;
        let status = |path: String| async move {
            let answer = browser.get(&path).send().await.expect("GET");
            let status = answer.status();
            (
                status,
                answer.json::<Value>().await.expect("JSON")["code"].clone(),
            )
        };
        for (path, expected) in [
            (
                format!("/v1/host/shares/{share}/parts/2"),
                (StatusCode::NOT_FOUND, "share_part_not_found"),
            ),
            (
                format!("/v1/host/shares/{share}/parts/01"),
                (StatusCode::BAD_REQUEST, "invalid_request"),
            ),
            (
                format!("/v1/host/shares/{}", Uuid::new_v4()),
                (StatusCode::NOT_FOUND, "share_not_found"),
            ),
            (
                "/v1/host/shares/page".to_owned(),
                (StatusCode::BAD_REQUEST, "invalid_request"),
            ),
        ] {
            assert_eq!(
                status(path.clone()).await,
                (expected.0, json!(expected.1)),
                "{path}"
            );
        }
        std::fs::remove_file(workspace.join("page.html")).expect("remove");
        assert_eq!(
            status(format!("/v1/host/shares/{share}")).await,
            (StatusCode::NOT_FOUND, json!("share_not_found"))
        );
        f.close().await;
    }))
    .await;
}

/// The prompt that makes the fixture model save a fact with `agent_documents`.
const REMEMBER: &str = "Remember that I am vegetarian.";
/// A person with no profile yet: an empty `USER.md` block carries the revision
/// the first save needs.
const EMPTY_USER: &str = "<user source=\"USER.md\" revision=\"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\">\n\n</user>";

async fn owner_turn(
    f: &Fixture,
    id: AgentId,
    session: Uuid,
    text: &str,
) -> (LocalTurnOutcome, Value) {
    let workspace = f.host.agent_workspace(id).await.expect("workspace");
    let session = f
        .host
        .ensure_agent_session(id, &workspace, session)
        .await
        .expect("session");
    let outcome = session
        .execute_turn_observed_with_cancellation(
            Uuid::new_v4(),
            vec![ContentBlock::text(text)],
            TurnObservation::now().expect("clock"),
            Arc::new(Quiet),
            CancellationToken::new(),
            Speaker::Principal(f.owner.as_uuid()),
        )
        .await
        .expect("turn");
    let request = serde_json::from_slice(
        &std::fs::read(f.system.files.path().join("request.json")).expect("request"),
    )
    .expect("request JSON");
    (outcome, request)
}

/// Makes an agent through the owner's Host route, as the app does.
#[tokio::test]
async fn the_owner_sets_an_agents_picture_over_the_look_the_host_picked() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    within(Box::pin(async {
        let f = Fixture::serving().await;
        let (id, _) = make_agent(&f, &creation()).await;
        let appearance = f
            .browser
            .json_of(&format!("/v1/host/agents/{id}/appearance"))
            .await;
        let look = appearance["look"].as_object().expect("a look");
        assert_eq!(look.len(), 9, "{appearance}");
        assert_eq!(appearance["picture_revision"], Value::Null);
        let path = format!("/v1/host/agents/{id}/picture");
        let put = |body: Value| {
            let path = path.clone();
            let browser = &f.browser;
            async move {
                let reply = browser.write(Method::PUT, &path, ORIGIN, &body).send().await.expect("PUT");
                let status = reply.status();
                (status, reply.json::<Value>().await.expect("JSON"))
            }
        };
        let absent = f.browser.get(&path).send().await.expect("GET");
        assert_eq!(absent.status(), StatusCode::NOT_FOUND);

        let png = b"\x89PNG\r\n\x1a\na picture".as_slice();
        let picture = json!({"content_type": "image/png", "data": STANDARD.encode(png)});
        let operation = Uuid::new_v4();
        // A change that leaves a field out is refused, not read as a clear.
        let (status, _) = put(json!({"operation_id": operation, "expected_revision": null})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        for (body, code) in [
            (json!({"operation_id": Uuid::nil(), "expected_revision": null, "picture": picture}), "invalid_picture"),
            (json!({"operation_id": operation, "expected_revision": null,
                "picture": {"content_type": "image/gif", "data": STANDARD.encode(b"GIF89a")}}), "invalid_picture"),
            (json!({"operation_id": operation, "expected_revision": null,
                "picture": {"content_type": "image/png", "data": "not base64!"}}), "invalid_picture"),
        ] {
            let (status, refusal) = put(body).await;
            assert_eq!((status, refusal["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some(code)), "{refusal}");
        }

        let set = json!({"operation_id": operation, "expected_revision": null, "picture": picture});
        let (status, answer) = put(set.clone()).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let revision = answer["picture_revision"].as_str().expect("revision").to_owned();
        assert_eq!(revision.len(), 64);
        assert_eq!(put(set).await, (StatusCode::OK, answer.clone()), "a retry answers the same");
        let stored = f.browser.json_of(&path).await;
        assert_eq!(stored["revision"], revision.as_str());
        assert_eq!(STANDARD.decode(stored["data"].as_str().expect("data")).expect("base64"), png);
        assert_eq!(
            f.browser.json_of(&format!("/v1/host/agents/{id}/appearance")).await["picture_revision"],
            revision.as_str()
        );

        let (status, refusal) = put(json!({"operation_id": operation, "expected_revision": revision, "picture": null})).await;
        assert_eq!((status, refusal["code"].as_str()), (StatusCode::CONFLICT, Some("operation_reused")));
        let (status, refusal) = put(json!({"operation_id": Uuid::new_v4(), "expected_revision": null, "picture": null})).await;
        assert_eq!((status, refusal["code"].as_str()), (StatusCode::CONFLICT, Some("revision_conflict")));
        let (status, answer) = put(json!({"operation_id": Uuid::new_v4(), "expected_revision": revision, "picture": null})).await;
        assert_eq!((status, answer), (StatusCode::OK, json!({"picture_revision": null})));

        let stranger = Uuid::new_v4();
        for reply in [
            f.browser.get(&format!("/v1/host/agents/{stranger}/appearance")).send().await.expect("GET"),
            f.browser
                .write(Method::PUT, &format!("/v1/host/agents/{stranger}/picture"), ORIGIN,
                    &json!({"operation_id": Uuid::new_v4(), "expected_revision": null, "picture": null}))
                .send().await.expect("PUT"),
        ] {
            assert_eq!(reply.status(), StatusCode::NOT_FOUND);
            assert_eq!(reply.json::<Value>().await.expect("JSON")["code"], "not_found");
        }
        f.close().await;
    }))
    .await;
}

async fn make_agent(f: &Fixture, body: &Value) -> (AgentId, Value) {
    let created = f.browser.post("/v1/host/agents", body).await;
    assert_eq!(created.status(), StatusCode::OK);
    let record = created.json::<Value>().await.expect("receipt")["record"].clone();
    let id = AgentId::from_uuid(
        Uuid::parse_str(record["id"].as_str().expect("agent id")).expect("uuid"),
    );
    (id, record)
}

/// Every native file or shell tool the Host offers is absent from the request.
async fn assert_no_native_tools(f: &Fixture, request: &Value) {
    let tools: Vec<&str> = request["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name"))
        .collect();
    let options = f.browser.json_of("/v1/host/agents/options").await;
    let native = options["native_tools"].as_array().expect("native tools");
    assert!(!native.is_empty());
    for name in native {
        let name = name.as_str().expect("native tool name");
        assert!(!tools.contains(&name), "{name} is a native tool");
    }
}

/// The request the Android app sends when the owner makes an agent.
#[tokio::test]
async fn an_app_agent_speaks_from_its_soul_and_keeps_the_owners_profile() {
    within(Box::pin(async {
        let f = Fixture::serving().await;
        let body = json!({
            "operation_id": Uuid::new_v4(),
            "preset_id": "renoa.app.v9",
            "name": "Kcal",
            "purpose": "Count my calories.",
        });
        let (id, record) = make_agent(&f, &body).await;
        assert_eq!(record["preset_id"], "renoa.app.v9");
        assert_eq!(
            record["operational"]["documents"],
            json!({"soul": true, "user": true})
        );
        assert_eq!(
            record["operational"]["behavior"]["workspace_instructions"],
            "off"
        );
        assert_eq!(record["tool_selection"]["tools"], json!([]));
        let soul = f.root().join("agents").join(id.to_string()).join("SOUL.md");
        assert_eq!(
            std::fs::read_to_string(soul).expect("published SOUL.md"),
            APP_SOUL
        );

        // Workspace rules stay out of an everyday helper's prompt.
        let workspace = f.host.agent_workspace(id).await.expect("workspace");
        std::fs::write(workspace.join("AGENTS.md"), "WORKSPACE_RULE_MARKER\n").expect("rules");

        // With no profile yet, the agent finds agent_documents through plugin
        // search and saves the owner's first fact with tool_execute.
        let session = Uuid::new_v4();
        let (saved, request) = owner_turn(&f, id, session, REMEMBER).await;
        assert!(
            matches!(saved, LocalTurnOutcome::Completed { ref output, .. } if output == "Saved."),
            "{saved:?}"
        );
        let first = request["system_prompt"].as_str().expect("system prompt");
        assert!(first.contains(EMPTY_USER), "{first}");
        let profile = f
            .root()
            .join("users")
            .join(f.owner.as_uuid().to_string())
            .join("USER.md");
        assert_eq!(
            std::fs::read_to_string(profile).expect("saved USER.md"),
            "Vegetarian.\n"
        );

        let (_, request) = owner_turn(&f, id, session, "What should I eat tonight?").await;
        let prompt = request["system_prompt"].as_str().expect("system prompt");
        let rest = prompt
            .strip_prefix(APP_INSTRUCTIONS.trim_end())
            .expect("the prompt opens with the app instructions");
        let at = |marker: &str| {
            rest.find(marker)
                .unwrap_or_else(|| panic!("{marker}: {prompt}"))
        };
        let order = [
            at("\n\n<identity>\nYour name is Kcal.\n</identity>"),
            at("\n<purpose>\nWhat you were made for:\nCount my calories.\n</purpose>"),
            at("<soul source=\"SOUL.md\""),
            at("<user source=\"USER.md\""),
        ];
        assert_eq!(order[0], 0, "the identity follows the instructions");
        assert!(
            order.is_sorted(),
            "instructions, identity, purpose, soul, user: {prompt}"
        );
        assert!(rest.contains(APP_SOUL.trim_end()), "{prompt}");
        assert!(rest.contains("\nVegetarian.\n</user>"), "{prompt}");
        assert!(!prompt.contains("WORKSPACE_RULE_MARKER"), "{prompt}");
        assert_no_native_tools(&f, &request).await;

        // A rename reaches the next turn of the same session.
        f.host
            .rename_agent(
                id,
                Uuid::new_v4(),
                RenameAgent {
                    id,
                    expected_name: "Kcal".to_owned(),
                    name: "Plate".to_owned(),
                },
                CancellationToken::new(),
            )
            .await
            .expect("rename");
        let (_, request) = owner_turn(&f, id, session, "And tomorrow?").await;
        let renamed = request["system_prompt"].as_str().expect("system prompt");
        assert!(
            renamed.contains("<identity>\nYour name is Plate.\n</identity>"),
            "{renamed}"
        );
        assert!(!renamed.contains("Your name is Kcal."), "{renamed}");
        f.close().await;
    }))
    .await;
}

/// The owner's agent was made from `renoa.general.v1` before the app preset.
/// Moving it while the node serves it keeps its session and history, and its
/// next turn runs on the app preset.
#[tokio::test]
async fn a_served_general_agent_moves_onto_the_app_preset_between_turns() {
    within(Box::pin(async {
        let f = Fixture::serving().await;
        let body = json!({
            "operation_id": Uuid::new_v4(),
            "preset_id": "renoa.general.v1",
            "name": "Renoa",
        });
        let (id, record) = make_agent(&f, &body).await;
        let session = Uuid::new_v4();
        let (_, before) = owner_turn(&f, id, session, "FIRST_TURN_MARKER").await;
        assert!(
            !before["system_prompt"]
                .as_str()
                .expect("prompt")
                .contains("<soul")
        );

        let moved = f
            .host
            .move_agent_to_preset(id, AgentPresetId::new("renoa.app.v9").expect("preset id"))
            .await
            .expect("move");
        assert!(moved.changed);
        let soul = f.root().join("agents").join(id.to_string()).join("SOUL.md");
        assert_eq!(std::fs::read_to_string(soul).expect("SOUL.md"), APP_SOUL);

        let (_, after) = owner_turn(&f, id, session, "What should I eat tonight?").await;
        let prompt = after["system_prompt"].as_str().expect("prompt");
        assert!(prompt.starts_with(APP_INSTRUCTIONS.trim_end()), "{prompt}");
        assert!(prompt.contains(APP_SOUL.trim_end()), "{prompt}");
        assert!(prompt.contains(EMPTY_USER), "{prompt}");
        assert!(
            after["messages"].to_string().contains("FIRST_TURN_MARKER"),
            "the session keeps its history"
        );
        let definition = f.browser.json_of(&format!("/v1/host/agents/{id}")).await;
        assert_eq!(definition["name"], "Renoa");
        assert_eq!(definition["preset_id"], "renoa.app.v9");
        assert_eq!(definition["tool_selection"], record["tool_selection"]);
        f.close().await;
    }))
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_profile_save_that_cannot_apply_is_refused_not_offered_as_a_retry() {
    within(Box::pin(async {
        let f = Fixture::serving().await;
        let empty = f.browser.json_of("/v1/host/profile").await;
        let put = |body: Value| {
            f.browser
                .write(Method::PUT, "/v1/host/profile", ORIGIN, &body)
                .send()
        };
        let malformed = json!({"expected_revision": "latest", "content": "Hi.\n"});
        let refused = put(malformed).await.expect("malformed");
        assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);

        let elsewhere = tempfile::tempdir().expect("directory");
        let users = f.root().join("users");
        std::fs::create_dir(&users).expect("users");
        std::os::unix::fs::symlink(elsewhere.path(), users.join(f.owner.as_uuid().to_string()))
            .expect("link");
        let linked = json!({"expected_revision": empty["revision"], "content": "Escaped.\n"});
        let refused = put(linked).await.expect("linked");
        assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            refused.json::<Value>().await.expect("refusal")["code"],
            "invalid_profile"
        );
        assert!(
            std::fs::read_dir(elsewhere.path())
                .expect("directory")
                .next()
                .is_none(),
            "a linked profile must not receive the save"
        );
        f.close().await;
    }))
    .await;
}

/// Provisions the operator and one specialist, then gives the specialist a
/// standing automation the owner can pause.
async fn seed_automation(host: &LocalHost) -> AutomationRecord {
    let provision = |preset: &str, name: &str| {
        AgentCreateRequest::from_preset(
            Uuid::new_v4(),
            AgentPresetId::new(preset).expect("preset id"),
            name,
        )
    };
    let creator = || AgentCreator::System {
        component: "host-control-test".to_owned(),
    };
    let parent = host
        .create_agent(
            creator(),
            AgentCreationOrigin::Provisioning,
            provision("renoa.personal.arcee.v7", "Arcee"),
            CancellationToken::new(),
        )
        .await
        .expect("operator")
        .id;
    let child = host
        .create_agent(
            creator(),
            AgentCreationOrigin::Provisioning,
            provision("renoa.general.v1", "News")
                .with_instructions("Read news")
                .with_tools(["write_file".to_owned()]),
            CancellationToken::new(),
        )
        .await
        .expect("specialist")
        .id;
    host.manage_automation(
        parent,
        Uuid::new_v4(),
        AutomationMutation::Create {
            spec: AutomationSpec {
                agent_id: child,
                name: "Brief".into(),
                prompt: "Do not expose this standing prompt in the mutation receipt".into(),
                schedule: AutomationSchedule::Cron {
                    expression: "0 */12 * * *".to_owned(),
                    timezone: "UTC".to_owned(),
                },
                enabled: true,
                check: None,
            },
        },
        0,
        CancellationToken::new(),
    )
    .await
    .expect("automation")
}

fn pause(revision: i64, enabled: bool) -> Value {
    json!({"operation_id": Uuid::new_v4(), "expected_revision": revision, "enabled": enabled})
}

fn endpoint(automation: &AutomationRecord) -> String {
    format!("/v1/host/automations/{}/enabled", automation.id)
}

#[tokio::test]
async fn automation_writes_take_a_strict_bounded_request() {
    within(Box::pin(async {
        let mut f = Fixture::new().await;
        let automation = seed_automation(&f.host).await;
        f.start_node().await;
        let path = endpoint(&automation);
        let mut forged = pause(1, false);
        forged["actor_id"] = json!(f.owner);
        for (body, status) in [
            (forged, StatusCode::UNPROCESSABLE_ENTITY),
            (
                json!({"operation_id": "bad", "enabled": false}),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                json!({"oversized": "a".repeat(5000)}),
                StatusCode::PAYLOAD_TOO_LARGE,
            ),
        ] {
            assert_eq!(f.browser.post(&path, &body).await.status(), status);
        }
        let unknown = f
            .browser
            .post(
                &format!("/v1/host/automations/{}/enabled", Uuid::new_v4()),
                &pause(1, false),
            )
            .await;
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            f.host
                .automation(automation.spec.agent_id, automation.id)
                .await
                .expect("unchanged"),
            automation
        );
        f.close().await;
    }))
    .await;
}

/// The site gateway on a loopback port, serving `home`'s published sites.
struct Gateway {
    origin: String,
    stop: CancellationToken,
    served: JoinHandle<std::io::Result<()>>,
}

impl Gateway {
    async fn start(home: &renoa_local::RenoaHome) -> Self {
        Self::start_with_endpoint(home, "wss://renoa.live/ws").await
    }

    async fn start_with_endpoint(home: &renoa_local::RenoaHome, endpoint: &str) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind gateway");
        let origin = format!("http://{}", listener.local_addr().expect("address"));
        let stop = CancellationToken::new();
        let task_stop = stop.clone();
        let endpoint = endpoint.to_owned();
        let sites = renoa_local::Sites::open(home);
        let apps = renoa_local::Apps::open(home);
        let served = tokio::spawn(async move {
            renoa_node::serve_site_gateway(listener, sites, apps, &endpoint, task_stop).await
        });
        Self {
            origin,
            stop,
            served,
        }
    }

    fn get(&self, path: &str) -> RequestBuilder {
        Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("client")
            .get(format!("{}{path}", self.origin))
    }

    async fn text(&self, path: &str) -> (StatusCode, String) {
        let response = self.get(path).send().await.expect("gateway answers");
        let status = response.status();
        (status, response.text().await.expect("body"))
    }

    /// The status for `path` sent as written, which no URL parser tidies.
    async fn raw_status(&self, path: &str) -> u16 {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let address = self.origin.trim_start_matches("http://");
        let mut stream = tokio::net::TcpStream::connect(address)
            .await
            .expect("connect gateway");
        stream
            .write_all(
                format!("GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .expect("send request");
        let mut answer = String::new();
        stream
            .read_to_string(&mut answer)
            .await
            .expect("read answer");
        answer
            .split(' ')
            .nth(1)
            .and_then(|code| code.parse().ok())
            .expect("status line")
    }

    async fn stop(self) {
        self.stop.cancel();
        self.served
            .await
            .expect("gateway task")
            .expect("gateway stops cleanly");
    }
}

/// The gateway answers for the first publish: the bare name redirects, the
/// page and its module script load, a clip seeks, and hostile paths miss.
async fn serves_the_first_snapshot(gateway: &Gateway, clip: &[u8]) {
    let bare = gateway.get("/sites/demo").send().await.expect("bare");
    assert_eq!(bare.status(), StatusCode::PERMANENT_REDIRECT);
    assert_eq!(bare.headers()["location"], "/sites/demo/");

    let index = gateway.get("/sites/demo/").send().await.expect("index");
    assert_eq!(index.status(), StatusCode::OK);
    assert!(
        index.headers()["content-type"]
            .to_str()
            .expect("type")
            .starts_with("text/html")
    );
    assert_eq!(index.headers()["x-content-type-options"], "nosniff");
    assert!(index.text().await.expect("index").contains("<h1>v1</h1>"));

    // A module script loads with no cookie, ticket or CORS from the page.
    let script = gateway
        .get("/sites/demo/assets/app.js")
        .send()
        .await
        .expect("script");
    assert_eq!(script.status(), StatusCode::OK);
    assert!(
        script.headers()["content-type"]
            .to_str()
            .expect("type")
            .starts_with("text/javascript")
    );

    // A clip seeks: a byte range is answered with that range alone.
    let ranged = gateway
        .get("/sites/demo/assets/clip.mp4")
        .header("range", "bytes=1000-1999")
        .send()
        .await
        .expect("range");
    assert_eq!(ranged.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(ranged.headers()["content-type"], "video/mp4");
    assert_eq!(
        ranged.bytes().await.expect("range body").as_ref(),
        &clip[1000..2000]
    );

    for hostile in [
        "/sites/demo/../demo/index.html",
        "/sites/demo/%2e%2e/demo/index.html",
        "/sites/demo/assets/%2e%2e%2findex.html",
        "/sites/demo//index.html",
        "/sites/other/",
        "/sites/Demo/",
    ] {
        assert_eq!(gateway.raw_status(hostile).await, 404, "{hostile}");
    }
}

#[tokio::test]
async fn gateway_previews_fall_back_to_no_framing_when_the_coordinator_origin_is_unknown() {
    within(Box::pin(async {
        let f = Fixture::serving().await;
        let home = renoa_local::RenoaHome::at(f.root()).expect("home");
        for endpoint in ["not a websocket endpoint", "wss://*.renoa.live/ws", ""] {
            let gateway = Gateway::start_with_endpoint(&home, endpoint).await;
            for path in ["/sites/demo/", "/apps/demo/"] {
                let response = gateway.get(path).send().await.expect("gateway answers");
                assert_eq!(
                    response.status(),
                    StatusCode::NOT_FOUND,
                    "{endpoint} {path}"
                );
                assert_eq!(
                    content_security_policies(&response),
                    vec!["frame-ancestors 'none'".to_owned()],
                    "{endpoint} {path}"
                );
            }
            gateway.stop().await;
        }
        f.close().await;
    }))
    .await;
}

#[tokio::test]
async fn published_sites_carry_the_full_gateway_url_when_the_gateway_is_configured() {
    within(Box::pin(async {
        let mut f = Fixture::with_setup(Some("https://sites.example.com/"), None, None).await;
        f.start_node().await;
        let created = f.browser.post("/v1/host/agents", &creation()).await;
        assert_eq!(created.status(), StatusCode::OK);
        let receipt: Value = created.json().await.expect("receipt");
        let agent = AgentId::from_uuid(
            Uuid::parse_str(receipt["record"]["id"].as_str().expect("agent id")).expect("uuid"),
        );
        let workspace = f.host.agent_workspace(agent).await.expect("workspace");
        std::fs::create_dir_all(workspace.join("dist")).expect("create dist");
        std::fs::write(workspace.join("dist/index.html"), "<h1>demo</h1>").expect("write index");
        let home = renoa_local::RenoaHome::at(f.root()).expect("home");
        renoa_local::Sites::open(&home)
            .publish(
                agent,
                Some(f.owner.as_uuid()),
                workspace,
                "demo".to_owned(),
                "dist".to_owned(),
            )
            .await
            .expect("publish");
        let listed = f.browser.json_of("/v1/host/sites").await;
        assert_eq!(listed["sites"][0]["path"], "/sites/demo/");
        assert_eq!(
            listed["sites"][0]["url"],
            "https://sites.example.com/sites/demo/"
        );
        f.close().await;
    }))
    .await;
}

#[tokio::test]
async fn the_gateway_serves_a_published_snapshot_until_it_is_replaced_or_unpublished() {
    within(Box::pin(async {
        let f = Fixture::serving().await;
        let created = f.browser.post("/v1/host/agents", &creation()).await;
        assert_eq!(created.status(), StatusCode::OK);
        let receipt: Value = created.json().await.expect("receipt");
        let agent = AgentId::from_uuid(
            Uuid::parse_str(receipt["record"]["id"].as_str().expect("agent id")).expect("uuid"),
        );
        let workspace = f.host.agent_workspace(agent).await.expect("workspace");
        let dist = workspace.join("dist");
        std::fs::create_dir_all(dist.join("assets")).expect("create dist");
        std::fs::write(
            dist.join("index.html"),
            "<!doctype html><h1>v1</h1><script type=\"module\" src=\"assets/app.js\"></script>",
        )
        .expect("write v1 index");
        let clip: Vec<u8> = (0..=255u8).cycle().take(4096).collect();
        std::fs::write(dist.join("assets/app.js"), "console.log('v1');").expect("write v1 js");
        std::fs::write(dist.join("assets/clip.mp4"), &clip).expect("write clip");

        let home = renoa_local::RenoaHome::at(f.root()).expect("home");
        let sites = renoa_local::Sites::open(&home);
        let publish = || {
            sites.publish(
                agent,
                Some(f.owner.as_uuid()),
                workspace.clone(),
                "demo".to_owned(),
                "dist".to_owned(),
            )
        };
        assert_eq!(publish().await.expect("publish v1").path, "/sites/demo/");
        let listed = f.browser.json_of("/v1/host/sites").await;
        assert_eq!(listed["sites"][0]["name"], "demo");
        assert_eq!(listed["sites"][0]["path"], "/sites/demo/");
        assert!(
            listed["sites"][0].get("url").is_none(),
            "a Host without a site gateway omits url: {listed}"
        );

        let gateway = Gateway::start(&home).await;
        let framed = gateway.get("/sites/demo/").send().await.expect("site root");
        assert_eq!(framed.status(), StatusCode::OK);
        assert_eq!(
            content_security_policies(&framed),
            vec!["frame-ancestors https://renoa.live"]
        );
        let not_allowed = Client::new()
            .post(format!("{}/sites/demo/", gateway.origin))
            .send()
            .await
            .expect("method refusal");
        assert_eq!(not_allowed.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            content_security_policies(&not_allowed),
            vec!["frame-ancestors https://renoa.live"],
            "router-generated responses still carry the preview policy"
        );
        serves_the_first_snapshot(&gateway, &clip).await;

        // Editing the workspace changes nothing until the next publish.
        std::fs::write(dist.join("index.html"), "<h1>v2</h1>").expect("write v2 index");
        std::fs::remove_file(dist.join("assets/app.js")).expect("remove workspace asset");
        assert!(gateway.text("/sites/demo/").await.1.contains("<h1>v1</h1>"));
        publish().await.expect("publish v2");
        assert_eq!(
            gateway.text("/sites/demo/").await,
            (StatusCode::OK, "<h1>v2</h1>".to_owned())
        );
        assert_eq!(
            gateway.text("/sites/demo/assets/app.js").await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            std::fs::read_dir(home.sites()).expect("sites dir").count(),
            1,
            "the superseded snapshot is removed"
        );

        let unpublish = f
            .browser
            .post("/v1/host/sites/demo/unpublish", &json!({}))
            .await;
        assert_eq!(unpublish.status(), StatusCode::OK);
        assert_eq!(
            unpublish.json::<Value>().await.expect("unpublish body"),
            json!({"name": "demo", "unpublished": true})
        );
        assert_eq!(
            f.browser.json_of("/v1/host/sites").await,
            json!({"sites": []})
        );
        assert_eq!(gateway.text("/sites/demo/").await.0, StatusCode::NOT_FOUND);
        assert_eq!(
            std::fs::read_dir(home.sites()).expect("sites dir").count(),
            0
        );
        gateway.stop().await;
        f.close().await;
    }))
    .await;
}

struct LiveAppCleanup(std::path::PathBuf);

impl Drop for LiveAppCleanup {
    fn drop(&mut self) {
        let _ = renoa_local::reset_host_data_root(&self.0);
    }
}

const STUDIO_SERVER_PY: &str = r#"import base64, hashlib, http.server, json, os, uuid

HOST = os.environ["STUDIO_HOST"]
PORT = int(os.environ["STUDIO_PORT"])
BASE_PATH = os.environ["BASE_PATH"]
BOOT_ID = uuid.uuid4().hex

class StudioHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def do_GET(self):
        if self.path == "/" or self.path == "/index.html":
            with open("index.html", "rb") as f:
                data = f.read()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        elif self.path == "/manifest.json":
            with open("manifest.json", "r") as f:
                manifest = json.load(f)
            manifest["base_path"] = BASE_PATH
            manifest["boot_id"] = BOOT_ID
            data = json.dumps(manifest).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        elif self.path == "/clip.mp4":
            with open("clip.mp4", "rb") as f:
                clip = f.read()
            rng = self.headers.get("Range")
            if rng and rng.startswith("bytes="):
                spec = rng[6:].split("-", 1)
                start = int(spec[0]) if spec[0] else 0
                end = int(spec[1]) if spec[1] else len(clip) - 1
                chunk = clip[start : end + 1]
                self.send_response(206)
                self.send_header("Content-Type", "video/mp4")
                self.send_header("Content-Range", f"bytes {start}-{end}/{len(clip)}")
                self.send_header("Content-Length", str(len(chunk)))
                self.end_headers()
                self.wfile.write(chunk)
            else:
                self.send_response(200)
                self.send_header("Content-Type", "video/mp4")
                self.send_header("Content-Length", str(len(clip)))
                self.end_headers()
                self.wfile.write(clip)
        elif self.path == "/old-path":
            self.send_response(302)
            self.send_header("Location", "/new-path?tab=1")
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif self.path == "/abs-redir":
            self.send_response(302)
            self.send_header("Location", f"http://127.0.0.1:{PORT}/from-abs?x=1")
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif self.path == "/cookies":
            body = json.dumps({"cookie": self.headers.get("Cookie", "")}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        elif self.path == "/bad-cookie":
            self.send_response(200)
            self.send_header("Set-Cookie", "__Host-renoa_session=hijacked; Path=/")
            self.send_header("Content-Length", "2")
            self.end_headers()
            self.wfile.write(b"ok")
        elif self.path == "/csp":
            body = b"<h1>own csp</h1>"
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Security-Policy", "default-src 'self'")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        elif self.path == "/ws" and self.headers.get("Upgrade", "").lower() == "websocket":
            key = self.headers["Sec-WebSocket-Key"]
            accept = base64.b64encode(
                hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()
            ).decode()
            self.send_response(101, "Switching Protocols")
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.send_header("Sec-WebSocket-Accept", accept)
            self.end_headers()
            self.close_connection = True
            conn = self.connection
            while True:
                hdr = conn.recv(2)
                if len(hdr) < 2:
                    break
                opcode = hdr[0] & 0x0F
                if opcode == 8:
                    break
                length = hdr[1] & 0x7F
                masked = (hdr[1] & 0x80) != 0
                if length == 126:
                    length = int.from_bytes(conn.recv(2), "big")
                mask = conn.recv(4) if masked else b""
                payload = bytearray()
                while len(payload) < length:
                    chunk = conn.recv(length - len(payload))
                    if not chunk:
                        break
                    payload.extend(chunk)
                if masked:
                    for i in range(len(payload)):
                        payload[i] ^= mask[i % 4]
                if opcode == 1:
                    msg = b"echo:" + bytes(payload)
                    frame = bytearray([0x81, len(msg)]) + msg
                    conn.sendall(frame)
        else:
            self.send_error(404)

    def log_message(self, fmt, *args):
        pass

http.server.ThreadingHTTPServer((HOST, PORT), StudioHandler).serve_forever()
"#;

fn write_studio_fixture(workspace: &std::path::Path) -> Vec<u8> {
    let studio = workspace.join("studio");
    std::fs::create_dir_all(&studio).expect("studio dir");
    std::fs::write(
        studio.join("index.html"),
        "<!doctype html><h1>Media Studio</h1>",
    )
    .expect("write studio html");
    std::fs::write(studio.join("manifest.json"), r#"{"title":"Studio E2E"}"#)
        .expect("write studio manifest");
    let clip: Vec<u8> = (0..=255u8).cycle().take(4096).collect();
    std::fs::write(studio.join("clip.mp4"), &clip).expect("write clip");
    std::fs::write(studio.join("serve.py"), STUDIO_SERVER_PY).expect("write serve.py");
    clip
}

fn content_security_policies(response: &reqwest::Response) -> Vec<String> {
    response
        .headers()
        .get_all("content-security-policy")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_owned)
        .collect()
}

async fn assert_studio_gateway_framing(gateway: &Gateway) {
    let bare = gateway.get("/apps/studio").send().await.expect("bare");
    assert_eq!(
        content_security_policies(&bare),
        vec!["frame-ancestors https://renoa.live"]
    );
    let index = gateway.get("/apps/studio/").send().await.expect("index");
    assert_eq!(
        content_security_policies(&index),
        vec!["frame-ancestors https://renoa.live"]
    );
    let own_csp = gateway.get("/apps/studio/csp").send().await.expect("csp");
    assert_eq!(own_csp.status(), StatusCode::OK);
    assert_eq!(
        content_security_policies(&own_csp),
        vec![
            "default-src 'self'".to_owned(),
            "frame-ancestors https://renoa.live".to_owned()
        ],
        "the app's own CSP is preserved beside the frame-ancestors header"
    );
}

async fn assert_studio_gateway_serves(gateway: &Gateway, clip: &[u8]) -> String {
    assert_studio_gateway_framing(gateway).await;
    let bare = gateway.get("/apps/studio").send().await.expect("bare");
    assert_eq!(bare.status(), StatusCode::PERMANENT_REDIRECT);
    assert_eq!(bare.headers()["location"], "/apps/studio/");

    let index = gateway.get("/apps/studio/").send().await.expect("index");
    assert_eq!(index.status(), StatusCode::OK);
    assert!(
        index.headers()["content-type"]
            .to_str()
            .expect("content-type")
            .starts_with("text/html")
    );
    assert!(index.text().await.expect("html").contains("Media Studio"));

    let manifest: Value = gateway
        .get("/apps/studio/manifest.json")
        .send()
        .await
        .expect("manifest")
        .json()
        .await
        .expect("manifest json");
    assert_eq!(manifest["title"], "Studio E2E");
    assert_eq!(manifest["base_path"], "/apps/studio");
    let boot_id = manifest["boot_id"]
        .as_str()
        .expect("initial boot_id")
        .to_owned();

    let ranged = gateway
        .get("/apps/studio/clip.mp4")
        .header("range", "bytes=0-3")
        .send()
        .await
        .expect("ranged clip");
    assert_eq!(ranged.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(ranged.headers()["content-type"], "video/mp4");
    assert_eq!(ranged.bytes().await.expect("bytes").as_ref(), &clip[0..4]);

    let redir = gateway
        .get("/apps/studio/old-path")
        .send()
        .await
        .expect("redirect");
    assert_eq!(redir.status(), StatusCode::FOUND);
    assert_eq!(redir.headers()["location"], "/apps/studio/new-path?tab=1");

    let abs_redir = gateway
        .get("/apps/studio/abs-redir")
        .send()
        .await
        .expect("abs redirect");
    assert_eq!(abs_redir.status(), StatusCode::FOUND);
    assert_eq!(abs_redir.headers()["location"], "/apps/studio/from-abs?x=1");

    let cookies: Value = gateway
        .get("/apps/studio/cookies")
        .header(
            "cookie",
            "__Host-renoa_session=secret123; theme=dark; __host-renoa_csrf=abc",
        )
        .send()
        .await
        .expect("cookies")
        .json()
        .await
        .expect("cookies json");
    let received_cookie = cookies["cookie"].as_str().expect("cookie string");
    assert!(received_cookie.contains("theme=dark"), "{cookies}");
    assert!(!received_cookie.contains("secret123"), "{cookies}");
    assert!(!received_cookie.contains("renoa_"), "{cookies}");

    let bad_cookie = gateway
        .get("/apps/studio/bad-cookie")
        .send()
        .await
        .expect("bad-cookie");
    assert_eq!(bad_cookie.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        bad_cookie.text().await.expect("bad-cookie body"),
        "Upstream live app attempted to set a reserved cookie."
    );

    assert_studio_ws_echo(gateway).await;

    for missing in [
        "/apps/other/",
        "/apps/studio/../studio/manifest.json",
        "/apps/studio/./manifest.json",
        "/apps/studio//manifest.json",
        "/apps/studio/%2e%2e/manifest.json",
        "/apps/studio/manifest.json%3fspoof=1",
        "/apps/studio/manifest.json%23frag",
    ] {
        assert_eq!(gateway.raw_status(missing).await, 404, "{missing}");
    }
    boot_id
}

async fn assert_studio_ws_echo(gateway: &Gateway) {
    use futures_util::{SinkExt as _, StreamExt as _};
    use tokio_tungstenite::tungstenite::Message;

    let ws_url = format!(
        "ws://{}/apps/studio/ws",
        gateway.origin.trim_start_matches("http://")
    );
    let (mut socket, response) = tokio_tungstenite::connect_async(&ws_url)
        .await
        .expect("connect gateway websocket");
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    socket
        .send(Message::Text("hello-ws".into()))
        .await
        .expect("send ws text");
    let echoed = socket.next().await.expect("ws frame").expect("ws ok");
    assert_eq!(echoed, Message::Text("echo:hello-ws".into()));
    let _ = socket.close(None).await;
}

async fn assert_stopped_studio_rejects_traversal_and_bad_control(
    f: &Fixture,
    gateway: &Gateway,
    port: u16,
) {
    let listed_stopped = f.browser.json_of("/v1/host/apps").await;
    assert_eq!(listed_stopped["apps"][0]["state"], "stopped");
    assert!(
        Client::new()
            .get(format!("http://127.0.0.1:{port}/manifest.json"))
            .send()
            .await
            .is_err(),
        "stopped app must close its loopback port"
    );
    for missing in [
        "/apps/studio/./manifest.json",
        "/apps/studio//manifest.json",
        "/apps/studio/%2e%2e/manifest.json",
        "/apps/studio/manifest.json%3fspoof=1",
        "/apps/studio/manifest.json%23frag",
    ] {
        assert_eq!(gateway.raw_status(missing).await, 404, "stopped {missing}");
    }
    assert_eq!(
        f.browser.json_of("/v1/host/apps").await["apps"][0]["state"],
        "stopped",
        "rejected traversal paths must not wake a stopped app"
    );
    assert_eq!(
        f.browser
            .post("/v1/host/apps/Bad_Name/stop", &json!({}))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        f.browser
            .post("/v1/host/apps/unknown/stop", &json!({}))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

async fn assert_failed_studio_returns_sanitized_502(
    f: &Fixture,
    gateway: &Gateway,
    workspace: &std::path::Path,
) {
    std::fs::write(
        workspace.join("studio/serve.py"),
        "import sys\nprint('FATAL /var/tmp/secret-trace-do-not-leak', flush=True)\nsys.exit(1)\n",
    )
    .expect("overwrite studio with crashing script");
    let failed_gateway = gateway
        .get("/apps/studio/")
        .send()
        .await
        .expect("failed wake");
    assert_eq!(failed_gateway.status(), StatusCode::BAD_GATEWAY);
    let failed_body = failed_gateway.text().await.expect("502 body");
    assert_eq!(failed_body, "Upstream live app is unavailable.");
    assert!(!failed_body.contains("secret-trace-do-not-leak"));
    assert!(!failed_body.contains("/var/tmp"));
    assert_eq!(
        f.browser.json_of("/v1/host/apps").await["apps"][0]["state"],
        "failed"
    );
}

#[tokio::test]
async fn live_studio_app_survives_node_restart_stops_by_owner_and_wakes_on_demand() {
    within(Box::pin(async {
        let mut f = Fixture::with_setup(Some("https://sites.example.com/"), None, None).await;
        f.start_node().await;
        let _cleanup = LiveAppCleanup(f.root());

        let created = f.browser.post("/v1/host/agents", &creation()).await;
        assert_eq!(created.status(), StatusCode::OK);
        let receipt: Value = created.json().await.expect("receipt");
        let agent = AgentId::from_uuid(
            Uuid::parse_str(receipt["record"]["id"].as_str().expect("agent id")).expect("uuid"),
        );

        let workspace = f.host.agent_workspace(agent).await.expect("workspace");
        let clip = write_studio_fixture(&workspace);

        let home = renoa_local::RenoaHome::at(f.root()).expect("home");
        let started = renoa_local::Apps::open(&home)
            .start(
                agent,
                Some(f.owner.as_uuid()),
                &workspace,
                "studio",
                "studio",
                "STUDIO_HOST=127.0.0.1 STUDIO_PORT=$PORT python3 serve.py",
            )
            .await
            .expect("start studio live app");
        assert_eq!(started.state, renoa_local::AppState::Running);

        let gateway = Gateway::start(&home).await;
        let initial_boot_id = assert_studio_gateway_serves(&gateway, &clip).await;

        let listed = f.browser.json_of("/v1/host/apps").await;
        assert_eq!(listed["apps"].as_array().expect("apps").len(), 1);
        assert_eq!(listed["apps"][0]["name"], "studio");
        assert_eq!(listed["apps"][0]["state"], "running");
        assert_eq!(listed["apps"][0]["path"], "/apps/studio/");
        assert_eq!(
            listed["apps"][0]["url"], "https://sites.example.com/apps/studio/",
            "a configured gateway origin attaches the full URL without doubling slashes"
        );
        assert_eq!(listed["apps"][0]["port"], started.port);

        // Restart node and gateway: the supervised app process survives with the same boot_id.
        gateway.stop().await;
        f.stop_node().await;
        renoa_local::Apps::open(&home)
            .reconcile_on_startup()
            .await
            .expect("reconcile on node restart");
        f.start_node().await;
        let gateway = Gateway::start(&home).await;

        let after_restart: Value = gateway
            .get("/apps/studio/manifest.json")
            .send()
            .await
            .expect("manifest after restart")
            .json()
            .await
            .expect("json after restart");
        assert_eq!(
            after_restart["boot_id"].as_str(),
            Some(initial_boot_id.as_str())
        );

        let stopped = f
            .browser
            .post("/v1/host/apps/studio/stop", &json!({}))
            .await;
        assert_eq!(stopped.status(), StatusCode::OK);
        let stopped_body: Value = stopped.json().await.expect("stop");
        assert_eq!(stopped_body["state"], "stopped");
        assert_eq!(
            stopped_body["url"],
            "https://sites.example.com/apps/studio/"
        );
        assert_stopped_studio_rejects_traversal_and_bad_control(&f, &gateway, started.port).await;

        // Next gateway request wakes the stopped app on demand and serves its response.
        let woken: Value = gateway
            .get("/apps/studio/manifest.json")
            .send()
            .await
            .expect("wake on request")
            .json()
            .await
            .expect("woken json");
        assert_eq!(woken["title"], "Studio E2E");
        assert_eq!(woken["base_path"], "/apps/studio");
        assert_ne!(woken["boot_id"].as_str(), Some(initial_boot_id.as_str()));
        assert_eq!(
            f.browser.json_of("/v1/host/apps").await["apps"][0]["state"],
            "running"
        );

        assert_eq!(
            f.browser
                .post("/v1/host/apps/studio/stop", &json!({}))
                .await
                .status(),
            StatusCode::OK
        );

        assert_failed_studio_returns_sanitized_502(&f, &gateway, &workspace).await;

        gateway.stop().await;
        f.close().await;
    }))
    .await;
}

#[tokio::test]
async fn a_receipt_survives_a_node_restart_and_stale_edits_leave_the_record_intact() {
    within(Box::pin(async {
        let mut f = Fixture::new().await;
        let automation = seed_automation(&f.host).await;
        f.start_node().await;
        let path = endpoint(&automation);

        let paused = pause(1, false);
        let response = f.browser.post(&path, &paused).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let receipt: Value = response.json().await.expect("receipt");
        assert_eq!(receipt["enabled"], false);
        assert_eq!(receipt["revision"], 2);
        assert!(
            receipt.get("spec").is_none(),
            "the receipt keeps the prompt out"
        );
        assert_eq!(
            f.host
                .automation(automation.spec.agent_id, automation.id)
                .await
                .expect("same Host record")
                .revision,
            2
        );

        f.stop_node().await;
        f.start_node().await;
        let replayed = f.browser.post(&path, &paused).await;
        assert_eq!(replayed.json::<Value>().await.expect("replay"), receipt);
        assert_eq!(
            f.browser.post(&path, &pause(1, true)).await.status(),
            StatusCode::CONFLICT
        );
        let resumed = f.browser.post(&path, &pause(2, true)).await;
        assert_eq!(resumed.status(), StatusCode::OK);
        assert_eq!(
            resumed.json::<Value>().await.expect("resume")["revision"],
            3
        );
        // A delayed duplicate returns the historical acknowledgement.
        let late = f.browser.post(&path, &paused).await;
        assert_eq!(late.json::<Value>().await.expect("historical"), receipt);
        let snapshot = f.browser.json_of("/v1/host").await;
        assert_eq!(snapshot["automations"][0]["enabled"], true);
        assert_eq!(snapshot["automations"][0]["revision"], 3);

        // A Host replaced under a running node is not served as the old one.
        rusqlite::Connection::open(f.root().join("state/host.sqlite3"))
            .expect("catalog")
            .execute(
                "UPDATE host_identity SET host_id=?1",
                [Uuid::new_v4().to_string()],
            )
            .expect("replace Host");
        assert_eq!(
            f.browser.post(&path, &paused).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        let profile = f.browser.get("/v1/host/profile").send().await.expect("GET");
        assert_eq!(profile.status(), StatusCode::SERVICE_UNAVAILABLE);
        f.close().await;
    }))
    .await;
}

#[tokio::test]
async fn an_expired_once_schedule_cannot_be_resumed() {
    within(Box::pin(async {
        let mut f = Fixture::new().await;
        let automation = seed_automation(&f.host).await;
        let mut spec = automation.spec.clone();
        spec.schedule = AutomationSchedule::Once {
            at: "1970-01-01T00:00:01Z".into(),
        };
        spec.enabled = false;
        f.host
            .manage_automation(
                spec.agent_id,
                Uuid::new_v4(),
                AutomationMutation::Update {
                    id: automation.id,
                    expected_revision: 1,
                    spec,
                },
                2000,
                CancellationToken::new(),
            )
            .await
            .expect("paused expired schedule");
        f.start_node().await;
        let response = f
            .browser
            .post(&endpoint(&automation), &pause(2, true))
            .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            response.json::<Value>().await.expect("validation")["code"],
            "invalid_schedule"
        );
        f.close().await;
    }))
    .await;
}

#[tokio::test]
async fn the_owner_names_the_main_agent_from_the_revision_it_read() {
    within(Box::pin(async {
        let mut f = Fixture::new().await;
        let second = json!(seed_automation(&f.host).await.spec.agent_id);
        f.start_node().await;
        let observed = f.browser.json_of("/v1/host").await;
        let first = observed["main_agent"]["main_agent_id"].clone();
        assert_eq!(observed["main_agent"]["revision"], 1);
        assert_ne!(first, second, "the first agent made is the main agent");

        let change = json!({"operation_id": Uuid::new_v4(), "expected_revision": 1, "agent_id": second});
        let response = f.browser.post("/v1/host/main-agent", &change).await;
        assert_eq!(response.status(), StatusCode::OK);
        let named: Value = response.json().await.expect("main agent");
        assert_eq!(named, json!({"main_agent_id": second, "revision": 2}));
        assert_eq!(f.browser.json_of("/v1/host").await["main_agent"], named);
        let retried = f.browser.post("/v1/host/main-agent", &change).await;
        assert_eq!(retried.status(), StatusCode::OK);
        assert_eq!(retried.json::<Value>().await.expect("receipt"), named);

        let mut another_body = change.clone();
        another_body["agent_id"] = first.clone();
        let mut forged = change.clone();
        forged["principal_id"] = json!(Uuid::new_v4());
        for (body, status, code) in [
            (another_body, StatusCode::CONFLICT, "operation_conflict"),
            (
                json!({"operation_id": Uuid::new_v4(), "expected_revision": 1, "agent_id": first}),
                StatusCode::CONFLICT,
                "revision_conflict",
            ),
            (
                json!({"operation_id": Uuid::new_v4(), "expected_revision": 2, "agent_id": Uuid::new_v4()}),
                StatusCode::NOT_FOUND,
                "not_found",
            ),
            (forged, StatusCode::UNPROCESSABLE_ENTITY, "invalid_request"),
            (
                json!({"oversized": "a".repeat(5000)}),
                StatusCode::PAYLOAD_TOO_LARGE,
                "body_too_large",
            ),
        ] {
            let refused = f.browser.post("/v1/host/main-agent", &body).await;
            assert_eq!(refused.status(), status, "{body}");
            assert_eq!(refused.json::<Value>().await.expect("refusal")["code"], code);
        }
        assert_eq!(f.browser.json_of("/v1/host").await["main_agent"], named);
        f.close().await;
    }))
    .await;
}

/// Runs `automation` now through the relay, as the feed's `retry` does, and
/// records the run's failure: the node here runs no schedule.
async fn retried_and_failed(f: &Fixture, automation: &AutomationRecord) {
    let run = format!("/v1/host/automations/{}/run", automation.id);
    let operation = json!({"operation_id": Uuid::new_v4()});
    let admitted = f.browser.post(&run, &operation).await;
    assert_eq!(admitted.status(), StatusCode::OK);
    let receipt: Value = admitted.json().await.expect("receipt");
    assert_eq!(receipt["id"], json!(automation.id));
    let replayed = f.browser.post(&run, &operation).await;
    assert_eq!(replayed.json::<Value>().await.expect("replay"), receipt);
    let busy = f
        .browser
        .post(&run, &json!({"operation_id": Uuid::new_v4()}))
        .await;
    assert_eq!(busy.status(), StatusCode::CONFLICT);
    assert_eq!(
        busy.json::<Value>().await.expect("busy")["code"],
        "run_in_progress"
    );

    let scheduler = f.host.automation_scheduler().expect("the schedule");
    let reason = "Scheduled run failed: https://api.example.com refused web_fetch";
    scheduler
        .finish_run(
            Uuid::parse_str(operation["operation_id"].as_str().expect("id")).expect("uuid"),
            renoa_local::RunOutcome::Failed {
                reason: reason.to_owned(),
                failed_tool_calls: 1,
            },
            1,
        )
        .await
        .expect("the run failed");
}

#[tokio::test]
async fn the_owner_retries_reads_sees_and_dismisses_the_feed_through_the_relay() {
    within(Box::pin(async {
        let mut f = Fixture::new().await;
        let automation = seed_automation(&f.host).await;
        f.start_node().await;
        retried_and_failed(&f, &automation).await;

        let page = f.browser.json_of("/v1/host/feed").await;
        assert_eq!(page["today"], "1 thing needs you.");
        assert_eq!(
            (page["unread"].clone(), page["seen_through"].clone()),
            (json!(1), json!(0))
        );
        let item = &page["items"][0];
        assert_eq!(item["kind"], "problem");
        assert_eq!(item["action"], "retry");
        assert_eq!(item["subject_id"], json!(automation.id));
        assert_eq!(item["agent"]["name"], "News");
        assert_eq!(item["title"], "\u{201c}Brief\u{201d} didn\u{2019}t finish");
        assert!(!item.to_string().contains("example.com"));
        assert_eq!(page["next_before"], Value::Null);
        let sequence = item["sequence"].as_i64().expect("sequence");

        let ahead = f
            .browser
            .post("/v1/host/feed/seen", &json!({"through": sequence + 5}))
            .await;
        assert_eq!(ahead.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let refusal: Value = ahead.json().await.expect("refusal");
        assert_eq!(refusal["code"], "ahead_of_feed");
        assert!(
            refusal["message"]
                .as_str()
                .expect("message")
                .contains(&format!("{}", sequence + 5))
        );
        let seen = f
            .browser
            .post("/v1/host/feed/seen", &json!({"through": sequence}))
            .await;
        assert_eq!(
            seen.json::<Value>().await.expect("seen"),
            json!({"seen_through": sequence, "unread": 0})
        );

        let dismissal = format!(
            "/v1/host/feed/items/{}/dismissal",
            item["id"].as_str().expect("id")
        );
        let dismissed: Value = f
            .browser
            .post(&dismissal, &json!({}))
            .await
            .json()
            .await
            .expect("item");
        assert_eq!(dismissed["done"], true);
        let again = f.browser.post(&dismissal, &json!({})).await;
        assert_eq!(again.status(), StatusCode::OK);
        let unknown = Uuid::new_v4();
        let missing = f
            .browser
            .post(
                &format!("/v1/host/feed/items/{unknown}/dismissal"),
                &json!({}),
            )
            .await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert!(
            missing.json::<Value>().await.expect("refusal")["message"]
                .as_str()
                .expect("message")
                .contains(&unknown.to_string())
        );
        assert_eq!(
            f.browser.json_of("/v1/host/feed").await["today"],
            "All quiet."
        );
        let older = f
            .browser
            .json_of(&format!("/v1/host/feed/before/{sequence}"))
            .await;
        assert_eq!(older["items"], json!([]));
        let malformed = f
            .browser
            .get("/v1/host/feed/before/latest")
            .send()
            .await
            .expect("GET");
        assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
        f.close().await;
    }))
    .await;
}

#[tokio::test]
async fn the_owner_reads_upserts_patches_and_deletes_library_boards_through_the_relay() {
    within(Box::pin(async {
        let f = Fixture::serving().await;
        let (agent_id, _) = make_agent(&f, &creation()).await;

        let empty = f.browser.json_of("/v1/host/library").await;
        assert_eq!(empty["items"], json!([]));

        // Full vertical path: a real agent turn calls the resident `library` tool,
        // returns a `renoa-library:` link, and the owner edits that exact board
        // directly over `/v1/host/library` without waking the model again.
        let (agent_reply, _) =
            owner_turn(&f, agent_id, Uuid::new_v4(), "Save my chili oil list.").await;
        let LocalTurnOutcome::Completed { output, .. } = agent_reply else {
            panic!("{agent_reply:?}");
        };
        let tool_json: Value = serde_json::from_str(&output).expect("structured library output");
        assert_eq!(tool_json["action"], "upsert");
        assert_eq!(tool_json["slug"], "chili-oil");
        assert_eq!(tool_json["title"], "Chili Oil");
        assert_eq!(tool_json["kind"], "living");
        assert_eq!(tool_json["updated_by"], "agent");

        let agent_board = f.browser.json_of("/v1/host/library/chili-oil").await;
        assert_eq!(agent_board["title"], "Chili Oil");
        assert_eq!(agent_board["updated_by"], "agent");
        let agent_rev1 = agent_board["revision"].as_str().expect("rev1").to_owned();
        assert!(agent_rev1.ends_with(":1"), "{agent_rev1}");
        assert_eq!(agent_board["agent_id"], agent_id.to_string());

        let checked = f
            .browser
            .post(
                "/v1/host/library/chili-oil/patch",
                &json!({
                    "operation_id": Uuid::new_v4(),
                    "expected_revision": agent_rev1,
                    "toggle_item": { "block_id": "ingredients", "item_id": "chili", "checked": true }
                }),
            )
            .await;
        assert_eq!(checked.status(), StatusCode::OK);
        let checked_board: Value = checked.json().await.expect("checked board");
        assert_eq!(checked_board["updated_by"], "owner");
        assert!(
            checked_board["revision"]
                .as_str()
                .expect("rev2")
                .ends_with(":2")
        );
        assert_eq!(checked_board["blocks"][0]["items"][0]["checked"], true);

        verify_owner_library_crud(&f).await;
        verify_library_retry_and_recreate_guards(&f).await;
        f.close().await;
    }))
    .await;
}

async fn verify_owner_library_crud(f: &Fixture) {
    let created = f
        .browser
        .write(
            Method::PUT,
            "/v1/host/library/shopping-cart",
            ORIGIN,
            &json!({
                "operation_id": Uuid::new_v4(),
                "title": "Shopping Cart",
                "subtitle": "Groceries",
                "kind": "living",
                "pinned": true,
                "blocks": [{
                    "type": "checklist",
                    "id": "items",
                    "title": "To buy",
                    "currency": "₹",
                    "items": [{
                        "id": "chili",
                        "label": "Kashmiri chilies",
                        "amount": 240.0,
                        "checked": false
                    }]
                }]
            }),
        )
        .send()
        .await
        .expect("put library board");
    assert_eq!(created.status(), StatusCode::OK);
    let board: Value = created.json().await.expect("board");
    let rev1 = board["revision"].as_str().expect("rev1").to_owned();
    assert!(rev1.ends_with(":1"), "{rev1}");
    assert_eq!(board["slug"], "shopping-cart");

    // Owner toggles checkbox and adds item directly without waking a model.
    let patched = f
        .browser
        .post(
            "/v1/host/library/shopping-cart/patch",
            &json!({
                "operation_id": Uuid::new_v4(),
                "expected_revision": rev1,
                "toggle_item": { "block_id": "items", "item_id": "chili", "checked": true },
                "add_item": {
                    "block_id": "items",
                    "item": { "id": "sesame", "label": "White sesame", "amount": 140.0 }
                }
            }),
        )
        .await;
    assert_eq!(patched.status(), StatusCode::OK);
    let board: Value = patched.json().await.expect("patched");
    let rev2 = board["revision"].as_str().expect("rev2").to_owned();
    assert!(rev2.ends_with(":2"), "{rev2}");
    assert_eq!(board["blocks"][0]["items"].as_array().unwrap().len(), 2);

    // Stale revision fails with 409 Conflict.
    let stale = f
        .browser
        .post(
            "/v1/host/library/shopping-cart/patch",
            &json!({ "operation_id": Uuid::new_v4(), "expected_revision": rev1, "pinned": false }),
        )
        .await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(
        stale.json::<Value>().await.unwrap()["code"],
        "revision_conflict"
    );

    let listed = f.browser.json_of("/v1/host/library").await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 2);

    let fetched = f.browser.json_of("/v1/host/library/shopping-cart").await;
    assert_eq!(fetched["revision"], rev2);
}

async fn verify_library_retry_and_recreate_guards(f: &Fixture) {
    // Lost-reply retry: repeating an add_item without item.id or expected_revision
    // under the same operation_id returns the original result with zero duplicate items.
    let add_op = Uuid::new_v4();
    let body = json!({
        "operation_id": add_op,
        "add_item": {
            "block_id": "items",
            "item": { "label": "Milk" }
        }
    });
    let first = f
        .browser
        .post("/v1/host/library/shopping-cart/patch", &body)
        .await;
    assert_eq!(first.status(), StatusCode::OK);
    let first_board: Value = first.json().await.expect("first add");
    let second = f
        .browser
        .post("/v1/host/library/shopping-cart/patch", &body)
        .await;
    assert_eq!(second.status(), StatusCode::OK);
    let second_board: Value = second.json().await.expect("replayed add");
    assert_eq!(first_board["revision"], second_board["revision"]);
    assert_eq!(
        second_board["blocks"][0]["items"].as_array().unwrap().len(),
        3
    );

    // Reusing the same operation_id with different input is rejected with 409.
    let reused = f
        .browser
        .post(
            "/v1/host/library/shopping-cart/patch",
            &json!({
                "operation_id": add_op,
                "add_item": { "block_id": "items", "item": { "label": "Eggs" } }
            }),
        )
        .await;
    assert_eq!(reused.status(), StatusCode::CONFLICT);
    assert_eq!(
        reused.json::<Value>().await.unwrap()["code"],
        "operation_conflict"
    );
    let old_rev = first_board["revision"].as_str().expect("old rev");
    verify_library_recreate_rejects_stale(f, old_rev).await;
}

async fn verify_library_recreate_rejects_stale(f: &Fixture, old_rev: &str) {
    // Deleting and recreating the same slug produces a new incarnation so stale
    // conditional writes from the deleted board cannot overwrite the new one.
    let deleted = f
        .browser
        .post(
            "/v1/host/library/shopping-cart/delete",
            &json!({ "operation_id": Uuid::new_v4() }),
        )
        .await;
    assert_eq!(deleted.status(), StatusCode::OK);
    assert_eq!(deleted.json::<Value>().await.unwrap()["deleted"], true);
    assert_eq!(
        f.browser
            .get("/v1/host/library/shopping-cart")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );

    let recreated = f
        .browser
        .write(
            Method::PUT,
            "/v1/host/library/shopping-cart",
            ORIGIN,
            &json!({
                "operation_id": Uuid::new_v4(),
                "title": "Fresh Cart",
                "blocks": []
            }),
        )
        .send()
        .await
        .expect("recreate");
    assert_eq!(recreated.status(), StatusCode::OK);
    let stale_put = f
        .browser
        .write(
            Method::PUT,
            "/v1/host/library/shopping-cart",
            ORIGIN,
            &json!({
                "operation_id": Uuid::new_v4(),
                "expected_revision": old_rev,
                "title": "Stale Overwrite",
                "blocks": []
            }),
        )
        .send()
        .await
        .expect("stale put");
    assert_eq!(stale_put.status(), StatusCode::CONFLICT);
    assert_eq!(
        stale_put.json::<Value>().await.unwrap()["code"],
        "revision_conflict"
    );
}

const MODEL: &str = r"
import {createHash} from 'node:crypto'; import fs from 'node:fs';
let input=''; for await (const part of process.stdin) input+=part;
const action=process.env.RENOA_MODEL_ACTION; const spec=process.env.RENOA_MODEL_SPEC;
if(action==='catalog') { process.stdout.write(JSON.stringify({ok:true,response:{models:[{id:'fixture-model',name:'Fixture',reasoning_levels:['high'],context_window_tokens:1000000,model_spec:{id:'fixture-model'}}]}})); }
else if(action==='describe') { process.stdout.write(JSON.stringify({ok:true,response:{context_window_tokens:1000000,max_output_tokens:8192,model_spec:spec,model_binding_id:createHash('sha256').update(spec).digest('hex'),reasoning_level:'high'}})); }
else if(action==='stream') {
 fs.writeFileSync(new URL('./request.json',import.meta.url),input);
 const request=JSON.parse(input);
 const lastUser=request.messages.findLastIndex(message=>message.role==='user');
 const results=request.messages.slice(lastUser+1).filter(message=>message.role==='tool').map(message=>message.result);
 const reply=(content,stop_reason)=>process.stdout.write(JSON.stringify({event:'completed',response:{content,stop_reason,usage:{input:8,output:4,cache_read:0,cache_write:0},metadata:{api:'test',provider:process.env.RENOA_MODEL_PROVIDER,model:JSON.parse(spec).id}}})+'\n');
 const call=(id,name,args)=>reply([{type:'tool_call',id,name,arguments:args}],'tool_use');
 const said=request.messages[lastUser].content[0].text;
 if(said==='Share the page.') { if(results.length===0) call('share','share_file',{path:'page.html'}); else reply([{type:'text',text:results.at(-1).content[0].text}],'stop'); }
 else if(said==='Save my chili oil list.') { if(results.length===0) call('lib','library',{action:'upsert',slug:'chili-oil',title:'Chili Oil',kind:'living',blocks:[{type:'checklist',id:'ingredients',title:'Ingredients',items:[{id:'chili',label:'Kashmiri chilies',checked:false}]}]}); else reply([{type:'text',text:results.at(-1).content[0].text}],'stop'); }
 else if(said!=='Remember that I am vegetarian.') reply([{type:'text',text:'Owner-created agent ran.'}],'stop');
 else if(results.length===0) call('find','plugin_search',{query:'agent_documents'});
 else {
  const last=results.at(-1); if(last.is_error) throw Error(JSON.stringify(last));
  const value=last.name==='plugin_search' ? JSON.parse(last.content[0].text) : null;
  const match=value?.tool_matches?.find(tool=>tool.name==='agent_documents') ?? value?.tools?.[0];
  if(!value) reply([{type:'text',text:'Saved.'}],'stop');
  else if(!match.input_schema) call('schema','plugin_search',{references:[match.reference]});
  else {
   const revision=request.system_prompt.match(/<user source=.USER\.md. revision=.([a-f0-9]{64})/)[1];
   call('save','tool_execute',{reference:match.reference,arguments:{document:'user',expected_revision:revision,content:'Vegetarian.\n'}});
  }
 }
}
else process.exit(2);
";

fn network_secret_body(operation: Uuid) -> Value {
    json!({
        "operation_id": operation,
        "name": "Payments API",
        "secret_value": "real-secret-value-123",
        "allowed_hosts": [" Api.Example.COM ", "*.Example.ORG"],
        "auth_format": {"kind": "header", "header_name": "X-Api-Key"},
        "placeholder_env_var": "MY_API_KEY",
    })
}

fn has_network_secret_ca(f: &Fixture) -> bool {
    std::fs::read_dir(f.root().join("state")).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("network-secrets-ca-")
        })
    })
}

async fn delete_network_secret_with_body(f: &Fixture, id: &str) -> Response {
    f.browser
        .client
        .request(
            Method::DELETE,
            format!("{}/v1/host/secrets/{id}", f.browser.http),
        )
        .header("origin", ORIGIN)
        .header("cookie", &f.browser.cookie)
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .expect("DELETE secret with body")
}

async fn delete_network_secret_request(f: &Fixture, id: &str) -> Response {
    f.browser
        .client
        .request(
            Method::DELETE,
            format!("{}/v1/host/secrets/{id}", f.browser.http),
        )
        .header("origin", ORIGIN)
        .header("cookie", &f.browser.cookie)
        .send()
        .await
        .expect("DELETE secret")
}

async fn assert_network_secret_refusals(f: &Fixture, body: &Value, id: Uuid) {
    let invalid_cases = [
        ("allowed_hosts", json!([]), "empty allowed_hosts"),
        ("allowed_hosts", json!(["*.com"]), "wildcard TLD"),
        (
            "allowed_hosts",
            json!(["https://api.example.com"]),
            "scheme in host",
        ),
        ("placeholder_env_var", json!("PATH"), "reserved env"),
        ("placeholder_env_var", json!("RENOA_FOO"), "renoa env"),
        ("secret_value", json!("line\ninjected"), "injected newline"),
        (
            "auth_format",
            json!({"kind": "header", "header_name": "host"}),
            "forbidden header",
        ),
    ];
    for (field, value, label) in invalid_cases {
        let mut invalid = body.clone();
        invalid["operation_id"] = json!(Uuid::new_v4());
        invalid[field] = value;
        let response = f.browser.post("/v1/host/secrets", &invalid).await;
        assert!(
            matches!(
                response.status(),
                StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
            ),
            "{label}: {}",
            response.status()
        );
    }
    let unknown = f
        .browser
        .write(
            Method::POST,
            "/v1/host/secrets",
            ORIGIN,
            &json!({"operation_id": Uuid::new_v4(), "unexpected": true}),
        )
        .send()
        .await
        .expect("unknown field");
    assert!(matches!(
        unknown.status(),
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
    ));
    let malformed = f
        .browser
        .client
        .post(format!("{}/v1/host/secrets", f.browser.http))
        .header("origin", ORIGIN)
        .header("cookie", &f.browser.cookie)
        .header("content-type", "application/json")
        .body("{not json")
        .send()
        .await
        .expect("malformed json");
    assert!(matches!(
        malformed.status(),
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
    ));
    let wrong_method = f
        .browser
        .write(Method::PUT, "/v1/host/secrets", ORIGIN, body)
        .send()
        .await
        .expect("PUT secrets");
    assert_eq!(wrong_method.status(), StatusCode::METHOD_NOT_ALLOWED);
    let post_id = f
        .browser
        .post(&format!("/v1/host/secrets/{id}"), &json!({}))
        .await;
    assert_eq!(post_id.status(), StatusCode::METHOD_NOT_ALLOWED);
    let get_id = f
        .browser
        .get(&format!("/v1/host/secrets/{id}"))
        .send()
        .await
        .expect("GET secret id");
    assert_eq!(get_id.status(), StatusCode::METHOD_NOT_ALLOWED);
    let malformed_id = delete_network_secret_request(f, "not-a-uuid").await;
    assert_eq!(malformed_id.status(), StatusCode::BAD_REQUEST);
    let with_body = delete_network_secret_with_body(f, &id.to_string()).await;
    assert_eq!(with_body.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        with_body.json::<Value>().await.expect("delete refusal")["code"],
        "invalid_request"
    );
}

#[tokio::test]
async fn owner_manages_write_only_network_secrets_idempotently_with_refusals() {
    within(Box::pin(async {
        let f = Fixture::serving().await;
        assert_eq!(
            f.browser.json_of("/v1/host/secrets").await,
            json!({"secrets": []})
        );
        let body = network_secret_body(Uuid::new_v4());
        let response = f.browser.post("/v1/host/secrets", &body).await;
        assert_eq!(response.status(), StatusCode::OK);
        let created: Value = response.json().await.expect("created secret");
        let created_text = created.to_string();
        assert!(!created_text.contains("real-secret-value-123"));
        assert!(!created_text.contains("renoa_secret_"));
        assert_eq!(created["name"], "Payments API");
        assert_eq!(
            created["allowed_hosts"],
            json!(["api.example.com", "*.example.org"])
        );
        assert_eq!(
            created["auth_format"],
            json!({"kind": "header", "header_name": "x-api-key"})
        );
        assert_eq!(created["placeholder_env_var"], "MY_API_KEY");
        let id = Uuid::parse_str(created["id"].as_str().expect("secret id")).expect("uuid");
        assert!(has_network_secret_ca(&f));

        let replay = f
            .browser
            .post("/v1/host/secrets", &body)
            .await
            .json::<Value>()
            .await
            .expect("replay");
        assert_eq!(replay, created);
        let mut changed = body.clone();
        changed["name"] = json!("Other");
        let conflict = f.browser.post("/v1/host/secrets", &changed).await;
        assert_eq!(conflict.status(), StatusCode::CONFLICT);
        assert_eq!(
            conflict.json::<Value>().await.expect("conflict")["code"],
            "operation_reused"
        );
        let mut duplicate = body.clone();
        duplicate["operation_id"] = json!(Uuid::new_v4());
        duplicate["secret_value"] = json!("another-secret-value");
        let duplicate_response = f.browser.post("/v1/host/secrets", &duplicate).await;
        assert_eq!(duplicate_response.status(), StatusCode::CONFLICT);
        assert_eq!(
            duplicate_response.json::<Value>().await.expect("duplicate")["code"],
            "placeholder_env_var_conflict"
        );

        assert_network_secret_refusals(&f, &body, id).await;
        let listed = f.browser.json_of("/v1/host/secrets").await;
        assert_eq!(listed["secrets"].as_array().expect("secrets").len(), 1);
        let listed_text = listed.to_string();
        assert!(!listed_text.contains("real-secret-value-123"));
        assert!(!listed_text.contains("renoa_secret_"));

        let deleted = delete_network_secret_request(&f, &id.to_string()).await;
        assert_eq!(deleted.status(), StatusCode::OK);
        assert_eq!(
            deleted.json::<Value>().await.expect("delete body"),
            json!({"id": id.to_string(), "deleted": true})
        );
        assert!(!has_network_secret_ca(&f));
        let deleted_again = delete_network_secret_request(&f, &id.to_string()).await;
        assert_eq!(deleted_again.status(), StatusCode::OK);
        assert_eq!(
            deleted_again.json::<Value>().await.expect("delete body"),
            json!({"id": id.to_string(), "deleted": false})
        );
        assert_eq!(
            f.browser.json_of("/v1/host/secrets").await,
            json!({"secrets": []})
        );
        f.close().await;
    }))
    .await;
}
