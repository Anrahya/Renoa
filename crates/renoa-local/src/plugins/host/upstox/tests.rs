use std::{
    fmt::Write as _,
    io::Write as _,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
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
    CANDLES, CREDENTIAL_ID, IPOS, MARKET_STATUS, NEWS, OPTION_CHAIN, PLUGIN_ID, QUOTES,
    SEARCH_INSTRUMENTS, UpstoxSettings, UpstoxTurn, bindings,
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
    // Only return the token when queried for the dedicated `renoa.upstox.analytics` slot.
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  *\"{CREDENTIAL_ID}\"*) printf '%s' '{token}' ;;\n  *) exit 1 ;;\nesac\n"
        ),
    )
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
) -> (UpstoxTurn, std::path::PathBuf, AgentId) {
    let db = dir.join("host.sqlite3");
    catalog::initialize(&db).expect("init catalog");
    let agent = AgentId::new();
    crate::test_agents::insert_agent(&db, &agent.to_string());
    let mcp_catalog = McpCatalogStore::open(db.clone()).expect("open mcp catalog");
    let secret_tool = fake_secret_tool(dir, token);
    let credentials = McpCredentialResolver::with_executables(dir.join("no-gh"), secret_tool);
    let authorizations = McpAuthorizationResolver::new(&mcp_catalog, None, credentials);
    let stream = std::sync::Arc::new(super::stream::UpstoxStreamHub::new(
        api_origin.clone(),
        assets_origin.clone(),
        super::stream::state::StreamTiming::default(),
    ));
    (
        UpstoxTurn {
            cache_directory: dir.join("upstox-cache"),
            session: SessionId::new(),
            command: Some(CommandId::new()),
            authorizations,
            stream,
            api_origin,
            assets_origin,
        },
        db,
        agent,
    )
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
    assert!(!default.replace_token);
    let rotate =
        UpstoxSettings::validate(json!({"replace_token": true})).expect("replace_token valid");
    assert!(rotate.replace_token);
    // Arbitrary credential_id must be rejected so unrelated Host secrets cannot be sent to Upstox.
    assert!(UpstoxSettings::validate(json!({"credential_id": "github.token"})).is_err());
    assert!(UpstoxSettings::validate(json!({"credential_id": "upstox.analytics"})).is_err());
    assert!(UpstoxSettings::validate(json!({"unknown": 1})).is_err());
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
    let (turn, _, _) = make_turn(dir.path(), origin.clone(), origin, secret);
    let tools = bindings(turn);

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

    // 2a. Quotes default mode ("full") MUST hit v2 (/v2/market-quote/quotes), not nonexistent v3.
    let res = run_tool(
        &tools,
        QUOTES,
        "c2a",
        json!({"instrument_keys": ["NSE_EQ|INE002A01018"]}),
    )
    .await;
    let v = result_json(&res);
    assert_eq!(v["echo_method"], "GET");
    assert!(
        v["echo_target"]
            .as_str()
            .expect("echo_target string")
            .starts_with("/v2/market-quote/quotes?instrument_key="),
        "default full quote must hit /v2/market-quote/quotes, got {:?}",
        v["echo_target"]
    );

    // 2b. Quotes (OHLC v3)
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
            .expect("echo_target string")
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
            .expect("news echo_target")
            .contains("category=instrument_keys")
    );

    // 6. Option chain (exact YYYY-MM-DD expiry)
    let res = run_tool(
        &tools,
        OPTION_CHAIN,
        "c6",
        json!({"instrument_key": "NSE_INDEX|Nifty 50", "expiry_date": "2026-06-25"}),
    )
    .await;
    assert!(
        result_json(&res)["echo_target"]
            .as_str()
            .expect("option chain echo_target")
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
    let (turn, _, _) = make_turn(dir.path(), origin.clone(), origin, secret);
    let tools = bindings(turn);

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
    let (turn, db, agent) = make_turn(dir.path(), origin.clone(), origin, &long_jwt);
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

    // 5. preflight_configure enforces agent existence, exact replay, and conflict before side effects,
    //    and keeps persistent settings empty `{}` after `replace_token: true`.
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
        json!({"replace_token": true}),
        "op-1",
    )
    .expect("configure");
    assert_eq!(stored.settings, json!({}));
    assert_eq!(
        crate::plugins::host::settings::read(&db, agent, HostPluginId::Upstox).expect("read"),
        json!({})
    );
    let replayed = crate::plugins::host::settings::preflight_configure(
        &db,
        agent,
        HostPluginId::Upstox,
        json!({"replace_token": true}),
        "op-1",
    )
    .expect("replay preflight");
    assert_eq!(replayed, Some(stored));
    assert!(
        crate::plugins::host::settings::preflight_configure(
            &db,
            agent,
            HostPluginId::Upstox,
            json!({}),
            "op-1",
        )
        .is_err()
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn bse_etf_search_includes_group_b_funds_and_excludes_non_etf_equities() {
    let bod_bse = gzip_json(&json!([
        {
            "instrument_key": "BSE_EQ|INF204KB14I2",
            "trading_symbol": "NIFTYBEES",
            "name": "NIPPON INDIA ETF NIFTY BEES",
            "exchange": "BSE",
            "segment": "BSE_EQ",
            "instrument_type": "B",
            "isin": "INF204KB14I2"
        },
        {
            "instrument_key": "BSE_EQ|INF204KB15I9",
            "trading_symbol": "BANKBEES",
            "name": "NIPPON INDIA ETF BANK BEES",
            "exchange": "BSE",
            "segment": "BSE_EQ",
            "instrument_type": "B",
            "isin": "INF204KB15I9"
        },
        {
            "instrument_key": "BSE_EQ|INF204KB17I5",
            "trading_symbol": "GOLDBEES",
            "name": "NIPPON INDIA ETF GOLD BEES",
            "exchange": "BSE",
            "segment": "BSE_EQ",
            "instrument_type": "E",
            "isin": "INF204KB17I5"
        },
        {
            "instrument_key": "BSE_EQ|INF740KA1EU7",
            "trading_symbol": "LIQUIDETF",
            "name": "DSP NIFTY 1D Rate Liquid ETF",
            "exchange": "BSE",
            "segment": "BSE_EQ",
            "instrument_type": "F",
            "isin": "INF740KA1EU7"
        },
        {
            "instrument_key": "BSE_EQ|INE999A01018",
            "trading_symbol": "BEESCORP",
            "name": "BEES CORPORATE SERVICES LTD",
            "exchange": "BSE",
            "segment": "BSE_EQ",
            "instrument_type": "B",
            "isin": "INE999A01018"
        },
        {
            "instrument_key": "BSE_EQ|INE888A01018",
            "trading_symbol": "NETFLIXIN",
            "name": "NETFLIX INDIA LTD",
            "exchange": "BSE",
            "segment": "BSE_EQ",
            "instrument_type": "B",
            "isin": "INE888A01018"
        }
    ]));

    let (origin, _) = start_mock_server(move |req| {
        assert_eq!(req.target, "/market-quote/instruments/exchange/BSE.json.gz");
        MockReply {
            status: 200,
            content_type: "application/gzip",
            location: None,
            body: bod_bse.clone(),
        }
    })
    .await;

    let dir = tempfile::tempdir().expect("tempdir");
    let (turn, _, _) = make_turn(dir.path(), origin.clone(), origin, "tok");
    let tools = bindings(turn);

    let bees = result_json(
        &run_tool(
            &tools,
            SEARCH_INSTRUMENTS,
            "bse1",
            json!({"query": "BEES", "exchange": "bse", "instrument_type": "ETF"}),
        )
        .await,
    );
    assert_eq!(bees["exchange"], "BSE");
    let syms: Vec<&str> = bees["instruments"]
        .as_array()
        .expect("instruments array")
        .iter()
        .map(|r| r["trading_symbol"].as_str().expect("trading_symbol string"))
        .collect();
    assert!(syms.contains(&"NIFTYBEES"), "got {syms:?}");
    assert!(syms.contains(&"BANKBEES"), "got {syms:?}");
    assert!(syms.contains(&"GOLDBEES"), "got {syms:?}");
    assert!(
        !syms.contains(&"BEESCORP"),
        "non-ETF group B leaked: {syms:?}"
    );

    let netflix = result_json(
        &run_tool(
            &tools,
            SEARCH_INSTRUMENTS,
            "bse2",
            json!({"query": "NETFLIX", "exchange": "BSE", "instrument_type": "ETF"}),
        )
        .await,
    );
    assert_eq!(netflix["count"], 0);

    let liquid = result_json(
        &run_tool(
            &tools,
            SEARCH_INSTRUMENTS,
            "bse3",
            json!({"query": "LIQUIDETF", "exchange": "BSE", "instrument_type": "ETF"}),
        )
        .await,
    );
    assert_eq!(liquid["count"], 1);
    assert_eq!(liquid["instruments"][0]["trading_symbol"], "LIQUIDETF");
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn option_chain_paginates_large_contracts_and_chains_and_rejects_relative_expiry() {
    // Realistic ~400-byte contracts (300 records ≈ 120 KiB > 50 KiB tool cap).
    let contracts: Vec<Value> = (0..300)
        .map(|i| {
            let strike = 20000.0 + f64::from(i) * 50.0;
            let expiry = if i % 2 == 0 {
                "2026-06-25"
            } else {
                "2026-07-02"
            };
            json!({
                "name": "NIFTY",
                "segment": "NSE_FO",
                "exchange": "NSE",
                "expiry": expiry,
                "weekly": true,
                "instrument_key": format!("NSE_FO|{i:06}"),
                "exchange_token": format!("{i:06}"),
                "trading_symbol": format!("NIFTY {strike:.0} CE {expiry}"),
                "tick_size": 5.0,
                "lot_size": 75,
                "instrument_type": "CE",
                "freeze_quantity": 1800.0,
                "underlying_key": "NSE_INDEX|Nifty 50",
                "underlying_type": "INDEX",
                "underlying_symbol": "NIFTY",
                "strike_price": strike,
                "minimum_lot": 75
            })
        })
        .collect();
    let contracts_body =
        serde_json::to_vec(&json!({"status": "success", "data": contracts})).expect("contracts");
    assert!(contracts_body.len() > crate::output::MAX_TOOL_OUTPUT_BYTES);

    // Realistic ~1.1 KiB option chain strikes (120 records ≈ 132 KiB > 50 KiB tool cap).
    let chain: Vec<Value> = (0..120)
        .map(|i| {
            let strike = 22000.0 + f64::from(i) * 50.0;
            json!({
                "expiry": "2026-06-25",
                "pcr": 1.12,
                "strike_price": strike,
                "underlying_key": "NSE_INDEX|Nifty 50",
                "underlying_spot_price": 24500.5,
                "call_options": {
                    "instrument_key": format!("NSE_FO|CE{i:05}"),
                    "market_data": {
                        "ltp": 120.5, "volume": 123_456, "oi": 543_210, "close_price": 118.0,
                        "bid_price": 120.0, "bid_qty": 750, "ask_price": 121.0, "ask_qty": 900,
                        "prev_oi": 500_000
                    },
                    "option_greeks": {"vega": 10.1, "theta": -8.2, "gamma": 0.001, "delta": 0.52, "iv": 13.4, "pop": 48.2}
                },
                "put_options": {
                    "instrument_key": format!("NSE_FO|PE{i:05}"),
                    "market_data": {
                        "ltp": 115.25, "volume": 223_456, "oi": 643_210, "close_price": 112.0,
                        "bid_price": 115.0, "bid_qty": 600, "ask_price": 115.5, "ask_qty": 825,
                        "prev_oi": 600_000
                    },
                    "option_greeks": {"vega": 10.2, "theta": -7.9, "gamma": 0.001, "delta": -0.48, "iv": 13.8, "pop": 51.8}
                }
            })
        })
        .collect();
    let chain_body =
        serde_json::to_vec(&json!({"status": "success", "data": chain})).expect("chain");
    assert!(chain_body.len() > crate::output::MAX_TOOL_OUTPUT_BYTES);

    let (origin, recorded) = start_mock_server(move |req| {
        if req.target.starts_with("/v2/option/contract") {
            return MockReply {
                status: 200,
                content_type: "application/json",
                location: None,
                body: contracts_body.clone(),
            };
        }
        MockReply {
            status: 200,
            content_type: "application/json",
            location: None,
            body: chain_body.clone(),
        }
    })
    .await;

    let dir = tempfile::tempdir().expect("tempdir");
    let (turn, _, _) = make_turn(dir.path(), origin.clone(), origin, "tok");
    let tools = bindings(turn);

    // 1. Relative expiry names must be rejected BEFORE any HTTP call.
    let bad = run_tool(
        &tools,
        OPTION_CHAIN,
        "rel",
        json!({"instrument_key": "NSE_INDEX|Nifty 50", "expiry_date": "current_week"}),
    )
    .await;
    assert!(bad.is_error);
    assert!(recorded.lock().expect("lock").is_empty());

    // 2. Explicit `view: "contracts"` WITH `expiry_date` must stay on /v2/option/contract.
    let filtered_contracts = result_json(
        &run_tool(
            &tools,
            OPTION_CHAIN,
            "vc1",
            json!({
                "instrument_key": "NSE_INDEX|Nifty 50",
                "view": "contracts",
                "expiry_date": "2026-06-25",
                "limit": 10
            }),
        )
        .await,
    );
    assert_eq!(filtered_contracts["view"], "contracts");
    assert_eq!(
        filtered_contracts["available_expiries"],
        json!(["2026-06-25", "2026-07-02"])
    );
    let contract_target = recorded
        .lock()
        .expect("lock")
        .last()
        .expect("recorded contract request")
        .target
        .clone();
    assert!(
        contract_target.starts_with("/v2/option/contract?")
            && contract_target.contains("expiry_date=2026-06-25"),
        "expected /v2/option/contract with expiry_date, got {contract_target}"
    );

    // 3. Walk ALL 300 contracts via `next_offset` with zero records lost and every page within cap.
    let mut collected_contracts = Vec::new();
    let mut offset = 0usize;
    let mut pages = 0usize;
    loop {
        let res = run_tool(
            &tools,
            OPTION_CHAIN,
            &format!("cp{pages}"),
            json!({
                "instrument_key": "NSE_INDEX|Nifty 50",
                "offset": offset,
                "limit": 200
            }),
        )
        .await;
        assert!(result_text(&res).len() <= crate::output::MAX_TOOL_OUTPUT_BYTES);
        let page = result_json(&res);
        assert!(
            page.get("truncated").is_none(),
            "must paginate, not truncate"
        );
        assert_eq!(page["total_records"], 300);
        for rec in page["data"].as_array().expect("contracts data array") {
            collected_contracts.push(
                rec["instrument_key"]
                    .as_str()
                    .expect("contract instrument_key")
                    .to_owned(),
            );
        }
        pages += 1;
        if page["has_more"] == json!(true) {
            offset = usize::try_from(page["next_offset"].as_u64().expect("next_offset u64"))
                .expect("next_offset fits usize");
        } else {
            break;
        }
    }
    assert!(
        pages >= 2,
        "large contracts response should span multiple pages"
    );
    assert_eq!(collected_contracts.len(), 300);
    assert_eq!(collected_contracts[0], "NSE_FO|000000");
    assert_eq!(collected_contracts[299], "NSE_FO|000299");

    // 4. Walk ALL 120 option-chain strikes via `next_offset`, plus test strike range filter.
    let mut collected_strikes = Vec::new();
    let mut offset = 0usize;
    let mut chain_pages = 0usize;
    loop {
        let res = run_tool(
            &tools,
            OPTION_CHAIN,
            &format!("oc{chain_pages}"),
            json!({
                "instrument_key": "NSE_INDEX|Nifty 50",
                "expiry_date": "2026-06-25",
                "offset": offset,
                "limit": 200
            }),
        )
        .await;
        assert!(result_text(&res).len() <= crate::output::MAX_TOOL_OUTPUT_BYTES);
        let page = result_json(&res);
        assert!(
            page.get("truncated").is_none(),
            "must paginate, not truncate"
        );
        assert_eq!(page["total_records"], 120);
        for rec in page["data"].as_array().expect("chain data array") {
            collected_strikes.push(rec["strike_price"].as_f64().expect("strike_price f64"));
        }
        chain_pages += 1;
        if page["has_more"] == json!(true) {
            offset = usize::try_from(page["next_offset"].as_u64().expect("next_offset u64"))
                .expect("next_offset fits usize");
        } else {
            break;
        }
    }
    assert!(
        chain_pages >= 2,
        "large chain response should span multiple pages"
    );
    assert_eq!(collected_strikes.len(), 120);

    let strike_window = result_json(
        &run_tool(
            &tools,
            OPTION_CHAIN,
            "band",
            json!({
                "instrument_key": "NSE_INDEX|Nifty 50",
                "expiry_date": "2026-06-25",
                "min_strike": 24400.0,
                "max_strike": 24600.0
            }),
        )
        .await,
    );
    assert_eq!(strike_window["total_records"], 5);
    assert_eq!(strike_window["has_more"], false);
}

#[tokio::test]
async fn intraday_candles_reject_weeks_and_months_while_historical_allows_them() {
    let (origin, recorded) = start_mock_server(|req| MockReply {
        status: 200,
        content_type: "application/json",
        location: None,
        body: serde_json::to_vec(&json!({"status": "success", "target": req.target}))
            .expect("serialize echo"),
    })
    .await;

    let dir = tempfile::tempdir().expect("tempdir");
    let (turn, _, _) = make_turn(dir.path(), origin.clone(), origin, "tok");
    let tools = bindings(turn);

    for bad_unit in ["weeks", "months"] {
        let res = run_tool(
            &tools,
            CANDLES,
            bad_unit,
            json!({
                "instrument_key": "NSE_EQ|INE002A01018",
                "unit": bad_unit,
                "interval": 1,
                "intraday": true
            }),
        )
        .await;
        assert!(res.is_error, "intraday {bad_unit} must fail");
    }
    for bad_date in ["2026-02-30", "2026-99-99", "2025-02-29"] {
        let res = run_tool(
            &tools,
            CANDLES,
            bad_date,
            json!({
                "instrument_key": "NSE_EQ|INE002A01018",
                "unit": "days",
                "interval": 1,
                "intraday": false,
                "to_date": bad_date
            }),
        )
        .await;
        assert!(res.is_error, "invalid calendar date {bad_date} must fail");
    }
    assert!(
        recorded.lock().expect("lock").is_empty(),
        "unsupported intraday units and bogus dates must fail before HTTP"
    );

    // Valid leap day and historical weeks both succeed.
    let hist = result_json(
        &run_tool(
            &tools,
            CANDLES,
            "hist-w",
            json!({
                "instrument_key": "NSE_EQ|INE002A01018",
                "unit": "weeks",
                "interval": 1,
                "intraday": false,
                "to_date": "2024-02-29"
            }),
        )
        .await,
    );
    assert_eq!(
        hist["target"],
        "/v3/historical-candle/NSE_EQ%7CINE002A01018/weeks/1/2024-02-29"
    );
}

#[tokio::test]
async fn disk_cache_reload_preserves_original_mtime_freshness() {
    let fresh_bod = gzip_json(&json!([{
        "instrument_key": "NSE_EQ|INE002A01018",
        "trading_symbol": "FRESHRELIANCE",
        "name": "FRESH RELIANCE",
        "exchange": "NSE",
        "segment": "NSE_EQ",
        "instrument_type": "EQ"
    }]));
    let stale_bod = gzip_json(&json!([{
        "instrument_key": "NSE_EQ|INE002A01018",
        "trading_symbol": "STALERELIANCE",
        "name": "STALE RELIANCE",
        "exchange": "NSE",
        "segment": "NSE_EQ",
        "instrument_type": "EQ"
    }]));

    let (origin, recorded) = start_mock_server(move |_| MockReply {
        status: 200,
        content_type: "application/gzip",
        location: None,
        body: fresh_bod.clone(),
    })
    .await;

    let dir = tempfile::tempdir().expect("tempdir");
    let cache_dir = dir.path().join("upstox-cache");
    std::fs::create_dir_all(&cache_dir).expect("mkdir");
    let disk_file = cache_dir.join("NSE.json.gz");
    std::fs::write(&disk_file, &stale_bod).expect("write disk cache");

    // Stamp the disk snapshot at a deterministic base timestamp `t0` and drive
    // freshness checks with an injected clock (zero wall-clock sleeps).
    let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    std::fs::File::options()
        .write(true)
        .open(&disk_file)
        .expect("open")
        .set_modified(t0)
        .expect("set mtime");

    let client = super::client::UpstoxClient::new(origin.clone(), origin).expect("client");
    let cancel = CancellationToken::new();

    // At t0 + 11h 59m (1 minute before 12h TTL), disk snapshot is promoted with 0 HTTP calls.
    let before_expiry = t0 + Duration::from_hours(12) - Duration::from_mins(1);
    let first = super::instruments::search_at(
        &client,
        &cache_dir,
        "RELIANCE",
        super::instruments::ExchangeScope::Nse,
        None,
        5,
        before_expiry,
        &cancel,
    )
    .await
    .expect("disk-promoted search");
    assert_eq!(first[0].trading_symbol, "STALERELIANCE");
    assert!(recorded.lock().expect("lock").is_empty());

    // At t0 + 12h + 1s, promoted memory entry MUST expire (not reset to +12h from promotion).
    let after_expiry = t0 + Duration::from_hours(12) + Duration::from_secs(1);
    let second = super::instruments::search_at(
        &client,
        &cache_dir,
        "RELIANCE",
        super::instruments::ExchangeScope::Nse,
        None,
        5,
        after_expiry,
        &cancel,
    )
    .await
    .expect("refreshed search");
    assert_eq!(second[0].trading_symbol, "FRESHRELIANCE");
    assert_eq!(recorded.lock().expect("lock").len(), 1);
}
