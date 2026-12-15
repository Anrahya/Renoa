use std::{
    fmt::Write as _,
    io::Write as _,
    sync::{Arc, Mutex},
};

use flate2::{Compression, write::GzEncoder};
use renoa_agent::{ContentBlock, ToolCall, ToolResult, invoke_tool};
use renoa_kernel::{AgentId, CommandId, SessionId};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
};
use tokio_util::sync::CancellationToken;

use super::{
    CANDLES, IPOS, MARKET_STATUS, NEWS, OPTION_CHAIN, PLUGIN_ID, QUOTES, SEARCH_INSTRUMENTS,
    UpstoxSettings, UpstoxTurn, bindings,
};
use crate::{
    host::catalog,
    mcp::{McpAuthorizationResolver, McpCatalogStore, McpCredentialResolver},
    plugins::host::HostPluginId,
};

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    target: String,
    authorization: Option<String>,
}

struct MockReply {
    status: u16,
    content_type: &'static str,
    location: Option<&'static str>,
    body: Vec<u8>,
}

async fn start_mock_server<F>(handler: F) -> (String, Arc<Mutex<Vec<RecordedRequest>>>)
where
    F: Fn(&RecordedRequest) -> MockReply + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("local addr");
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_bg = Arc::clone(&recorded);
    let handler = Arc::new(handler);

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let recorded_bg = Arc::clone(&recorded_bg);
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 16 * 1024];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                let mut lines = text.lines();
                let first = lines.next().unwrap_or("");
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("").to_owned();
                let target = parts.next().unwrap_or("").to_owned();
                let mut authorization = None;
                for line in lines {
                    if line.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':')
                        && k.eq_ignore_ascii_case("authorization")
                    {
                        authorization = Some(v.trim().to_owned());
                    }
                }
                let req = RecordedRequest {
                    method,
                    target,
                    authorization,
                };
                let reply = handler(&req);
                recorded_bg.lock().expect("lock").push(req);

                let mut head = format!(
                    "HTTP/1.1 {} OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    reply.status,
                    reply.content_type,
                    reply.body.len()
                );
                if let Some(loc) = reply.location {
                    let _ = write!(head, "Location: {loc}\r\n");
                }
                head.push_str("\r\n");
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&reply.body).await;
                let _ = socket.shutdown().await;
            });
        }
    });

    (format!("http://{addr}"), recorded)
}

fn gzip_json(value: &Value) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&serde_json::to_vec(value).expect("serialize"))
        .expect("write");
    enc.finish().expect("finish gzip")
}

fn fake_secret_tool(dir: &std::path::Path, token: &str) -> std::path::PathBuf {
    let script = dir.join("fake-secret-tool.sh");
    std::fs::write(&script, format!("#!/bin/sh\nprintf '%s' '{token}'\n"))
        .expect("write fake secret-tool");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&script).expect("meta").permissions();
        perms.set_mode(0o700);
        std::fs::set_permissions(&script, perms).expect("chmod");
    }
    script
}

fn make_turn(
    dir: &std::path::Path,
    api_origin: String,
    assets_origin: String,
    token: &str,
) -> UpstoxTurn {
    let db = dir.join("host.sqlite3");
    catalog::initialize(&db).expect("init catalog");
    let agent = AgentId::new();
    crate::test_agents::insert_agent(&db, &agent.to_string());
    let mcp_catalog = McpCatalogStore::open(db.clone()).expect("open mcp catalog");
    let secret_tool = fake_secret_tool(dir, token);
    let credentials = McpCredentialResolver::with_executables(dir.join("no-gh"), secret_tool);
    let authorizations = McpAuthorizationResolver::new(&mcp_catalog, None, credentials);
    UpstoxTurn {
        database: db,
        cache_directory: dir.join("upstox-cache"),
        agent,
        session: SessionId::new(),
        command: Some(CommandId::new()),
        authorizations,
        api_origin,
        assets_origin,
    }
}

async fn run_tool(
    tools: &[renoa_agent_loop::AgentToolBinding],
    name: &str,
    id: &str,
    arguments: Value,
) -> ToolResult {
    let tool = tools
        .iter()
        .find(|b| b.tool_name() == name)
        .unwrap_or_else(|| panic!("missing tool {name}"))
        .tool();
    let call = ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments,
        namespace: None,
        thought_signature: None,
    };
    invoke_tool(Some(tool.as_ref()), call, CancellationToken::new(), None)
        .await
        .expect("definite result")
}

fn result_text(res: &ToolResult) -> &str {
    match res.content.first() {
        Some(ContentBlock::Text { text }) => text.as_str(),
        other => panic!("expected text content, got {other:?}"),
    }
}

fn result_json(res: &ToolResult) -> Value {
    assert!(
        !res.is_error,
        "expected success, got error: {}",
        result_text(res)
    );
    serde_json::from_str(result_text(res)).expect("json text")
}

#[test]
fn plugin_registration_and_settings_validation() {
    assert_eq!(HostPluginId::parse(PLUGIN_ID), Some(HostPluginId::Upstox));
    assert_eq!(
        HostPluginId::owner(SEARCH_INSTRUMENTS),
        Some(HostPluginId::Upstox)
    );
    assert_eq!(HostPluginId::owner(QUOTES), Some(HostPluginId::Upstox));
    assert_eq!(HostPluginId::owner(CANDLES), Some(HostPluginId::Upstox));
    assert_eq!(HostPluginId::owner(IPOS), Some(HostPluginId::Upstox));
    assert_eq!(HostPluginId::owner(NEWS), Some(HostPluginId::Upstox));
    assert_eq!(
        HostPluginId::owner(OPTION_CHAIN),
        Some(HostPluginId::Upstox)
    );
    assert_eq!(
        HostPluginId::owner(MARKET_STATUS),
        Some(HostPluginId::Upstox)
    );

    let default = UpstoxSettings::validate(json!({})).expect("empty settings valid");
    assert_eq!(default.effective_credential_id(), "upstox.analytics");
    let custom =
        UpstoxSettings::validate(json!({"credential_id": "upstox.alt"})).expect("custom valid");
    assert_eq!(custom.effective_credential_id(), "upstox.alt");
    assert!(UpstoxSettings::validate(json!({"unknown": 1})).is_err());
    assert!(UpstoxSettings::validate(json!({"credential_id": "../bad"})).is_err());
    assert!(UpstoxSettings::validate(json!("not-object")).is_err());
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn all_seven_tools_execute_strictly_get_with_auth_and_cache() {
    let secret = "upstox-test-analytics-secret-999";
    let bod_nse = gzip_json(&json!([
        {
            "instrument_key": "NSE_EQ|INE002A01018",
            "trading_symbol": "RELIANCE",
            "name": "RELIANCE INDUSTRIES LTD",
            "exchange": "NSE",
            "segment": "NSE_EQ",
            "instrument_type": "EQ",
            "isin": "INE002A01018",
            "lot_size": 1
        },
        {
            "instrument_key": "NSE_EQ|INF204K014N5",
            "trading_symbol": "NIFTYBEES",
            "name": "NIPPON INDIA ETF NIFTY 50 BEES",
            "exchange": "NSE",
            "segment": "NSE_EQ",
            "instrument_type": "EQ",
            "isin": "INF204K014N5",
            "lot_size": 1
        },
        {
            "instrument_key": "NSE_INDEX|Nifty 50",
            "trading_symbol": "Nifty 50",
            "name": "Nifty 50",
            "exchange": "NSE",
            "segment": "NSE_INDEX",
            "instrument_type": "INDEX"
        }
    ]));

    let bod_for_server = bod_nse.clone();
    let (origin, recorded) = start_mock_server(move |req| {
        if req.target == "/market-quote/instruments/exchange/NSE.json.gz" {
            return MockReply {
                status: 200,
                content_type: "application/gzip",
                location: None,
                body: bod_for_server.clone(),
            };
        }
        MockReply {
            status: 200,
            content_type: "application/json",
            location: None,
            body: serde_json::to_vec(&json!({
                "status": "success",
                "echo_target": req.target,
                "echo_method": req.method,
            }))
            .expect("json"),
        }
    })
    .await;

    let dir = tempfile::tempdir().expect("tempdir");
    let tools = bindings(make_turn(dir.path(), origin.clone(), origin, secret));

    // 1. Instrument search (public, ETF filter + disk/memory cache)
    let res = run_tool(
        &tools,
        SEARCH_INSTRUMENTS,
        "c1",
        json!({"query": "nifty", "instrument_type": "ETF"}),
    )
    .await;
    let v = result_json(&res);
    assert_eq!(v["count"], 1);
    assert_eq!(v["instruments"][0]["trading_symbol"], "NIFTYBEES");

    // Second search hits cache — no second download of NSE.json.gz.
    let res = run_tool(
        &tools,
        SEARCH_INSTRUMENTS,
        "c1b",
        json!({"query": "RELIANCE"}),
    )
    .await;
    assert_eq!(
        result_json(&res)["instruments"][0]["trading_symbol"],
        "RELIANCE"
    );

    // 2. Quotes (OHLC v3)
    let res = run_tool(
        &tools,
        QUOTES,
        "c2",
        json!({
            "instrument_keys": ["NSE_EQ|INE002A01018", "NSE_EQ|INF204K014N5"],
            "mode": "ohlc",
            "interval": "1d"
        }),
    )
    .await;
    let v = result_json(&res);
    assert_eq!(v["echo_method"], "GET");
    assert!(
        v["echo_target"]
            .as_str()
            .unwrap()
            .starts_with("/v3/market-quote/ohlc?instrument_key=")
    );

    // 3. Candles (historical)
    let res = run_tool(
        &tools,
        CANDLES,
        "c3",
        json!({
            "instrument_key": "NSE_EQ|INE002A01018",
            "unit": "days",
            "interval": 1,
            "to_date": "2026-12-15",
            "from_date": "2026-12-01"
        }),
    )
    .await;
    assert_eq!(
        result_json(&res)["echo_target"],
        "/v3/historical-candle/NSE_EQ%7CINE002A01018/days/1/2026-12-15/2026-12-01"
    );

    // 4. IPOs
    let res = run_tool(
        &tools,
        IPOS,
        "c4",
        json!({"status": "upcoming", "issue_type": "regular", "records": 10}),
    )
    .await;
    assert_eq!(
        result_json(&res)["echo_target"],
        "/v2/ipos?status=upcoming&issue_type=regular&records=10"
    );

    // 5. News
    let res = run_tool(
        &tools,
        NEWS,
        "c5",
        json!({"instrument_keys": ["NSE_EQ|INE002A01018"], "page_size": 5}),
    )
    .await;
    assert!(
        result_json(&res)["echo_target"]
            .as_str()
            .unwrap()
            .contains("category=instrument_keys")
    );

    // 6. Option chain
    let res = run_tool(
        &tools,
        OPTION_CHAIN,
        "c6",
        json!({"instrument_key": "NSE_INDEX|Nifty 50", "expiry_date": "current_week"}),
    )
    .await;
    assert!(
        result_json(&res)["echo_target"]
            .as_str()
            .unwrap()
            .starts_with("/v2/option/chain?")
    );

    // 7. Market status (holidays public — no Bearer header sent!)
    let res = run_tool(&tools, MARKET_STATUS, "c7", json!({"kind": "holidays"})).await;
    let _ = result_json(&res);

    let captured = recorded.lock().expect("lock");
    assert!(captured.iter().all(|r| r.method == "GET"));
    assert_eq!(
        captured
            .iter()
            .filter(|r| r.target == "/market-quote/instruments/exchange/NSE.json.gz")
            .count(),
        1,
        "BOD file should be downloaded once and served from cache on subsequent search"
    );
    let holidays_req = captured
        .iter()
        .find(|r| r.target == "/v2/market/holidays")
        .expect("holidays req");
    assert_eq!(holidays_req.authorization, None);
    let quotes_req = captured
        .iter()
        .find(|r| r.target.starts_with("/v3/market-quote/ohlc"))
        .expect("quotes req");
    assert_eq!(
        quotes_req.authorization.as_deref(),
        Some("Bearer upstox-test-analytics-secret-999")
    );
}

#[tokio::test]
async fn token_is_redacted_and_redirects_and_bad_inputs_are_refused() {
    let secret = "super-secret-upstox-token-xyz";
    let (origin, recorded) = start_mock_server(move |req| {
        if req.target.starts_with("/v3/market-quote/ltp") {
            return MockReply {
                status: 302,
                content_type: "text/plain",
                location: Some("http://127.0.0.1:1/steal"),
                body: b"redirect".to_vec(),
            };
        }
        if req.target.starts_with("/v2/ipos/leak") {
            return MockReply {
                status: 401,
                content_type: "application/json",
                location: None,
                body: format!(
                    r#"{{"errors":[{{"errorCode":"UDAPI100050","message":"bad token {secret}"}}]}}"#
                )
                .into_bytes(),
            };
        }
        MockReply {
            status: 200,
            content_type: "application/json",
            location: None,
            body: format!(r#"{{"status":"success","leaked":"{secret}"}}"#).into_bytes(),
        }
    })
    .await;

    let dir = tempfile::tempdir().expect("tempdir");
    let tools = bindings(make_turn(dir.path(), origin.clone(), origin, secret));

    // Invalid inputs must fail BEFORE any HTTP call.
    let bad = run_tool(&tools, IPOS, "b1", json!({"ipo_id": "../secret"})).await;
    assert!(bad.is_error);
    assert!(recorded.lock().expect("lock").is_empty());

    // Redirect (302) must fail rather than following and leaking Bearer token.
    let redir = run_tool(
        &tools,
        QUOTES,
        "r1",
        json!({"instrument_keys": ["NSE_EQ|INE002A01018"], "mode": "ltp"}),
    )
    .await;
    assert!(redir.is_error);

    // Error body containing token must have it redacted.
    let err = run_tool(&tools, IPOS, "e1", json!({"ipo_id": "leak"})).await;
    assert!(err.is_error);
    let err_msg = result_text(&err);
    assert!(
        !err_msg.contains(secret),
        "token leaked in error: {err_msg}"
    );
    assert!(err_msg.contains("[REDACTED]"));

    // 200 JSON containing token must also have it redacted.
    let ok = run_tool(&tools, IPOS, "e2", json!({"ipo_id": "clean"})).await;
    let body = serde_json::to_string(&result_json(&ok)).expect("str");
    assert!(!body.contains(secret), "token leaked in JSON: {body}");
    assert!(body.contains("[REDACTED]"));
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn long_jwt_token_is_redacted_before_truncation_and_in_json_keys() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Real Upstox Analytics Tokens are >400-char JWTs (exceeding 320-char error snippet limit).
    let long_jwt = format!(
        "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.{}.{}",
        "A".repeat(220),
        "B".repeat(220)
    );
    assert!(long_jwt.len() > 400);
    let jwt_for_srv = long_jwt.clone();
    let bod_attempts = Arc::new(AtomicUsize::new(0));
    let bod_attempts_srv = Arc::clone(&bod_attempts);
    let valid_bod = gzip_json(&json!([{
        "instrument_key": "NSE_EQ|INE002A01018",
        "trading_symbol": "RELIANCE",
        "name": "RELIANCE INDUSTRIES LTD",
        "exchange": "NSE",
        "segment": "NSE_EQ",
        "instrument_type": "EQ"
    }]));

    let (origin, _) = start_mock_server(move |req| {
        if req.target == "/market-quote/instruments/exchange/NSE.json.gz" {
            let n = bod_attempts_srv.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // First fetch returns corrupt 200 HTML error page — must NOT poison disk cache!
                return MockReply {
                    status: 200,
                    content_type: "text/html",
                    location: None,
                    body: b"<html>transient CDN error</html>".to_vec(),
                };
            }
            return MockReply {
                status: 200,
                content_type: "application/gzip",
                location: None,
                body: valid_bod.clone(),
            };
        }
        if req.target == "/v2/ipos/jwt-err" {
            return MockReply {
                status: 401,
                content_type: "application/json",
                location: None,
                body: format!(
                    r#"{{"errors":[{{"errorCode":"UDAPI100050","message":"rejected bearer {jwt_for_srv} tail"}}]}} "#
                )
                .into_bytes(),
            };
        }
        // Echo the JWT as a JSON object KEY as well as a value.
        MockReply {
            status: 200,
            content_type: "application/json",
            location: None,
            body: format!(r#"{{"{jwt_for_srv}":"echoed","val":"{jwt_for_srv}"}}"#).into_bytes(),
        }
    })
    .await;

    let dir = tempfile::tempdir().expect("tempdir");
    let turn = make_turn(dir.path(), origin.clone(), origin, &long_jwt);
    let db = turn.database.clone();
    let agent = turn.agent;
    let tools = bindings(turn);

    // 1. Long >400-char JWT in 401 error body must be fully redacted (not truncated raw!).
    let err = run_tool(&tools, IPOS, "jwt1", json!({"ipo_id": "jwt-err"})).await;
    assert!(err.is_error);
    let msg = result_text(&err);
    assert!(
        !msg.contains("eyJhbGciOiJIUzI1NiI"),
        "JWT prefix leaked: {msg}"
    );
    assert!(!msg.contains(&"A".repeat(40)), "JWT payload leaked: {msg}");
    assert!(msg.contains("[REDACTED]"));

    // 2. Long JWT in JSON object KEY must be redacted too.
    let ok = run_tool(&tools, IPOS, "jwt2", json!({"ipo_id": "jwt-key"})).await;
    let serialized = serde_json::to_string(&result_json(&ok)).expect("serialize");
    assert!(
        !serialized.contains("eyJhbGciOiJIUzI1NiI"),
        "JWT key leaked: {serialized}"
    );
    assert!(serialized.contains("[REDACTED]"));

    // 3. Corrupt BOD response fails cleanly without writing corrupt cache file; retry succeeds!
    let first = run_tool(
        &tools,
        SEARCH_INSTRUMENTS,
        "bod1",
        json!({"query": "RELIANCE"}),
    )
    .await;
    assert!(first.is_error, "corrupt BOD response must fail");
    assert!(
        !dir.path().join("upstox-cache/NSE.json.gz").exists(),
        "corrupt BOD must leave no cache file"
    );
    let second = run_tool(
        &tools,
        SEARCH_INSTRUMENTS,
        "bod2",
        json!({"query": "RELIANCE"}),
    )
    .await;
    assert_eq!(
        result_json(&second)["instruments"][0]["trading_symbol"],
        "RELIANCE"
    );
    assert_eq!(bod_attempts.load(Ordering::SeqCst), 2);

    // 4. Comma-smuggled key and `.` ipo_id rejected before HTTP.
    let comma = run_tool(
        &tools,
        QUOTES,
        "smug",
        json!({"instrument_keys": ["NSE_EQ|A,NSE_EQ|B"]}),
    )
    .await;
    assert!(comma.is_error);
    let dot = run_tool(&tools, IPOS, "dot", json!({"ipo_id": "."})).await;
    assert!(dot.is_error);

    // 5. preflight_configure enforces agent existence, exact replay, and conflict before side effects.
    let bogus_agent = AgentId::new();
    assert!(
        crate::plugins::host::settings::preflight_configure(
            &db,
            bogus_agent,
            HostPluginId::Upstox,
            json!({}),
            "op-1",
        )
        .is_err()
    );
    let stored = crate::plugins::host::settings::configure(
        &db,
        agent,
        HostPluginId::Upstox,
        json!({"credential_id": "upstox.analytics"}),
        "op-1",
    )
    .expect("configure");
    let replayed = crate::plugins::host::settings::preflight_configure(
        &db,
        agent,
        HostPluginId::Upstox,
        json!({"credential_id": "upstox.analytics"}),
        "op-1",
    )
    .expect("replay preflight");
    assert_eq!(replayed, Some(stored));
    assert!(
        crate::plugins::host::settings::preflight_configure(
            &db,
            agent,
            HostPluginId::Upstox,
            json!({"credential_id": "upstox.other"}),
            "op-1",
        )
        .is_err()
    );
}
