use std::{
    fs,
    num::NonZeroU32,
    path::{Path, PathBuf},
};

use super::*;
use crate::{LocalHost, LocalHostAdapters, LocalModelConfiguration};

#[test]
fn sqlite_change_counter_tracks_in_place_transactions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("creds.sqlite");
    let conn = rusqlite::Connection::open(&path).expect("open sqlite");
    conn.execute_batch(
        "PRAGMA journal_mode = DELETE;
         CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);",
    )
    .expect("schema");
    let first = stat_credential_store(&path).expect("first stat");
    conn.execute("INSERT INTO kv (k, v) VALUES ('a', '1111')", [])
        .expect("insert");
    let second = stat_credential_store(&path).expect("second stat");
    conn.execute("UPDATE kv SET v = '2222' WHERE k = 'a'", [])
        .expect("update same length");
    let third = stat_credential_store(&path).expect("third stat");

    assert!(first.sqlite_change_counter.is_some());
    assert_ne!(first.sqlite_change_counter, second.sqlite_change_counter);
    assert_ne!(second.sqlite_change_counter, third.sqlite_change_counter);
    assert_eq!(second.file.len, third.file.len);
}

#[test]
fn description_cache_enforces_lru_capacity() {
    let mut cache = DescriptionCache::default();
    let fp = DescribeFingerprint {
        bridge: BasicFileFingerprint {
            len: 1,
            modified: None,
            #[cfg(unix)]
            dev: 1,
            #[cfg(unix)]
            ino: 1,
            #[cfg(unix)]
            ctime: 0,
            #[cfg(unix)]
            ctime_nsec: 0,
        },
        credentials: CredentialFingerprint {
            file: BasicFileFingerprint {
                len: 1,
                modified: None,
                #[cfg(unix)]
                dev: 1,
                #[cfg(unix)]
                ino: 2,
                #[cfg(unix)]
                ctime: 0,
                #[cfg(unix)]
                ctime_nsec: 0,
            },
            sqlite_change_counter: Some(1),
            wal: None,
        },
        openrouter_routing: None,
    };
    let desc = BridgeDescription {
        context_window_tokens: 1000,
        max_output_tokens: 100,
        model_binding_id: "0".repeat(64),
        model_spec: "{}".to_owned(),
        reasoning_level: ReasoningLevel::High,
    };
    for i in 0..=MAX_DESCRIPTION_ENTRIES {
        let key = DescriptionKey {
            provider: "xai".to_owned(),
            model: Some(format!("m-{i}")),
            model_spec: None,
            reasoning: None,
        };
        cache.insert(key, fp.clone(), desc.clone());
    }
    assert_eq!(cache.entries.len(), MAX_DESCRIPTION_ENTRIES);
    let evicted = DescriptionKey {
        provider: "xai".to_owned(),
        model: Some("m-0".to_owned()),
        model_spec: None,
        reasoning: None,
    };
    assert!(cache.get(&evicted, &fp).is_none());
}

/// Writes a `main.js` + sibling `worker.js` pair matching the managed-worker
/// contract so `ModelRuntime::new(&main)` enables both persistent execution
/// and fingerprint-invalidated caching through the real production path.
fn write_counting_managed_worker(
    dir: &Path,
    catalog_counter: &Path,
    describe_counter: &Path,
) -> PathBuf {
    let main = dir.join("main.js");
    let worker = dir.join("worker.js");
    fs::write(&main, "process.exit(2);\n").expect("write main.js placeholder");
    let source = format!(
        r#"
const {{ createHash }} = require("node:crypto");
const {{ existsSync, readFileSync, writeFileSync }} = require("node:fs");
const bump = (file) => {{
  const count = existsSync(file) ? Number(readFileSync(file, "utf8")) : 0;
  writeFileSync(file, String(count + 1));
  return count + 1;
}};
process.stdout.write(JSON.stringify({{ type: "ready", protocol: 1 }}) + "\n");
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
    const cmd = JSON.parse(line);
    if (cmd.type !== "request") continue;
    if (cmd.action === "catalog") {{
      const call = bump({catalog});
      process.stdout.write(JSON.stringify({{
        type: "envelope",
        id: cmd.id,
        envelope: {{
          ok: true,
          response: {{
            models: [{{
              id: "model-" + call,
              name: "Model " + call,
              reasoning_levels: ["high"],
              context_window_tokens: 100000,
              model_spec: {{ id: "model-" + call }}
            }}]
          }}
        }}
      }}) + "\n");
    }} else if (cmd.action === "describe") {{
      bump({describe});
      const spec = cmd.model_spec ?? JSON.stringify({{ id: cmd.model }});
      process.stdout.write(JSON.stringify({{
        type: "envelope",
        id: cmd.id,
        envelope: {{
          ok: true,
          response: {{
            context_window_tokens: 100000,
            max_output_tokens: 4096,
            model_spec: spec,
            model_binding_id: createHash("sha256").update(spec).digest("hex"),
            reasoning_level: cmd.reasoning ?? "high"
          }}
        }}
      }}) + "\n");
    }}
  }}
}});
"#,
        catalog = serde_json::to_string(catalog_counter).expect("encode catalog counter"),
        describe = serde_json::to_string(describe_counter).expect("encode describe counter"),
    );
    fs::write(&worker, source).expect("write counting worker.js");
    main
}

fn read_count(path: &Path) -> usize {
    if !path.exists() {
        return 0;
    }
    fs::read_to_string(path)
        .expect("read count")
        .trim()
        .parse()
        .expect("parse count")
}

#[tokio::test]
async fn catalog_cache_reuses_entries_invalidates_on_sqlite_write_and_bypasses_on_refresh() {
    let dir = tempfile::tempdir().expect("tempdir");
    let creds = dir.path().join("creds.sqlite");
    let cat_count = dir.path().join("cat-count");
    let desc_count = dir.path().join("desc-count");
    let bridge = write_counting_managed_worker(dir.path(), &cat_count, &desc_count);

    let conn = rusqlite::Connection::open(&creds).expect("open sqlite");
    conn.execute_batch(
        "PRAGMA journal_mode = DELETE;
         CREATE TABLE credentials (provider_id TEXT PRIMARY KEY, val TEXT NOT NULL);
         INSERT INTO credentials (provider_id, val) VALUES ('xai', 'aaaa');",
    )
    .expect("init sqlite");

    let runtime = ModelRuntime::new(&bridge);

    // 1. Cold miss calls the worker once.
    let first = runtime
        .discover_provider(&bridge, ModelProvider::Xai, &creds, DiscoveryMode::Cached)
        .await
        .expect("first catalog");
    assert_eq!(first[0].id(), "model-1");
    assert_eq!(read_count(&cat_count), 1);

    // 2. Cached hit reuses without calling the worker again.
    let second = runtime
        .discover_provider(&bridge, ModelProvider::Xai, &creds, DiscoveryMode::Cached)
        .await
        .expect("cached catalog");
    assert_eq!(second[0].id(), "model-1");
    assert_eq!(read_count(&cat_count), 1);

    // 3. Same-length in-place SQLite transaction increments change counter -> auto-invalidates.
    conn.execute(
        "UPDATE credentials SET val = 'bbbb' WHERE provider_id = 'xai'",
        [],
    )
    .expect("mutate sqlite");
    let third = runtime
        .discover_provider(&bridge, ModelProvider::Xai, &creds, DiscoveryMode::Cached)
        .await
        .expect("invalidated catalog");
    assert_eq!(third[0].id(), "model-2");
    assert_eq!(read_count(&cat_count), 2);

    // 4. Explicit refresh bypasses cache and updates it for subsequent cached reads.
    let fourth = runtime
        .discover_provider(&bridge, ModelProvider::Xai, &creds, DiscoveryMode::Refresh)
        .await
        .expect("refreshed catalog");
    assert_eq!(fourth[0].id(), "model-3");
    assert_eq!(read_count(&cat_count), 3);

    let fifth = runtime
        .discover_provider(&bridge, ModelProvider::Xai, &creds, DiscoveryMode::Cached)
        .await
        .expect("post-refresh cached catalog");
    assert_eq!(fifth[0].id(), "model-3");
    assert_eq!(read_count(&cat_count), 3);
}

#[tokio::test]
async fn describe_cache_reuses_and_invalidates_on_openrouter_routing_change() {
    let dir = tempfile::tempdir().expect("tempdir");
    let creds = dir.path().join("creds.sqlite");
    let cat_count = dir.path().join("cat-count");
    let desc_count = dir.path().join("desc-count");
    let bridge = write_counting_managed_worker(dir.path(), &cat_count, &desc_count);
    fs::write(&creds, "placeholder").expect("write creds");

    let runtime = ModelRuntime::new(&bridge);
    let make_config = || {
        ModelBridgeConfig::new(
            &bridge,
            ModelProvider::OpenRouter.as_str(),
            "test-model",
            &creds,
            Some(r#"{"id":"test-model"}"#.to_owned()),
            Some(ReasoningLevel::High),
        )
        .expect("config")
    };
    let cap = NonZeroU32::new(8192).expect("non-zero");

    // 1. Cold describe calls the worker once.
    let m1 = runtime
        .load_model(make_config(), cap)
        .await
        .expect("first describe");
    assert_eq!(read_count(&desc_count), 1);

    // 2. Identical inputs + unchanged files hit DescriptionCache.
    let m2 = runtime
        .load_model(make_config(), cap)
        .await
        .expect("cached describe");
    assert_eq!(m1.binding_id(), m2.binding_id());
    assert_eq!(read_count(&desc_count), 1);

    // 3. Creating openrouter-routing.json beside creds invalidates OpenRouter describe cache.
    let routing = dir.path().join(OPENROUTER_ROUTING_FILE);
    fs::write(&routing, r#"{"test-model":{"order":["provider-a"]}}"#).expect("write routing");
    let _ = runtime
        .load_model(make_config(), cap)
        .await
        .expect("re-described after routing file created");
    assert_eq!(read_count(&desc_count), 2);
}

#[tokio::test]
async fn discover_models_for_runs_providers_concurrently_and_preserves_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    let creds = dir.path().join("creds.sqlite");
    let bridge = dir.path().join("rendezvous-bridge.mjs");
    fs::write(&creds, "placeholder").expect("write creds");

    // Deterministic concurrency barrier: each provider announces arrival and
    // waits for the other provider before replying. Sequential execution would
    // time out instead of completing.
    let marker_dir = dir.path().join("markers");
    fs::create_dir(&marker_dir).expect("markers dir");
    let source = format!(
        r#"
import {{ existsSync, writeFileSync }} from "node:fs";
import {{ join }} from "node:path";
const dir = {marker_dir};
const provider = process.env.RENOA_MODEL_PROVIDER;
const peer = provider === "xai" ? "deepseek" : "xai";
writeFileSync(join(dir, provider + ".arrived"), "1");
const deadline = Date.now() + 5000;
while (!existsSync(join(dir, peer + ".arrived"))) {{
  if (Date.now() > deadline) {{
    process.stderr.write("timed out waiting for concurrent peer " + peer + "\n");
    process.exit(1);
  }}
  await new Promise((resolve) => setTimeout(resolve, 5));
}}
process.stdout.write(JSON.stringify({{
  ok: true,
  response: {{
    models: [{{
      id: provider + "-m",
      name: provider,
      reasoning_levels: ["high"],
      context_window_tokens: 100000,
      model_spec: {{ id: provider + "-m" }}
    }}]
  }}
}}));
"#,
        marker_dir = serde_json::to_string(&marker_dir).expect("encode marker dir"),
    );
    fs::write(&bridge, source).expect("write rendezvous bridge");

    let host = LocalHost::new(
        &data,
        LocalModelConfiguration::new(
            &bridge,
            vec![ModelProvider::Xai, ModelProvider::DeepSeek],
            ModelProvider::Xai,
            "xai-m",
            &creds,
        ),
        LocalHostAdapters::default(),
    )
    .expect("host");

    let models = host
        .agent_creation_models()
        .await
        .expect("parallel discovery must pass rendezvous barrier");
    let ids: Vec<String> = models.iter().map(ModelChoice::selection_id).collect();
    assert_eq!(ids, vec!["xai/xai-m", "deepseek/deepseek-m"]);
}
