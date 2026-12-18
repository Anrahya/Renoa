use std::{
    fs,
    io::{Read as _, Write as _},
    net::{SocketAddr, TcpListener},
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::mpsc as std_mpsc,
    thread,
};

use renoa_agent::{
    AssistantContent, ContentBlock, InferenceOutcome, Message, ModelErrorKind, ModelRequest,
    SamplingError, StopReason, sample_model,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;

use super::ModelWorker;
use crate::{
    ModelProvider,
    model_bridge::ModelBridgeConfig,
    model_cache::{DiscoveryMode, ModelRuntime},
};

const LOOPBACK_PROVIDER: &str = "deepseek";
const LOOPBACK_MODEL: &str = "deepseek-flash";
const LOOPBACK_CATALOG: &str = "adapters/model-provider-node/node_modules/@earendil-works/pi-ai/dist/providers/data/deepseek.json";

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/renoa-local is two levels below the workspace")
        .to_path_buf()
}

fn compiled_worker_paths() -> (PathBuf, PathBuf) {
    let root = workspace_root();
    let main = crate::node_adapter::built(&root.join("adapters/model-provider-node"));
    let worker = main.with_file_name("worker.js");
    assert!(
        worker.is_file(),
        "compiled worker.js must exist beside main.js: {}",
        worker.display()
    );
    (main, worker)
}

fn write_auth_store(path: &Path) {
    let db = Connection::open(path).expect("open credential store");
    db.execute_batch(
        "PRAGMA user_version = 1;
         CREATE TABLE credentials (
           provider_id TEXT PRIMARY KEY,
           credential_type TEXT NOT NULL CHECK (credential_type IN ('api_key', 'oauth')),
           credential_json TEXT NOT NULL
         ) STRICT;",
    )
    .expect("create schema");
    db.execute(
        "INSERT INTO credentials (provider_id, credential_type, credential_json) VALUES (?1, ?2, ?3)",
        rusqlite::params![
            LOOPBACK_PROVIDER,
            "api_key",
            r#"{"type":"api_key","key":"deepseek-worker-test-key"}"#,
        ],
    )
    .expect("insert deepseek");
    db.execute(
        "INSERT INTO credentials (provider_id, credential_type, credential_json) VALUES (?1, ?2, ?3)",
        rusqlite::params![
            "anthropic",
            "api_key",
            r#"{"type":"api_key","key":"sk-ant-api03-worker-test"}"#,
        ],
    )
    .expect("insert anthropic");
}

fn loopback_spec(address: SocketAddr) -> String {
    let path = workspace_root().join(LOOPBACK_CATALOG);
    let catalog: Value = serde_json::from_slice(&fs::read(path).expect("read deepseek catalog"))
        .expect("parse deepseek catalog");
    let mut entry = catalog["openai-completions"][format!("chat:{LOOPBACK_MODEL}")].clone();
    let fields = entry.as_object_mut().expect("model object");
    fields.remove("type");
    fields.remove("inputLimits");
    fields.insert(
        "baseUrl".to_owned(),
        json!(format!("http://127.0.0.1:{}/v1", address.port())),
    );
    serde_json::to_string(&entry).expect("encode loopback spec")
}

fn read_http_request(stream: &mut std::net::TcpStream) -> bool {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return false,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            }
        }
    };
    let headers = String::from_utf8_lossy(&buf[..header_end]);
    let content_length = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < header_end + content_length {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return false,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    true
}

fn sse_response(text: &str) -> Vec<u8> {
    let body = format!(
        concat!(
            "data: {{\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1,",
            "\"model\":\"{model}\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":{text}}},\"finish_reason\":null}}]}}\n\n",
            "data: {{\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1,",
            "\"model\":\"{model}\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}],",
            "\"usage\":{{\"prompt_tokens\":10,\"completion_tokens\":3,\"total_tokens\":13}}}}\n\n",
            "data: [DONE]\n\n"
        ),
        model = LOOPBACK_MODEL,
        text = serde_json::to_string(text).expect("encode text"),
    );
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}",
        body.len(),
        body
    )
    .into_bytes()
}

fn serve_completions(listener: &TcpListener, replies: &[&str]) {
    let mut index = 0;
    while index < replies.len() {
        let Ok((mut stream, _)) = listener.accept() else {
            break;
        };
        while index < replies.len() {
            if !read_http_request(&mut stream) {
                break;
            }
            let reply = sse_response(replies[index]);
            if stream.write_all(&reply).is_err() || stream.flush().is_err() {
                break;
            }
            index += 1;
        }
    }
}

fn simple_request(prompt: &str) -> ModelRequest {
    ModelRequest {
        system_prompt: "Be concise.".to_owned(),
        messages: vec![Message::User {
            content: vec![ContentBlock::text(prompt)],
        }],
        tools: Vec::new(),
    }
}

#[test]
fn for_bridge_only_enables_worker_for_main_js_with_sibling_worker_js() {
    let dir = tempdir().expect("tempdir");
    let custom = dir.path().join("bridge.mjs");
    fs::write(&custom, "").expect("write custom");
    assert!(ModelWorker::for_bridge(&custom).is_none());

    let main_only = dir.path().join("main.js");
    fs::write(&main_only, "").expect("write main.js");
    assert!(ModelWorker::for_bridge(&main_only).is_none());

    let worker = dir.path().join("worker.js");
    fs::write(&worker, "").expect("write worker.js");
    assert!(ModelWorker::for_bridge(&main_only).is_some());
}

#[tokio::test]
async fn worker_multiplexes_catalog_describe_and_multi_round_streams_on_one_process() {
    let (main, worker_script) = compiled_worker_paths();
    let dir = tempdir().expect("tempdir");
    let auth = dir.path().join("pi-auth.sqlite");
    write_auth_store(&auth);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let address = listener.local_addr().expect("loopback addr");
    let server = thread::spawn(move || {
        serve_completions(&listener, &["round-one", "round-two", "round-three"]);
    });

    let worker = ModelWorker::for_script_with_loopback(worker_script);
    let runtime = ModelRuntime::with_worker(Some(std::sync::Arc::clone(&worker)));

    let (deepseek, anthropic) = tokio::try_join!(
        runtime.discover_provider(
            &main,
            ModelProvider::DeepSeek,
            &auth,
            DiscoveryMode::Refresh
        ),
        runtime.discover_provider(
            &main,
            ModelProvider::Anthropic,
            &auth,
            DiscoveryMode::Refresh
        ),
    )
    .expect("concurrent worker catalogs");
    assert!(deepseek.iter().any(|model| model.id() == LOOPBACK_MODEL));
    assert!(!anthropic.is_empty());
    let generation = worker.active_generation().await.expect("worker started");

    let config = ModelBridgeConfig::new(
        &main,
        LOOPBACK_PROVIDER,
        LOOPBACK_MODEL,
        &auth,
        Some(loopback_spec(address)),
        None,
    )
    .expect("bridge config");
    let model = runtime
        .load_model(config, NonZeroU32::new(4096).expect("non-zero"))
        .await
        .expect("worker describe");

    for (prompt, expected) in [
        ("First", "round-one"),
        ("Second", "round-two"),
        ("Third", "round-three"),
    ] {
        let sampled = sample_model(
            &model,
            simple_request(prompt),
            CancellationToken::new(),
            None,
        )
        .await
        .expect("worker stream round");
        assert_eq!(sampled.response.stop_reason, StopReason::Stop);
        assert_eq!(
            sampled.response.content,
            vec![AssistantContent::text(expected)]
        );
    }

    assert_eq!(
        worker.active_generation().await,
        Some(generation),
        "all operations must stay on the same warm worker generation"
    );
    let _ = std::net::TcpStream::connect(address);
    server.join().expect("join fake server");
}

#[tokio::test]
async fn worker_cancellation_stops_inflight_stream_and_keeps_worker_healthy() {
    let (main, worker_script) = compiled_worker_paths();
    let dir = tempdir().expect("tempdir");
    let auth = dir.path().join("pi-auth.sqlite");
    write_auth_store(&auth);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let address = listener.local_addr().expect("loopback addr");
    let (arrived_tx, arrived_rx) = std_mpsc::channel();
    let (disconnected_tx, disconnected_rx) = std_mpsc::channel();
    let server = thread::spawn(move || {
        // Request 1: read headers/body, signal arrival, then wait for client abort (EOF).
        let (mut hung, _) = listener.accept().expect("accept hung request");
        assert!(read_http_request(&mut hung));
        let _ = arrived_tx.send(());
        let mut probe = [0_u8; 16];
        let _ = hung.set_read_timeout(Some(std::time::Duration::from_secs(5)));
        let eof = matches!(hung.read(&mut probe), Ok(0) | Err(_));
        let _ = disconnected_tx.send(eof);
        drop(hung);

        // Request 2: answer normally.
        serve_completions(&listener, &["recovered"]);
    });

    let worker = ModelWorker::for_script_with_loopback(worker_script);
    let runtime = ModelRuntime::with_worker(Some(std::sync::Arc::clone(&worker)));
    let config = ModelBridgeConfig::new(
        &main,
        LOOPBACK_PROVIDER,
        LOOPBACK_MODEL,
        &auth,
        Some(loopback_spec(address)),
        None,
    )
    .expect("bridge config");
    let model = runtime
        .load_model(config, NonZeroU32::new(4096).expect("non-zero"))
        .await
        .expect("describe");
    let generation = worker.active_generation().await.expect("worker running");

    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    let waiter = tokio::task::spawn_blocking(move || {
        arrived_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("HTTP request arrived at loopback server");
        cancel_trigger.cancel();
    });

    let outcome = sample_model(&model, simple_request("Hang"), cancel, None).await;
    waiter.await.expect("waiter task");

    // Cleanup proof: the worker must have aborted the provider HTTP socket
    // before Model::stream closed.
    let disconnected = disconnected_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("server must observe client disconnect upon cancellation");
    assert!(
        disconnected,
        "provider socket must close on worker cancellation"
    );

    let Err(SamplingError::Model(err)) = outcome else {
        panic!("cancelled in-flight stream must fail with SamplingError::Model");
    };
    assert_eq!(err.kind(), ModelErrorKind::Cancelled);
    assert_eq!(err.inference_outcome(), InferenceOutcome::Unknown);

    // Worker must stay alive on the same generation and serve the next request.
    let sampled = sample_model(
        &model,
        simple_request("After cancel"),
        CancellationToken::new(),
        None,
    )
    .await
    .expect("next stream after cancel");
    assert_eq!(
        sampled.response.content,
        vec![AssistantContent::text("recovered")]
    );
    assert_eq!(worker.active_generation().await, Some(generation));

    let _ = std::net::TcpStream::connect(address);
    server.join().expect("join server");
}

#[tokio::test]
async fn worker_recovers_on_new_generation_after_unexpected_death() {
    let (main, worker_script) = compiled_worker_paths();
    let dir = tempdir().expect("tempdir");
    let auth = dir.path().join("pi-auth.sqlite");
    write_auth_store(&auth);

    let worker = ModelWorker::for_script_with_loopback(worker_script);
    let runtime = ModelRuntime::with_worker(Some(std::sync::Arc::clone(&worker)));

    let first = runtime
        .discover_provider(
            &main,
            ModelProvider::DeepSeek,
            &auth,
            DiscoveryMode::Refresh,
        )
        .await
        .expect("first catalog");
    assert!(!first.is_empty());
    let gen1 = worker.active_generation().await.expect("generation 1");

    worker.kill_active_for_test().await;
    // Wait deterministically for the reader task to observe child death and clear the slot.
    let cleared = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while worker.active_generation().await == Some(gen1) {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(cleared.is_ok(), "reader task must evict dead worker slot");

    let second = runtime
        .discover_provider(
            &main,
            ModelProvider::DeepSeek,
            &auth,
            DiscoveryMode::Refresh,
        )
        .await
        .expect("catalog after worker crash");
    assert!(!second.is_empty());
    let gen2 = worker.active_generation().await.expect("generation 2");
    assert!(gen2 > gen1, "worker must restart on a fresh generation");
}

#[tokio::test]
async fn worker_rejects_oversized_stdout_line_without_oom() {
    let dir = tempdir().expect("tempdir");
    let auth = dir.path().join("pi-auth.sqlite");
    fs::write(&auth, "").expect("placeholder auth");
    let fake_worker = dir.path().join("worker.js");
    fs::write(
        &fake_worker,
        r#"
process.stdout.write(JSON.stringify({ type: "ready", protocol: 1 }) + "\n");
process.stdin.once("data", () => {
  process.stdout.write("x".repeat(17 * 1024 * 1024) + "\n");
});
"#,
    )
    .expect("write oversized worker");

    let worker = ModelWorker::for_script_with_loopback(fake_worker.clone());
    let config = ModelBridgeConfig::for_provider(&fake_worker, "xai", &auth)
        .expect("config")
        .with_worker(Some(worker));
    let err = config
        .worker()
        .expect("worker")
        .run_control(
            &config,
            crate::model_bridge::ControlAction::Catalog,
            CancellationToken::new(),
        )
        .await
        .expect_err("oversized worker line must be rejected");
    assert!(
        err.to_string().contains("exceeded 16 MiB"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn real_worker_catalog_and_describe_caches_survive_streams_without_ctime_churn() {
    let (main, worker_script) = compiled_worker_paths();
    let dir = tempdir().expect("tempdir");
    let auth = dir.path().join("pi-auth.sqlite");
    write_auth_store(&auth);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&auth, fs::Permissions::from_mode(0o600)).expect("chmod 0600");
    }

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let address = listener.local_addr().expect("loopback addr");
    let server = thread::spawn(move || {
        serve_completions(&listener, &["streamed-reply"]);
    });
    let spec = loopback_spec(address);

    let worker = ModelWorker::for_script_with_loopback(worker_script);
    let runtime = ModelRuntime::with_worker(Some(std::sync::Arc::clone(&worker)));

    // 1. Populate both catalog and description caches through the real compiled worker.
    let catalog = runtime
        .discover_provider(&main, ModelProvider::DeepSeek, &auth, DiscoveryMode::Cached)
        .await
        .expect("real worker catalog");
    assert!(catalog.iter().any(|model| model.id() == LOOPBACK_MODEL));

    let make_config = || {
        ModelBridgeConfig::new(
            &main,
            LOOPBACK_PROVIDER,
            LOOPBACK_MODEL,
            &auth,
            Some(spec.clone()),
            None,
        )
        .expect("bridge config")
    };
    let model = runtime
        .load_model(make_config(), NonZeroU32::new(4096).expect("non-zero"))
        .await
        .expect("real worker describe");

    // 2. Run a real stream (which opens SqliteCredentialStore inside worker.js).
    let sampled = sample_model(
        &model,
        simple_request("Ping"),
        CancellationToken::new(),
        None,
    )
    .await
    .expect("real worker stream");
    assert_eq!(
        sampled.response.content,
        vec![AssistantContent::text("streamed-reply")]
    );
    let gen1 = worker.active_generation().await.expect("worker running");

    // 3. Kill the worker and wait for eviction: subsequent cached catalog and
    //    describe calls must BOTH hit memory cache without respawning the worker.
    worker.kill_active_for_test().await;
    let evicted = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while worker.active_generation().await == Some(gen1) {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(evicted.is_ok(), "dead worker slot must clear");
    assert_eq!(worker.active_generation().await, None);

    let cached_catalog = runtime
        .discover_provider(&main, ModelProvider::DeepSeek, &auth, DiscoveryMode::Cached)
        .await
        .expect("catalog must hit cache after stream");
    assert_eq!(cached_catalog.len(), catalog.len());

    let cached_model = runtime
        .load_model(make_config(), NonZeroU32::new(4096).expect("non-zero"))
        .await
        .expect("describe must hit cache after stream");
    assert_eq!(cached_model.binding_id(), model.binding_id());
    assert_eq!(
        worker.active_generation().await,
        None,
        "cached catalog and describe must not respawn the worker after a stream"
    );

    let _ = std::net::TcpStream::connect(address);
    server.join().expect("join server");
}

fn write_paused_stdin_worker(dir: &Path, release: &Path, log_file: &Path) -> PathBuf {
    let fake_worker = dir.join("worker.js");
    // Pauses reading stdin right after `ready` until `release` exists. A large
    // first request fills the OS pipe buffer so the writer blocks inside
    // `stdin.write_all` while request 2 remains `DispatchState::Queued` in `stdin_rx`.
    let script = format!(
        r#"
const fs = require("node:fs");
const releasePath = {release};
const logPath = {log_file};
process.stdin.pause();
process.stdout.write(JSON.stringify({{ type: "ready", protocol: 1 }}) + "\n");
const poll = setInterval(() => {{
  if (!fs.existsSync(releasePath)) return;
  clearInterval(poll);
  let buf = "";
  process.stdin.setEncoding("utf8");
  process.stdin.on("data", (chunk) => {{
    buf += chunk;
    while (true) {{
      const nl = buf.indexOf("\n");
      if (nl === -1) break;
      const line = buf.slice(0, nl).trim();
      buf = buf.slice(nl + 1);
      if (!line) continue;
      const msg = JSON.parse(line);
      fs.appendFileSync(logPath, msg.type + ":" + msg.id + "\n");
      if (msg.type === "request" && msg.action === "stream") {{
        process.stdout.write(JSON.stringify({{
          type: "record",
          id: msg.id,
          record: {{
            event: "completed",
            response: {{
              content: [{{ type: "text", text: "ok-" + msg.id }}],
              stop_reason: "stop",
              usage: {{ input: 1, output: 1, cache_read: 0, cache_write: 0 }},
              metadata: {{ api: "test", provider: "xai", model: "m" }}
            }}
          }}
        }}) + "\n");
        process.stdout.write(JSON.stringify({{ type: "end", id: msg.id }}) + "\n");
      }}
    }}
  }});
  process.stdin.resume();
}}, 5);
"#,
        release = serde_json::to_string(release).expect("encode release"),
        log_file = serde_json::to_string(log_file).expect("encode log"),
    );
    fs::write(&fake_worker, script).expect("write paused-stdin worker");
    fake_worker
}

#[tokio::test]
async fn queued_cancel_before_stdin_write_never_dispatches_to_worker() {
    let dir = tempdir().expect("tempdir");
    let auth = dir.path().join("pi-auth.sqlite");
    fs::write(&auth, "").expect("placeholder auth");
    let release = dir.path().join("release-stdin");
    let log_file = dir.path().join("seen.log");
    let fake_worker = write_paused_stdin_worker(dir.path(), &release, &log_file);

    let worker = ModelWorker::for_script_with_loopback(fake_worker.clone());
    let config = ModelBridgeConfig::new(
        &fake_worker,
        "xai",
        "m",
        &auth,
        Some(r#"{"id":"m"}"#.to_owned()),
        Some(crate::ReasoningLevel::High),
    )
    .expect("config");
    let cap = NonZeroU32::new(1024).expect("non-zero");
    let cancel_none = CancellationToken::new();

    // Request 1: 2 MiB payload fills the OS pipe while worker stdin is paused,
    // blocking the writer task inside `write_all` after claiming request 1.
    let big_payload = format!(
        r#"{{"system_prompt":"{}","messages":[],"tools":[]}}"#,
        "a".repeat(2 * 1024 * 1024)
    );
    let mut stream1 = worker
        .open_stream(&config, cap, big_payload.as_bytes(), &cancel_none)
        .await
        .expect("queue stream 1");
    let gen1 = worker.active_generation().await.expect("worker started");

    // Yield briefly so the writer task pops stream 1 and blocks in `write_all`.
    // Even if stream 1 wasn't popped yet, stream 2 is guaranteed behind it in `stdin_rx`.
    let small_payload = br#"{"system_prompt":"second","messages":[],"tools":[]}"#;
    let mut stream2 = worker
        .open_stream(&config, cap, small_payload, &cancel_none)
        .await
        .expect("queue stream 2");

    // Cancel stream 2 while it is still queued behind stream 1: must return
    // immediately (far below the 5 s cleanup timeout) and NOT kill the worker.
    let started = std::time::Instant::now();
    stream2.cancel_and_wait().await;
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "queued cancel must settle immediately without waiting 5s"
    );
    assert_eq!(
        worker.active_generation().await,
        Some(gen1),
        "queued cancel must not kill the shared worker"
    );

    // Now let the worker read stdin and complete stream 1.
    fs::write(&release, "go").expect("release worker stdin");
    let mut saw_completed = false;
    while let Some(frame) = stream1.next_frame().await {
        match frame.expect("stream 1 frame") {
            super::StreamWorkerFrame::Record { value, .. } => {
                if value.to_string().contains("ok-1") {
                    saw_completed = true;
                }
            }
            super::StreamWorkerFrame::End => break,
        }
    }
    assert!(saw_completed, "stream 1 must complete on the same worker");
    assert_eq!(worker.active_generation().await, Some(gen1));

    // Prove worker.js NEVER received request 2 or cancel 2.
    let seen = fs::read_to_string(&log_file).expect("read seen log");
    assert_eq!(seen.trim(), "request:1");
}
