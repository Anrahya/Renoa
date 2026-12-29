use std::{os::unix::fs::PermissionsExt as _, sync::Arc};

use tempfile::tempdir;
use uuid::Uuid;

use super::{
    CreateNetworkSecret, NetworkSecretAuthFormat, NetworkSecretError, NetworkSecrets,
    host_matches_rule,
    store::SecretStore,
    validation::{RedactedSecret, host_matches_rule as validation_match},
};

fn auth_header(name: &str) -> NetworkSecretAuthFormat {
    NetworkSecretAuthFormat::Header {
        header_name: name.to_owned(),
    }
}

fn request(operation_id: Uuid, env: &str, hosts: Vec<&str>) -> CreateNetworkSecret {
    CreateNetworkSecret {
        operation_id,
        name: "Payments API".to_owned(),
        secret_value: "real-payments-secret".to_owned(),
        allowed_hosts: hosts.into_iter().map(str::to_owned).collect(),
        auth_format: auth_header("X-Api-Key"),
        placeholder_env_var: env.to_owned(),
    }
}

fn store_in(root: &std::path::Path) -> (SecretStore, std::path::PathBuf) {
    let directory = root.join("credentials");
    std::fs::create_dir_all(&directory).expect("credential directory");
    let path = directory.join("network-secrets.json");
    let store = SecretStore::initialize(path.clone()).expect("initialize store");
    (store, path)
}

#[test]
fn host_rules_are_fail_closed_and_wildcards_never_match_bare_or_lookalike_hosts() {
    assert!(host_matches_rule("API.Example.COM", "api.example.com"));
    assert!(host_matches_rule("a.example.com", "*.example.com"));
    assert!(host_matches_rule("a.b.example.com", "*.example.com"));
    assert!(!host_matches_rule("example.com", "*.example.com"));
    assert!(!host_matches_rule("evilexample.com", "*.example.com"));
    assert!(!host_matches_rule("a.example.com.evil", "*.example.com"));
    assert!(!host_matches_rule("*", "*.example.com"));
    assert!(host_matches_rule("2001:0db8::1", "2001:db8::1"));
    assert!(validation_match("127.0.0.1", "127.0.0.1"));
    assert!(host_matches_rule("a.example.com", " *.Example.COM "));
    assert!(!host_matches_rule("evil.com", "*.com"));
    assert!(!host_matches_rule("a.example.com", "*.example.com:443"));
    assert!(host_matches_rule("[2001:db8::1]", "2001:0db8::1"));
    assert!(!host_matches_rule("not a host", "*.example.com"));
}

#[test]
fn create_validates_every_field_before_writing_anything() {
    let root = tempdir().expect("temp root");
    let (store, path) = store_in(root.path());
    let operation_id = Uuid::new_v4();

    let invalid_host_sets: Vec<Vec<&str>> = vec![
        vec![],
        vec!["*"],
        vec!["*.com"],
        vec!["*.127.0.0.1"],
        vec!["*.*.example.com"],
        vec!["https://api.example.com"],
        vec!["api.example.com:443"],
        vec!["api.example.com/path"],
        vec!["api..example.com"],
        vec!["-api.example.com"],
        vec!["api.example.com."],
        vec!["api example.com"],
    ];
    for hosts in invalid_host_sets {
        let error = store
            .create(&request(operation_id, "MY_API_KEY", hosts.clone()))
            .expect_err("invalid host rules must fail");
        assert!(error.is_validation(), "{hosts:?}: {error}");
        assert!(!path.exists(), "{hosts:?} left a vault file");
    }

    let raw_host = "bad host secret-marker.example";
    let error = store
        .create(&request(operation_id, "MY_API_KEY", vec![raw_host]))
        .expect_err("invalid host must fail");
    assert!(!error.to_string().contains(raw_host), "{error}");

    for env in [
        "PATH",
        "HTTPS_PROXY",
        "LD_PRELOAD",
        "RENOA_FOO",
        "http_proxy",
        "1BAD",
        "bad-name",
        "",
    ] {
        let error = store
            .create(&request(operation_id, env, vec!["api.example.com"]))
            .expect_err("reserved or malformed env var must fail");
        assert!(error.is_validation(), "{env}: {error}");
        assert!(!path.exists(), "{env} left a vault file");
    }

    for secret in ["", "line\r\nHeader: x", "line\n", "nul\0byte"] {
        let mut bad = request(operation_id, "MY_API_KEY", vec!["api.example.com"]);
        bad.secret_value = secret.to_owned();
        let error = store.create(&bad).expect_err("malformed secret must fail");
        assert!(error.is_validation(), "{secret:?}: {error}");
        assert!(!path.exists());
    }
    let mut too_large = request(operation_id, "MY_API_KEY", vec!["api.example.com"]);
    too_large.secret_value = "x".repeat(16_385);
    assert!(store.create(&too_large).is_err());
    assert!(!path.exists());

    for bad_format in [
        auth_header("host"),
        auth_header("Content-Length"),
        auth_header("transfer-encoding"),
        auth_header("Bad Header"),
        NetworkSecretAuthFormat::Query {
            query_param: "a&b".to_owned(),
        },
        NetworkSecretAuthFormat::Query {
            query_param: String::new(),
        },
        NetworkSecretAuthFormat::Query {
            query_param: "a b".to_owned(),
        },
    ] {
        let mut bad = request(operation_id, "MY_API_KEY", vec!["api.example.com"]);
        bad.auth_format = bad_format;
        let error = store.create(&bad).expect_err("bad auth format must fail");
        assert!(error.is_validation(), "{error}");
        assert!(!path.exists());
    }

    for name in ["", "   ", "bad\nname"] {
        let mut bad = request(operation_id, "MY_API_KEY", vec!["api.example.com"]);
        bad.name = name.to_owned();
        assert!(store.create(&bad).is_err());
        assert!(!path.exists());
    }
    let mut bad = request(operation_id, "MY_API_KEY", vec!["api.example.com"]);
    bad.name = "x".repeat(121);
    assert!(store.create(&bad).is_err());
    assert!(!path.exists());

    assert_eq!(
        std::fs::read_dir(root.path().join("credentials"))
            .expect("dir")
            .count(),
        0
    );
}

#[test]
fn vault_is_private_normalizes_metadata_and_is_idempotent_without_leaking_secret_material() {
    let root = tempdir().expect("temp root");
    let (store, path) = store_in(root.path());
    let operation_id = Uuid::new_v4();
    let mut valid = request(
        operation_id,
        "MY_API_KEY",
        vec![
            " Api.Example.COM ",
            "*.Example.ORG",
            "127.0.0.1",
            "2001:DB8::1",
        ],
    );
    valid.name = "  Payments API  ".to_owned();
    valid.auth_format = auth_header("X-Api-Key");
    let (meta, records, _) = store.create(&valid).expect("create secret");
    assert_eq!(meta.name, "Payments API");
    assert_eq!(
        meta.allowed_hosts,
        vec![
            "api.example.com".to_owned(),
            "*.example.org".to_owned(),
            "127.0.0.1".to_owned(),
            "2001:db8::1".to_owned()
        ]
    );
    assert_eq!(
        meta.auth_format,
        NetworkSecretAuthFormat::Header {
            header_name: "x-api-key".to_owned()
        }
    );
    assert_eq!(meta.placeholder_env_var, "MY_API_KEY");
    assert_eq!(records.len(), 1);
    let placeholder = &records[0].placeholder_value;
    assert!(placeholder.starts_with("renoa_secret_"), "{placeholder}");
    assert_eq!(placeholder.len(), "renoa_secret_".len() + 32);
    assert!(
        placeholder["renoa_secret_".len()..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
    assert_ne!(placeholder, "real-payments-secret");
    assert_eq!(
        std::fs::metadata(&path)
            .expect("vault metadata")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(root.path().join("credentials"))
            .expect("dir metadata")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert!(renoa_home::credential_file_is_private(
        &path,
        &std::fs::symlink_metadata(&path).expect("vault metadata"),
        None
    ));

    let meta_json = serde_json::to_value(&meta).expect("meta json");
    assert!(meta_json.get("secret_value").is_none());
    assert!(meta_json.get("placeholder_value").is_none());
    assert!(!meta_json.to_string().contains("real-payments-secret"));
    assert!(!meta_json.to_string().contains("renoa_secret_"));

    let (replay, replay_records, _) = store.create(&valid).expect("idempotent replay");
    assert_eq!(replay, meta);
    assert_eq!(replay_records.len(), 1);
    assert_eq!(replay_records[0].placeholder_value, *placeholder);

    let mut changed = valid.clone();
    changed.name = "Changed".to_owned();
    let reuse = store
        .create(&changed)
        .expect_err("operation reuse conflict");
    match reuse {
        NetworkSecretError::Conflict { code, .. } => assert_eq!(code, "operation_reused"),
        other => panic!("unexpected error: {other}"),
    }
    let mut duplicate_env = request(Uuid::new_v4(), "MY_API_KEY", vec!["api.example.com"]);
    duplicate_env.name = "Another".to_owned();
    duplicate_env.secret_value = "another-secret".to_owned();
    let env_conflict = store
        .create(&duplicate_env)
        .expect_err("duplicate env conflict");
    match env_conflict {
        NetworkSecretError::Conflict { code, .. } => {
            assert_eq!(code, "placeholder_env_var_conflict");
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(store.list_records().expect("list").len(), 1);
}

#[test]
fn delete_is_atomic_and_idempotent() {
    let root = tempdir().expect("temp root");
    let (store, path) = store_in(root.path());
    let (meta, _, _) = store
        .create(&request(
            Uuid::new_v4(),
            "MY_API_KEY",
            vec!["api.example.com"],
        ))
        .expect("create");
    let (deleted, records) = store.delete(meta.id).expect("delete");
    assert!(deleted);
    assert!(records.is_empty());
    assert!(!path.exists());
    assert!(store.list_records().expect("list").is_empty());
    let (deleted_again, _) = store.delete(meta.id).expect("delete again");
    assert!(!deleted_again);
    let (deleted_absent, _) = store.delete(Uuid::new_v4()).expect("delete absent");
    assert!(!deleted_absent);
}

#[test]
fn vault_refuses_world_readable_and_symlinked_files_cleanly() {
    let root = tempdir().expect("temp root");
    let (store, path) = store_in(root.path());
    let (meta, _, _) = store
        .create(&request(
            Uuid::new_v4(),
            "MY_API_KEY",
            vec!["api.example.com"],
        ))
        .expect("create");
    assert_eq!(store.list_records().expect("list").len(), 1);

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
        .expect("make world readable");
    let error = store
        .list_records()
        .expect_err("world-readable vault must be refused");
    assert!(matches!(error, NetworkSecretError::Storage(_)), "{error}");
    let error = store
        .create(&request(
            Uuid::new_v4(),
            "OTHER_KEY",
            vec!["api.example.com"],
        ))
        .expect_err("create must refuse world-readable vault");
    assert!(matches!(error, NetworkSecretError::Storage(_)), "{error}");

    let target = root.path().join("target.json");
    std::fs::write(&target, b"{}").expect("target vault");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600))
        .expect("private target");
    std::fs::remove_file(&path).expect("remove vault");
    std::os::unix::fs::symlink(&target, &path).expect("symlink vault");
    let error = store
        .list_records()
        .expect_err("symlink vault must be refused");
    assert!(matches!(error, NetworkSecretError::Storage(_)), "{error}");
    assert_eq!(std::fs::read(&target).expect("target untouched"), b"{}");
    assert_eq!(meta.placeholder_env_var, "MY_API_KEY");
}

#[test]
fn redacted_secret_debug_never_prints_its_value() {
    let secret = RedactedSecret::new("super-secret-value".to_owned());
    assert_eq!(format!("{secret:?}"), "[REDACTED]");
    assert!(!format!("{secret:?}").contains("super-secret"));
    let request = request(Uuid::new_v4(), "MY_API_KEY", vec!["api.example.com"]);
    assert!(!format!("{request:?}").contains("real-payments-secret"));
}

#[tokio::test]
async fn coordinator_starts_owns_and_cleans_up_the_loopback_proxy_and_environment() {
    let root = tempdir().expect("temp root");
    let home = renoa_home::RenoaHome::at(root.path().join("home")).expect("home");
    home.initialize().expect("initialize home");
    let secrets = NetworkSecrets::initialize(&home).expect("network secrets");
    assert!(
        secrets
            .child_environment()
            .await
            .expect("environment")
            .is_none()
    );
    let meta = secrets
        .create(request(
            Uuid::new_v4(),
            "MY_API_KEY",
            vec!["api.example.com", "*.example.org"],
        ))
        .await
        .expect("create");
    let environment = secrets
        .child_environment()
        .await
        .expect("environment")
        .expect("active environment");
    let vars: std::collections::HashMap<_, _> = environment
        .vars()
        .iter()
        .map(|(key, value)| (key.as_str(), value.to_string_lossy().into_owned()))
        .collect();
    let placeholder = vars.get("MY_API_KEY").expect("placeholder env var");
    assert!(placeholder.starts_with("renoa_secret_"));
    let proxy = vars.get("HTTPS_PROXY").expect("HTTPS_PROXY");
    assert!(proxy.starts_with("http://127.0.0.1:"), "{proxy}");
    assert_eq!(vars.get("HTTP_PROXY"), Some(proxy));
    assert_eq!(
        vars.get("NO_PROXY").map(String::as_str),
        Some("127.0.0.1,localhost,::1")
    );
    let ca_path = std::path::PathBuf::from(vars.get("SSL_CERT_FILE").expect("SSL_CERT_FILE"));
    assert_eq!(
        vars.get("CURL_CA_BUNDLE"),
        Some(&ca_path.to_string_lossy().into_owned())
    );
    let ca_text = std::fs::read_to_string(&ca_path).expect("CA bundle");
    assert!(ca_text.contains("-----BEGIN CERTIFICATE-----"));
    assert!(ca_text.contains("-----END CERTIFICATE-----"));
    assert!(!ca_text.contains("PRIVATE KEY"));
    assert_eq!(
        std::fs::metadata(&ca_path)
            .expect("CA metadata")
            .permissions()
            .mode()
            & 0o777,
        0o644
    );
    assert!(!environment.scrubber().scrub_text("x").is_empty());

    assert!(!secrets.delete(meta.id).await.expect("delete").eq(&false));
    assert!(
        !ca_path.exists(),
        "last delete stops proxy and removes CA bundle"
    );
    assert!(
        secrets
            .child_environment()
            .await
            .expect("environment")
            .is_none()
    );
    secrets.shutdown().await;
}

fn state_directory_has_ca(home: &renoa_home::RenoaHome) -> bool {
    let state = home.path().join("state");
    std::fs::read_dir(state).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("network-secrets-ca-")
        })
    })
}

#[tokio::test]
async fn concurrent_create_delete_converge_vault_snapshot_and_proxy_state() {
    let root = tempdir().expect("temp root");
    let home = renoa_home::RenoaHome::at(root.path().join("home")).expect("home");
    home.initialize().expect("initialize home");
    let secrets = Arc::new(NetworkSecrets::initialize(&home).expect("network secrets"));
    assert!(secrets.child_environment().await.expect("env").is_none());

    let mut creates = Vec::new();
    for index in 0..12_u32 {
        let secrets = Arc::clone(&secrets);
        creates.push(tokio::spawn(async move {
            let env = format!("CONCURRENT_{index:02}");
            let meta = secrets
                .create(request(Uuid::new_v4(), &env, vec!["api.example.com"]))
                .await
                .expect("concurrent create");
            if index == 11 {
                return Some(meta.id);
            }
            tokio::task::yield_now().await;
            assert!(secrets.delete(meta.id).await.expect("concurrent delete"));
            None
        }));
    }
    let mut survivor = None;
    for task in creates {
        if let Some(id) = task.await.expect("create task") {
            survivor = Some(id);
        }
    }
    let survivor = survivor.expect("one survivor");
    let vault_ids: Vec<Uuid> = secrets
        .store
        .list_records()
        .expect("vault records")
        .iter()
        .map(|record| record.id)
        .collect();
    assert_eq!(vault_ids, vec![survivor]);
    let snapshot_ids: Vec<Uuid> = secrets
        .current_snapshot()
        .expect("snapshot")
        .secrets
        .iter()
        .map(|record| record.id)
        .collect();
    assert_eq!(snapshot_ids, vault_ids);
    let listed_ids: Vec<Uuid> = secrets
        .list()
        .await
        .expect("list")
        .iter()
        .map(|meta| meta.id)
        .collect();
    assert_eq!(listed_ids, vault_ids);
    let environment = secrets
        .child_environment()
        .await
        .expect("environment")
        .expect("active environment");
    assert!(
        environment
            .vars()
            .iter()
            .any(|(key, _)| key == "CONCURRENT_11"),
        "survivor placeholder env should be injected"
    );
    {
        let state = secrets.lifecycle.lock().await;
        assert!(!state.closed);
        let handle = state.proxy.as_ref().expect("proxy active");
        assert!(handle.info().ca_bundle_path.exists());
    }
    assert!(state_directory_has_ca(&home));

    let mut deletes = Vec::new();
    for _ in 0..8 {
        let secrets = Arc::clone(&secrets);
        deletes.push(tokio::spawn(async move {
            secrets.delete(survivor).await.expect("concurrent delete")
        }));
    }
    let mut deleted_count = 0;
    for task in deletes {
        if task.await.expect("delete task") {
            deleted_count += 1;
        }
    }
    assert_eq!(deleted_count, 1);
    assert!(secrets.store.list_records().expect("vault").is_empty());
    assert!(secrets.current_snapshot().expect("snapshot").is_empty());
    assert!(secrets.list().await.expect("list").is_empty());
    assert!(secrets.child_environment().await.expect("env").is_none());
    {
        let state = secrets.lifecycle.lock().await;
        assert!(!state.closed);
        assert!(state.proxy.is_none(), "last delete stops the proxy");
    }
    assert!(!state_directory_has_ca(&home));
}

#[tokio::test]
async fn shutdown_marks_closed_and_prevents_proxy_relaunch() {
    let root = tempdir().expect("temp root");
    let home = renoa_home::RenoaHome::at(root.path().join("home")).expect("home");
    home.initialize().expect("initialize home");
    let secrets = NetworkSecrets::initialize(&home).expect("network secrets");
    let meta = secrets
        .create(request(
            Uuid::new_v4(),
            "BEFORE_SHUTDOWN",
            vec!["api.example.com"],
        ))
        .await
        .expect("create");
    assert!(secrets.child_environment().await.expect("env").is_some());
    assert!(state_directory_has_ca(&home));
    secrets.shutdown().await;
    assert!(!state_directory_has_ca(&home));
    assert!(
        secrets
            .create(request(
                Uuid::new_v4(),
                "AFTER_SHUTDOWN",
                vec!["api.example.com"],
            ))
            .await
            .is_err()
    );
    assert!(secrets.delete(meta.id).await.is_err());
    assert!(secrets.child_environment().await.is_err());
    {
        let state = secrets.lifecycle.lock().await;
        assert!(state.closed);
        assert!(state.proxy.is_none());
    }
    assert!(!state_directory_has_ca(&home));
    assert_eq!(secrets.list().await.expect("list").len(), 1);
}
