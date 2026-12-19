use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures_util::{SinkExt as _, StreamExt as _};
use renoa_agent::{ContentBlock, ToolCall, ToolResult, invoke_tool};
use renoa_kernel::{CommandId, SessionId};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
};
use tokio_tungstenite::tungstenite::{Bytes, Message};
use tokio_util::sync::CancellationToken;

use super::{
    FeedState, MAX_SUBSCRIBED_KEYS, TapeInterval, UpstoxStreamHub,
    auth::{scrub_url_from_error, validate_and_scrub_ws_url},
    candles::StreamMeta,
    proto::{DecodedFeed, DepthLevel, FeedType, OhlcBar, ProtoError, decode_feed_response},
    state::{StreamTiming, now_unix_ms},
    tape::InstrumentTape,
};
use crate::{
    host::catalog,
    mcp::{McpAuthorizationResolver, McpCatalogStore, McpCredentialResolver},
    plugins::host::upstox::{API_ORIGIN, TAPE, UpstoxTurn, bindings},
};

// --- Minimal proto3 wire encoder helpers for golden test vectors ---

fn enc_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut b = u8::try_from(v & 0x7F).expect("7-bit mask");
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

fn enc_tag(out: &mut Vec<u8>, field: u32, wire: u8) {
    enc_varint(out, (u64::from(field) << 3) | u64::from(wire));
}

fn enc_f64(out: &mut Vec<u8>, field: u32, v: f64) {
    enc_tag(out, field, 1);
    out.extend_from_slice(&v.to_le_bytes());
}

fn enc_i64(out: &mut Vec<u8>, field: u32, v: i64) {
    enc_tag(out, field, 0);
    enc_varint(out, u64::from_ne_bytes(v.to_ne_bytes()));
}

fn enc_bytes(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    enc_tag(out, field, 2);
    enc_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn build_market_info_frame(ts: i64, segments: &[(&str, u64)]) -> Vec<u8> {
    let mut mi = Vec::new();
    for &(seg, status) in segments {
        let mut entry = Vec::new();
        enc_bytes(&mut entry, 1, seg.as_bytes());
        enc_tag(&mut entry, 2, 0);
        enc_varint(&mut entry, status);
        enc_bytes(&mut mi, 1, &entry);
    }
    let mut resp = Vec::new();
    enc_tag(&mut resp, 1, 0);
    enc_varint(&mut resp, 2); // market_info
    enc_i64(&mut resp, 3, ts);
    enc_bytes(&mut resp, 4, &mi);
    resp
}

#[allow(clippy::too_many_arguments)]
fn build_market_feed_frame(
    feed_type: u64,
    key: &str,
    ltp: f64,
    ltt: i64,
    cp: f64,
    atp: f64,
    vtt: i64,
    tbq: f64,
    tsq: f64,
    iep: Option<(f64, i64)>,
) -> Vec<u8> {
    let mut ltpc = Vec::new();
    enc_f64(&mut ltpc, 1, ltp);
    enc_i64(&mut ltpc, 2, ltt);
    enc_i64(&mut ltpc, 3, 5);
    enc_f64(&mut ltpc, 4, cp);

    let mut quote = Vec::new();
    enc_i64(&mut quote, 1, 1_500);
    enc_f64(&mut quote, 2, ltp - 0.5);
    enc_i64(&mut quote, 3, 900);
    enc_f64(&mut quote, 4, ltp + 0.5);
    let mut level = Vec::new();
    enc_bytes(&mut level, 1, &quote);

    let mut ohlc = Vec::new();
    enc_bytes(&mut ohlc, 1, b"1d");
    enc_f64(&mut ohlc, 2, cp);
    enc_f64(&mut ohlc, 3, ltp + 2.0);
    enc_f64(&mut ohlc, 4, cp - 1.0);
    enc_f64(&mut ohlc, 5, ltp);
    enc_i64(&mut ohlc, 6, vtt);
    let mut market_ohlc = Vec::new();
    enc_bytes(&mut market_ohlc, 1, &ohlc);

    let mut mff = Vec::new();
    enc_bytes(&mut mff, 1, &ltpc);
    enc_bytes(&mut mff, 2, &level);
    enc_bytes(&mut mff, 4, &market_ohlc);
    enc_f64(&mut mff, 5, atp);
    enc_i64(&mut mff, 6, vtt);
    enc_f64(&mut mff, 9, tbq);
    enc_f64(&mut mff, 10, tsq);
    if let Some((price, qty)) = iep {
        enc_f64(&mut mff, 11, price);
        enc_i64(&mut mff, 13, qty);
    }

    let mut ff = Vec::new();
    enc_bytes(&mut ff, 1, &mff);

    let mut feed = Vec::new();
    enc_bytes(&mut feed, 2, &ff);

    let mut entry = Vec::new();
    enc_bytes(&mut entry, 1, key.as_bytes());
    enc_bytes(&mut entry, 2, &feed);

    let mut resp = Vec::new();
    if feed_type != 0 {
        enc_tag(&mut resp, 1, 0);
        enc_varint(&mut resp, feed_type);
    }
    enc_bytes(&mut resp, 2, &entry);
    enc_i64(&mut resp, 3, ltt);
    resp
}

#[test]
fn proto_decodes_market_full_feed_preopen_iep_and_rejects_corrupt_frames() {
    let mi_bytes = build_market_info_frame(1_797_700_000_000, &[("NSE_EQ", 2), ("BSE_EQ", 0)]);
    let mi = decode_feed_response(&mi_bytes).expect("decode market_info");
    assert_eq!(mi.feed_type, Some(FeedType::MarketInfo));
    assert_eq!(mi.market_status.get("NSE_EQ"), Some(&"NORMAL_OPEN"));
    assert_eq!(mi.market_status.get("BSE_EQ"), Some(&"PRE_OPEN_START"));

    let initial_bytes = build_market_feed_frame(
        0,
        "NSE_EQ|INE002A01018",
        1250.5,
        1_797_700_005_123,
        1240.0,
        1248.2,
        1_000_000,
        75_000.0,
        25_000.0,
        Some((1245.0, 42_000)),
    );
    let decoded = decode_feed_response(&initial_bytes).expect("decode initial_feed");
    assert_eq!(decoded.feed_type, Some(FeedType::InitialFeed));
    let feed = decoded
        .feeds
        .get("NSE_EQ|INE002A01018")
        .expect("instrument present");
    assert_eq!(feed.ltp, Some(1250.5));
    assert_eq!(feed.cp, Some(1240.0));
    assert_eq!(feed.atp, Some(1248.2));
    assert_eq!(feed.vtt, Some(1_000_000));
    assert_eq!(feed.tbq, Some(75_000.0));
    assert_eq!(feed.tsq, Some(25_000.0));
    assert_eq!(feed.iep, Some(1245.0));
    assert_eq!(feed.ieq, Some(42_000));
    assert_eq!(feed.depth.len(), 1);
    assert!((feed.depth[0].bid_price - 1250.0).abs() < 1e-9);
    assert!((feed.daily_ohlc.expect("1d ohlc").high - 1252.5).abs() < 1e-9);

    // Truncated bytes, bad wire type, and invalid varints fail cleanly without panicking.
    assert_eq!(
        decode_feed_response(&initial_bytes[..initial_bytes.len() - 3]),
        Err(ProtoError::Truncated)
    );
    assert_eq!(
        decode_feed_response(&[0x08 | 0x06]), // field 1, wire type 6 (invalid)
        Err(ProtoError::UnsupportedWireType(6))
    );
    assert_eq!(
        decode_feed_response(&[0xFF; 12]),
        Err(ProtoError::VarintOverflow)
    );
}

#[test]
fn proto_consumes_ltpc_double_values_when_prepopulated_and_enforces_entry_caps() {
    // Regression #1: MarketFullFeed fields 5 (atp) & 11 (iep) precede field 1 (ltpc)
    // while ltpc also carries field 5 (iep DoubleValue) and field 6 (ctsVwap DoubleValue).
    let mut iep_dv = Vec::new();
    enc_f64(&mut iep_dv, 1, 999.0);
    let mut atp_dv = Vec::new();
    enc_f64(&mut atp_dv, 1, 888.0);
    let mut ltpc = Vec::new();
    enc_bytes(&mut ltpc, 5, &iep_dv);
    enc_bytes(&mut ltpc, 6, &atp_dv);
    enc_f64(&mut ltpc, 1, 1265.5);
    enc_i64(&mut ltpc, 2, 1_797_700_050_000);
    let mut mff = Vec::new();
    enc_f64(&mut mff, 5, 1260.0);
    enc_f64(&mut mff, 11, 1255.0);
    enc_bytes(&mut mff, 1, &ltpc);
    let mut full_feed = Vec::new();
    enc_bytes(&mut full_feed, 1, &mff);
    let mut feed = Vec::new();
    enc_bytes(&mut feed, 2, &full_feed);
    let mut entry = Vec::new();
    enc_bytes(&mut entry, 1, b"NSE_EQ|INE002A01018");
    enc_bytes(&mut entry, 2, &feed);
    let mut resp = Vec::new();
    enc_i64(&mut resp, 1, 1);
    enc_bytes(&mut resp, 2, &entry);
    let decoded = decode_feed_response(&resp).expect("ordered fields decode cleanly");
    let got = &decoded.feeds["NSE_EQ|INE002A01018"];
    assert_eq!(got.ltp, Some(1265.5));
    assert_eq!(got.atp, Some(1260.0));
    assert_eq!(got.iep, Some(1255.0));

    // Regression #8: duplicate map keys still trip MAX_FEEDS_PER_FRAME cap.
    let mut dup_resp = Vec::new();
    enc_i64(&mut dup_resp, 1, 1);
    for _ in 0..257 {
        enc_bytes(&mut dup_resp, 2, &entry);
    }
    assert_eq!(
        decode_feed_response(&dup_resp),
        Err(ProtoError::CollectionLimit)
    );

    // Regression #1: FirstLevelWithGreeks depth cap rejects cleanly instead of unconsumed bytes.
    let mut q = Vec::new();
    enc_f64(&mut q, 2, 100.0);
    let mut flg = Vec::new();
    for _ in 0..65 {
        enc_bytes(&mut flg, 2, &q);
    }
    let mut flg_feed = Vec::new();
    enc_bytes(&mut flg_feed, 3, &flg);
    let mut flg_entry = Vec::new();
    enc_bytes(&mut flg_entry, 1, b"NSE_EQ|INE002A01018");
    enc_bytes(&mut flg_entry, 2, &flg_feed);
    let mut flg_resp = Vec::new();
    enc_bytes(&mut flg_resp, 2, &flg_entry);
    assert_eq!(
        decode_feed_response(&flg_resp),
        Err(ProtoError::CollectionLimit)
    );
}

fn live_meta(hb_ms: i64) -> StreamMeta {
    StreamMeta {
        feed_state: FeedState::LiveWs,
        market_status: Some("NORMAL_OPEN".to_owned()),
        ws_heartbeat_age_ms: Some(hb_ms),
        reconnect_count: 0,
        ws_error: None,
    }
}

fn daily_bar(high: f64, close: f64, vol: i64, ts: i64) -> OhlcBar {
    OhlcBar {
        open: 120.0,
        high,
        low: 118.0,
        close,
        vol,
        ts,
    }
}

#[test]
fn tape_tracks_micro_candles_monotonic_volume_extremes_and_buy_share_delta() {
    let mut tape = InstrumentTape::default();
    let t0 = 1_797_700_000_000_i64; // exact 5s boundary

    // Tick 1: seeds daily high 150.0 (high_age_s must stay None until live new high),
    // cold vtt baseline 10_000 produces 0 volume delta (no fake spike).
    tape.ingest_ws(
        &DecodedFeed {
            ltp: Some(140.0),
            ltt: Some(t0 + 1_000),
            cp: Some(100.0),
            atp: Some(138.0),
            vtt: Some(10_000),
            tbq: Some(80_000.0),
            tsq: Some(20_000.0),
            depth: vec![DepthLevel {
                bid_qty: 500,
                bid_price: 139.9,
                ask_qty: 400,
                ask_price: 140.1,
            }],
            daily_ohlc: Some(daily_bar(150.0, 140.0, 10_000, t0)),
            ..DecodedFeed::default()
        },
        Some(t0 + 1_000),
        t0 + 1_000,
    );

    let snap1 = tape.snapshot(TapeInterval::FiveSec, 12, t0 + 2_000, live_meta(100));
    assert_eq!(snap1.high, Some(150.0));
    assert_eq!(snap1.high_age_s, None);
    assert_eq!(snap1.candles.len(), 1);
    assert_eq!(snap1.candles[0].v, 0);
    assert_eq!(snap1.buy_share, Some(0.8));

    // Tick 2 at t0+61s: live breakout on full feed where daily_ohlc.high == ltp (155.0)
    // must still stamp high_ts_ms (regression #2), then pulls back to 148.8.
    tape.ingest_ws(
        &DecodedFeed {
            ltp: Some(155.0),
            ltt: Some(t0 + 61_000),
            vtt: Some(12_500),
            tbq: Some(50_000.0),
            tsq: Some(50_000.0),
            daily_ohlc: Some(daily_bar(155.0, 155.0, 12_500, t0)),
            ..DecodedFeed::default()
        },
        Some(t0 + 61_000),
        t0 + 61_000,
    );
    tape.ingest_ws(
        &DecodedFeed {
            ltp: Some(148.8),
            ltt: Some(t0 + 66_000),
            vtt: Some(14_000),
            tbq: Some(40_000.0),
            tsq: Some(60_000.0),
            daily_ohlc: Some(daily_bar(155.0, 148.8, 14_000, t0)),
            ..DecodedFeed::default()
        },
        Some(t0 + 66_000),
        t0 + 66_000,
    );
    // Out-of-order stale tick older than latest candle bucket is ignored cleanly.
    tape.ingest_ws(
        &DecodedFeed {
            ltp: Some(130.0),
            ltt: Some(t0 + 10_000),
            ..DecodedFeed::default()
        },
        Some(t0 + 10_000),
        t0 + 67_000,
    );

    let snap2 = tape.snapshot(TapeInterval::FiveSec, 12, t0 + 71_000, live_meta(50));
    assert_eq!(snap2.high, Some(155.0));
    assert_eq!(snap2.high_age_s, Some(10));
    assert_eq!(snap2.candles.len(), 3);
    assert_eq!(snap2.candles[1].v, 2_500);
    assert_eq!(snap2.candles[2].v, 1_500);
    assert_eq!(snap2.buy_share, Some(0.4));
    assert_eq!(snap2.buy_share_60s_ago, Some(0.8));
    assert_eq!(snap2.buy_share_delta_60s, Some(-0.4));

    // Unobserved higher daily_ohlc.high (160.0 while ltp=157.0) clears stale high_age_s.
    tape.ingest_ws(
        &DecodedFeed {
            ltp: Some(157.0),
            ltt: Some(t0 + 76_000),
            daily_ohlc: Some(daily_bar(160.0, 157.0, 15_000, t0)),
            ..DecodedFeed::default()
        },
        Some(t0 + 76_000),
        t0 + 76_000,
    );
    let snap3 = tape.snapshot(TapeInterval::FiveSec, 12, t0 + 80_000, live_meta(50));
    assert_eq!(snap3.high, Some(160.0));
    assert_eq!(snap3.high_age_s, None);
}

#[test]
fn rest_quote_buckets_by_exchange_ltt_and_deduplicates_unchanged_polls() {
    let mut tape = InstrumentTape::default();
    let t0 = 1_797_700_000_000_i64;
    let rest_quote = json!({
        "last_price": 120.0,
        "average_price": 119.0,
        "volume": 50_000,
        "last_trade_time": (t0 + 1_000).to_string(),
        "ohlc": {"open": 115.0, "high": 122.0, "low": 114.0, "close": 110.0}
    });
    assert!(tape.ingest_rest_quote(&rest_quote, t0 + 12_000));
    // Repeated identical REST poll later in wall-clock time must not fabricate a new candle.
    assert!(tape.ingest_rest_quote(&rest_quote, t0 + 25_000));
    // Live WS tick at exchange t0+6s (earlier than wall-clock t0+25s!) must still be ingested.
    tape.ingest_ws(
        &DecodedFeed {
            ltp: Some(125.0),
            ltt: Some(t0 + 6_000),
            vtt: Some(52_000),
            ..DecodedFeed::default()
        },
        Some(t0 + 6_000),
        t0 + 26_000,
    );
    let snap = tape.snapshot(TapeInterval::FiveSec, 12, t0 + 26_000, live_meta(50));
    assert_eq!(snap.candles.len(), 2);
    assert_eq!(snap.candles[0].ts_ms, t0);
    assert_eq!(snap.candles[0].ticks, 1);
    assert_eq!(snap.candles[1].ts_ms, t0 + 5_000);
    assert_eq!(snap.candles[1].v, 2_000);
    assert!((snap.candles[1].c - 125.0).abs() < 1e-9);
}

#[test]
fn ws_redirect_validation_enforces_upstox_origin_and_scrubs_tokens() {
    let raw = "wss://wsfeeder-api.upstox.com/market-data-feeder/v3/feeds?requestId=req123&code=SECRET_ONE_TIME_999";
    let (ok_raw, scrubbed) =
        validate_and_scrub_ws_url(raw, API_ORIGIN).expect("valid Upstox WSS URL");
    assert_eq!(ok_raw, raw);
    assert_eq!(
        scrubbed,
        "wss://wsfeeder-api.upstox.com/market-data-feeder/v3/feeds"
    );
    assert!(!scrubbed.contains("SECRET_ONE_TIME_999"));

    for bad in [
        "ws://wsfeeder-api.upstox.com/feeds",
        "wss://evil.example.com/feeds",
        "wss://upstox.com.evil.example/feeds",
        "https://wsfeeder-api.upstox.com/feeds",
        "wss://user:pass@wsfeeder-api.upstox.com/feeds",
        "wss://wsfeeder-api.upstox.com/feeds#frag",
        "wss://.upstox.com/feeds",
        "wss://wsfeeder-api.upstox.com:8443/feeds",
    ] {
        assert!(
            validate_and_scrub_ws_url(bad, API_ORIGIN).is_err(),
            "{bad} must be rejected in prod"
        );
    }
    assert!(validate_and_scrub_ws_url("ws://[::1]:9000/feeds", "http://127.0.0.1:8080").is_ok());

    let cleaned = scrub_url_from_error(
        &format!("HTTP 501 for {raw}; leaked value SECRET_ONE_TIME_999 and param requestId=req123"),
        raw,
        &scrubbed,
    );
    assert!(!cleaned.contains("SECRET_ONE_TIME_999"));
    assert!(!cleaned.contains("req123"));
    assert!(cleaned.contains("HTTP 501"));
}

fn fake_secret_tool_script(dir: &std::path::Path, token: &str) -> std::path::PathBuf {
    let script = dir.join("fake-secret-tool.sh");
    std::fs::write(&script, format!("#!/bin/sh\nprintf '%s\\n' '{token}'\n"))
        .expect("write secret script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&script).expect("meta").permissions();
        perms.set_mode(0o700);
        std::fs::set_permissions(&script, perms).expect("chmod");
    }
    script
}

fn make_stream_turn(
    dir: &std::path::Path,
    api_origin: String,
    token: &str,
    timing: StreamTiming,
) -> (UpstoxTurn, Arc<UpstoxStreamHub>) {
    let db = dir.join("host.sqlite3");
    catalog::initialize(&db).expect("init catalog");
    let mcp_catalog = McpCatalogStore::open(db).expect("open mcp catalog");
    let secret_tool = fake_secret_tool_script(dir, token);
    let credentials = McpCredentialResolver::with_executables(dir.join("no-gh"), secret_tool);
    let authorizations = McpAuthorizationResolver::new(&mcp_catalog, None, credentials);
    let hub = Arc::new(UpstoxStreamHub::new(
        api_origin.clone(),
        api_origin.clone(),
        timing,
    ));
    (
        UpstoxTurn {
            cache_directory: dir.join("upstox-cache"),
            session: SessionId::new(),
            command: Some(CommandId::new()),
            authorizations,
            stream: Arc::clone(&hub),
            api_origin: api_origin.clone(),
            assets_origin: api_origin,
        },
        hub,
    )
}

async fn spawn_mock_rest_server(
    ws_url: String,
    rest_ltp: f64,
    fail_auth: Arc<AtomicBool>,
    authorize_hits: Arc<AtomicUsize>,
    rest_hits: Arc<AtomicUsize>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind rest");
    let addr = listener.local_addr().expect("addr");
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let ws_url = ws_url.clone();
            let fail_auth = Arc::clone(&fail_auth);
            let authorize_hits = Arc::clone(&authorize_hits);
            let rest_hits = Arc::clone(&rest_hits);
            tokio::spawn(async move {
                let mut buf = vec![0_u8; 4096];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, body) = if fail_auth.load(Ordering::Acquire) {
                    if path.starts_with("/v3/feed/market-data-feed/authorize") {
                        authorize_hits.fetch_add(1, Ordering::AcqRel);
                    }
                    (
                        "401 Unauthorized",
                        json!({"status": "error", "errors": [{"message": "Invalid token"}]})
                            .to_string(),
                    )
                } else if path.starts_with("/v3/feed/market-data-feed/authorize") {
                    authorize_hits.fetch_add(1, Ordering::AcqRel);
                    (
                        "200 OK",
                        json!({"status": "success", "data": {"authorized_redirect_uri": ws_url}})
                            .to_string(),
                    )
                } else if path.starts_with("/v2/market-quote/quotes") {
                    rest_hits.fetch_add(1, Ordering::AcqRel);
                    (
                        "200 OK",
                        json!({
                            "status": "success",
                            "data": {
                                "NSE_EQ:LALBABA": {
                                    "instrument_token": "NSE_EQ|INE999A01018",
                                    "last_price": rest_ltp,
                                    "average_price": rest_ltp - 1.0,
                                    "volume": 50000,
                                    "last_trade_time": (now_unix_ms() - 10_000).to_string(),
                                    "total_buy_quantity": 30000.0,
                                    "total_sell_quantity": 20000.0,
                                    "ohlc": {"open": 115.0, "high": rest_ltp, "low": 114.0, "close": 110.0}
                                }
                            }
                        })
                        .to_string(),
                    )
                } else {
                    ("404 Not Found", "{}".to_owned())
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}"), handle)
}

async fn call_tape_raw(tools: &[renoa_agent_loop::AgentToolBinding], keys: &[&str]) -> ToolResult {
    let tool = tools
        .iter()
        .find(|b| b.tool_name() == TAPE)
        .expect("upstox_tape binding")
        .tool();
    invoke_tool(
        Some(tool.as_ref()),
        ToolCall {
            id: "tape-1".to_owned(),
            name: TAPE.to_owned(),
            arguments: json!({"instrument_keys": keys}),
            namespace: None,
            thought_signature: None,
        },
        CancellationToken::new(),
        None,
    )
    .await
    .expect("definite result")
}

async fn call_tape(tools: &[renoa_agent_loop::AgentToolBinding], keys: &[&str]) -> Value {
    let out = call_tape_raw(tools, keys).await;
    assert!(!out.is_error, "unexpected tool error: {:?}", out.content);
    let text = match &out.content[0] {
        ContentBlock::Text { text } => text,
        ContentBlock::Image { .. } => panic!("expected text"),
    };
    serde_json::from_str(text).expect("valid tape JSON")
}

async fn spawn_dropping_mock_ws() -> (String, tokio::task::JoinHandle<()>) {
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ws");
    let ws_addr = ws_listener.local_addr().expect("ws addr");
    let ws_url = format!("ws://{ws_addr}/feeds?token=SECRET_WS_TOKEN_XYZ");
    let ws_conns = Arc::new(AtomicUsize::new(0));
    let handle = tokio::spawn(async move {
        let key = "NSE_EQ|INE999A01018";
        while let Ok((stream, _)) = ws_listener.accept().await {
            let conn_idx = ws_conns.fetch_add(1, Ordering::AcqRel);
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                if let Some(Ok(Message::Binary(sub))) = ws.next().await {
                    let parsed: Value = serde_json::from_slice(&sub).expect("sub json");
                    assert_eq!(parsed["method"], "sub");
                    assert_eq!(parsed["data"]["mode"], "full");
                }
                let base_ms = now_unix_ms();
                let _ = ws
                    .send(Message::Binary(Bytes::from(build_market_info_frame(
                        base_ms,
                        &[("NSE_EQ", 2)],
                    ))))
                    .await;
                let price = if conn_idx == 0 { 130.0 } else { 135.0 };
                let _ = ws
                    .send(Message::Binary(Bytes::from(build_market_feed_frame(
                        1,
                        key,
                        price,
                        base_ms + i64::try_from(conn_idx).unwrap_or(0) * 5_000,
                        110.0,
                        126.0,
                        60_000 + i64::try_from(conn_idx).unwrap_or(0) * 1_000,
                        40_000.0,
                        20_000.0,
                        Some((122.0, 50_000)),
                    ))))
                    .await;
                if conn_idx == 0 {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let _ = ws.close(None).await;
                    return;
                }
                while let Some(Ok(msg)) = ws.next().await {
                    if let Message::Ping(p) = msg {
                        let _ = ws.send(Message::Pong(p)).await;
                    }
                }
            });
        }
    });
    (ws_url, handle)
}

#[tokio::test]
async fn live_mock_ws_streams_ticks_recovers_after_drop_and_falls_back_to_rest() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (ws_url, ws_handle) = spawn_dropping_mock_ws().await;

    let fail_auth = Arc::new(AtomicBool::new(false));
    let auth_hits = Arc::new(AtomicUsize::new(0));
    let rest_hits = Arc::new(AtomicUsize::new(0));
    let (api_origin, rest_handle) = spawn_mock_rest_server(
        ws_url,
        120.0,
        Arc::clone(&fail_auth),
        Arc::clone(&auth_hits),
        Arc::clone(&rest_hits),
    )
    .await;

    let timing = StreamTiming {
        rest_fallback_min_gap: Duration::from_millis(20),
        ws_freshness_threshold: Duration::from_secs(5),
        reconnect_override_ms: Some(120),
        ..StreamTiming::default()
    };
    let (turn, hub) = make_stream_turn(dir.path(), api_origin, "VALID_TOKEN", timing);
    let tools = bindings(turn);

    // 1. Cold first call seeds immediately via REST while spawning WS worker.
    let first = call_tape(&tools, &["NSE_EQ|INE999A01018"]).await;
    let inst1 = &first["instruments"]["NSE_EQ|INE999A01018"];
    assert_eq!(inst1["ltp"], json!(120.0));
    assert!(rest_hits.load(Ordering::Acquire) >= 1);

    // 2. Wait briefly for live WS tick 130.0.
    tokio::time::sleep(Duration::from_millis(120)).await;
    let live = call_tape(&tools, &["NSE_EQ|INE999A01018"]).await;
    let inst_live = &live["instruments"]["NSE_EQ|INE999A01018"];
    assert_eq!(inst_live["feed_state"], json!("live_ws"));
    assert_eq!(inst_live["ltp"], json!(130.0));
    assert_eq!(inst_live["market_status"], json!("NORMAL_OPEN"));
    assert_eq!(inst_live["iep"], json!(122.0));
    assert_eq!(inst_live["ieq"], json!(50_000));

    // 3. After WS drops abruptly, client reconnects automatically and receives 135.0.
    tokio::time::sleep(Duration::from_millis(450)).await;
    let recovered = call_tape(&tools, &["NSE_EQ|INE999A01018", "NSE_EQ|INE999A01018"]).await;
    let inst_rec = &recovered["instruments"]["NSE_EQ|INE999A01018"];
    assert_eq!(inst_rec["feed_state"], json!("live_ws"));
    assert_eq!(inst_rec["ltp"], json!(135.0));
    let candles = inst_rec["candles"].as_array().expect("candles array");
    assert!(
        candles.len() >= 2,
        "WS ticks after cold REST seed must populate micro-candles: {candles:?}"
    );
    let last_candle = candles.last().expect("latest candle");
    assert_eq!(last_candle["c"], json!(135.0));
    assert!(inst_rec["reconnect_count"].as_u64().unwrap_or(0) >= 1);
    assert!(auth_hits.load(Ordering::Acquire) >= 2);
    assert!(!recovered.to_string().contains("SECRET_WS_TOKEN_XYZ"));

    hub.shutdown().await;
    ws_handle.abort();
    rest_handle.abort();
}

#[tokio::test]
async fn idle_sliding_lease_evicts_keys_and_401_returns_permission_denied() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ws");
    let ws_addr = ws_listener.local_addr().expect("ws addr");
    let ws_url = format!("ws://{ws_addr}/feeds?token=SECRET_IDLE_TOKEN");
    let unsub_seen = Arc::new(AtomicBool::new(false));
    let unsub_seen_srv = Arc::clone(&unsub_seen);
    let ws_handle = tokio::spawn(async move {
        while let Ok((stream, _)) = ws_listener.accept().await {
            let unsub_seen = Arc::clone(&unsub_seen_srv);
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                while let Some(Ok(msg)) = ws.next().await {
                    if let Message::Binary(bytes) = msg
                        && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
                        && v["method"] == "unsub"
                    {
                        unsub_seen.store(true, Ordering::Release);
                    }
                }
            });
        }
    });

    let fail_auth = Arc::new(AtomicBool::new(false));
    let auth_hits = Arc::new(AtomicUsize::new(0));
    let rest_hits = Arc::new(AtomicUsize::new(0));
    let (api_origin, rest_handle) = spawn_mock_rest_server(
        ws_url,
        120.0,
        Arc::clone(&fail_auth),
        Arc::clone(&auth_hits),
        Arc::clone(&rest_hits),
    )
    .await;

    let timing = StreamTiming {
        sliding_idle_ttl: Duration::from_millis(120),
        idle_sweep_interval: Duration::from_millis(40),
        reconnect_override_ms: Some(50),
        ..StreamTiming::default()
    };
    let (turn, hub) = make_stream_turn(dir.path(), api_origin.clone(), "TOKEN", timing);
    let tools = bindings(turn);

    let _ = call_tape(&tools, &["NSE_EQ|INE999A01018"]).await;
    assert_eq!(hub.active_subscription_count(), 1);

    // After sliding idle TTL elapses, worker sends `unsub`, evicts the key, and disconnects.
    tokio::time::sleep(Duration::from_millis(260)).await;
    assert_eq!(hub.active_subscription_count(), 0);
    assert!(unsub_seen.load(Ordering::Acquire));

    // HTTP 401 returns permission_denied immediately (fatal in automation checks).
    fail_auth.store(true, Ordering::Release);
    let err = call_tape_raw(&tools, &["NSE_EQ|INE999A01018"]).await;
    assert!(err.is_error);
    assert_eq!(
        err.details
            .as_ref()
            .and_then(|d| d.pointer("/error/code"))
            .and_then(Value::as_str),
        Some("permission_denied")
    );

    hub.shutdown().await;
    ws_handle.abort();
    rest_handle.abort();
}

#[tokio::test]
async fn subscription_cap_evicts_oldest_idle_keys() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fail_auth = Arc::new(AtomicBool::new(false));
    let auth_hits = Arc::new(AtomicUsize::new(0));
    let rest_hits = Arc::new(AtomicUsize::new(0));
    let (api_origin, rest_handle) = spawn_mock_rest_server(
        "ws://127.0.0.1:9/unreachable".to_owned(),
        100.0,
        fail_auth,
        auth_hits,
        rest_hits,
    )
    .await;
    let timing = StreamTiming {
        connect_timeout: Duration::from_millis(100),
        reconnect_override_ms: Some(500),
        ..StreamTiming::default()
    };
    let (turn, hub) = make_stream_turn(dir.path(), api_origin, "TOKEN", timing);
    let tools = bindings(turn);

    for batch in 0..3 {
        let keys: Vec<String> = (0..8)
            .map(|i| format!("NSE_EQ|INE000A010{:02}", batch * 8 + i))
            .collect();
        let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
        let _ = call_tape(&tools, &refs).await;
    }
    assert!(
        hub.active_subscription_count() <= MAX_SUBSCRIBED_KEYS,
        "subscriptions must stay bounded at {MAX_SUBSCRIBED_KEYS}"
    );
    hub.shutdown().await;
    rest_handle.abort();
}

#[tokio::test]
async fn zombie_socket_liveness_timeout_triggers_reconnect_and_recovers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ws");
    let ws_addr = ws_listener.local_addr().expect("ws addr");
    let ws_url = format!("ws://{ws_addr}/feeds?token=SECRET_ZOMBIE_TOKEN");
    let ws_conns = Arc::new(AtomicUsize::new(0));
    let ws_conns_srv = Arc::clone(&ws_conns);

    let ws_handle = tokio::spawn(async move {
        let key = "NSE_EQ|INE999A01018";
        while let Ok((stream, _)) = ws_listener.accept().await {
            let conn_idx = ws_conns_srv.fetch_add(1, Ordering::AcqRel);
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let _ = ws.next().await; // consume sub frame
                let base_ms = now_unix_ms();
                if conn_idx == 0 {
                    // Send one tick, then become a half-open zombie (never reply to Ping or close).
                    let _ = ws
                        .send(Message::Binary(Bytes::from(build_market_feed_frame(
                            1, key, 125.0, base_ms, 110.0, 124.0, 55_000, 20_000.0, 10_000.0, None,
                        ))))
                        .await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    return;
                }
                // Second connection delivers live tick 138.0 after zombie kill.
                let _ = ws
                    .send(Message::Binary(Bytes::from(build_market_feed_frame(
                        1,
                        key,
                        138.0,
                        base_ms + 5_000,
                        110.0,
                        131.0,
                        65_000,
                        35_000.0,
                        15_000.0,
                        None,
                    ))))
                    .await;
                while let Some(Ok(msg)) = ws.next().await {
                    if let Message::Ping(p) = msg {
                        let _ = ws.send(Message::Pong(p)).await;
                    }
                }
            });
        }
    });

    let fail_auth = Arc::new(AtomicBool::new(false));
    let auth_hits = Arc::new(AtomicUsize::new(0));
    let rest_hits = Arc::new(AtomicUsize::new(0));
    let (api_origin, rest_handle) =
        spawn_mock_rest_server(ws_url, 120.0, fail_auth, Arc::clone(&auth_hits), rest_hits).await;

    let timing = StreamTiming {
        ping_interval: Duration::from_millis(40),
        liveness_deadline: Duration::from_millis(100),
        ws_freshness_threshold: Duration::from_millis(80),
        rest_fallback_min_gap: Duration::from_millis(20),
        reconnect_override_ms: Some(40),
        ..StreamTiming::default()
    };
    let (turn, hub) = make_stream_turn(dir.path(), api_origin, "TOKEN", timing);
    let tools = bindings(turn);

    let _ = call_tape(&tools, &["NSE_EQ|INE999A01018"]).await;
    // Wait long enough for zombie liveness timeout -> kill -> re-authorize -> conn 1 tick 138.0.
    tokio::time::sleep(Duration::from_millis(450)).await;
    let recovered = call_tape(&tools, &["NSE_EQ|INE999A01018"]).await;
    let inst = &recovered["instruments"]["NSE_EQ|INE999A01018"];
    assert_eq!(inst["feed_state"], json!("live_ws"));
    assert_eq!(inst["ltp"], json!(138.0));
    assert!(ws_conns.load(Ordering::Acquire) >= 2);
    assert!(inst["reconnect_count"].as_u64().unwrap_or(0) >= 1);

    hub.shutdown().await;
    ws_handle.abort();
    rest_handle.abort();
}

#[tokio::test]
async fn unreachable_ws_falls_back_to_rest_with_explicit_degraded_feed_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fail_auth = Arc::new(AtomicBool::new(false));
    let auth_hits = Arc::new(AtomicUsize::new(0));
    let rest_hits = Arc::new(AtomicUsize::new(0));
    let (api_origin, rest_handle) = spawn_mock_rest_server(
        "ws://127.0.0.1:9/unreachable?token=SECRET_DOWN_TOKEN".to_owned(),
        128.5,
        fail_auth,
        auth_hits,
        Arc::clone(&rest_hits),
    )
    .await;
    let timing = StreamTiming {
        connect_timeout: Duration::from_millis(80),
        rest_fallback_min_gap: Duration::from_millis(20),
        reconnect_override_ms: Some(250),
        ..StreamTiming::default()
    };
    let (turn, hub) = make_stream_turn(dir.path(), api_origin, "TOKEN", timing);
    let tools = bindings(turn);

    let _ = call_tape(&tools, &["NSE_EQ|INE999A01018"]).await;
    // Wait for first WS connect attempt to fail and transition to Reconnecting.
    tokio::time::sleep(Duration::from_millis(160)).await;
    let degraded = call_tape(&tools, &["NSE_EQ|INE999A01018"]).await;
    let inst = &degraded["instruments"]["NSE_EQ|INE999A01018"];
    assert_eq!(inst["feed_state"], json!("reconnecting_rest_fallback"));
    assert_eq!(inst["ltp"], json!(128.5));
    assert!(inst["ws_error"].as_str().is_some());
    assert!(!degraded.to_string().contains("SECRET_DOWN_TOKEN"));
    assert!(rest_hits.load(Ordering::Acquire) >= 2);

    hub.shutdown().await;
    rest_handle.abort();
}

#[tokio::test]
async fn concurrent_and_duplicate_tape_reads_throttle_rest_and_deduplicate_keys() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fail_auth = Arc::new(AtomicBool::new(false));
    let auth_hits = Arc::new(AtomicUsize::new(0));
    let rest_hits = Arc::new(AtomicUsize::new(0));
    let (api_origin, rest_handle) = spawn_mock_rest_server(
        "ws://127.0.0.1:9/unreachable".to_owned(),
        125.0,
        fail_auth,
        auth_hits,
        Arc::clone(&rest_hits),
    )
    .await;
    let timing = StreamTiming {
        connect_timeout: Duration::from_millis(80),
        rest_fallback_min_gap: Duration::from_secs(30),
        reconnect_override_ms: Some(250),
        ..StreamTiming::default()
    };
    let (turn, hub) = make_stream_turn(dir.path(), api_origin, "TOKEN", timing);
    let tools = bindings(turn);

    // Concurrent calls with duplicate keys must coalesce to a single REST seed.
    let (r1, r2) = tokio::join!(
        call_tape(&tools, &["NSE_EQ|INE999A01018", "NSE_EQ|INE999A01018"]),
        call_tape(&tools, &["NSE_EQ|INE999A01018"]),
    );
    assert!(r1["instruments"]["NSE_EQ|INE999A01018"].is_object());
    assert!(r2["instruments"]["NSE_EQ|INE999A01018"].is_object());
    // Follow-up read within the 30s REST gap observes the single settled seed deterministically.
    let settled = call_tape(&tools, &["NSE_EQ|INE999A01018"]).await;
    assert_eq!(rest_hits.load(Ordering::Acquire), 1);
    assert_eq!(
        settled["instruments"]["NSE_EQ|INE999A01018"]["candles"][0]["ticks"],
        json!(1)
    );

    hub.shutdown().await;
    rest_handle.abort();
}
