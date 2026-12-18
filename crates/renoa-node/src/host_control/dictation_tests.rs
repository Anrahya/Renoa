use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use aws_lc_rs::{encoding::AsDer as _, rsa};
use axum::{Router, routing::post};
use base64::{Engine as _, engine::general_purpose};
use serde_json::Value;
use tempfile::TempDir;
use tokio::net::TcpListener;

use super::{DictationControl, TokenError, token, validate_token_uri};

fn test_pkcs8_pem() -> String {
    let key =
        rsa::PrivateDecryptingKey::generate(rsa::KeySize::Rsa2048).expect("generate test RSA key");
    let der = key.as_der().expect("PKCS#8 DER");
    let b64 = general_purpose::STANDARD.encode(der.as_ref());
    format!("-----BEGIN PRIVATE KEY-----\n{b64}\n-----END PRIVATE KEY-----\n")
}

#[test]
fn validate_token_uri_rejects_userinfo_and_untrusted_hosts() {
    assert!(validate_token_uri("https://oauth2.googleapis.com/token").is_ok());
    assert!(validate_token_uri("http://127.0.0.1:8080/token").is_ok());
    assert!(validate_token_uri("http://localhost:80@attacker.example/token").is_err());
    assert!(validate_token_uri("https://oauth2.googleapis.com@attacker.example/token").is_err());
    assert!(validate_token_uri("https://attacker.example/token").is_err());
    assert!(validate_token_uri("http://169.254.169.254/latest/meta-data").is_err());
}

#[tokio::test]
async fn missing_service_account_returns_missing() {
    let dir = TempDir::new().expect("temp dir");
    let control = DictationControl::open(dir.path()).expect("open control");
    assert!(matches!(control.mint().await, Err(TokenError::Missing)));
}

#[tokio::test]
async fn world_readable_service_account_is_refused() {
    let dir = TempDir::new().expect("temp dir");
    let creds = dir.path().join("credentials");
    fs::create_dir_all(&creds).expect("creds dir");
    let file = creds.join("vertex-service-account.json");
    fs::write(
        &file,
        serde_json::json!({
            "client_email": "test@renoa-vertex.iam.gserviceaccount.com",
            "private_key": test_pkcs8_pem(),
            "project_id": "renoa-vertex",
        })
        .to_string(),
    )
    .expect("write key");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).expect("chmod 0644");

    let control = DictationControl::open(dir.path()).expect("open control");
    assert!(matches!(control.mint().await, Err(TokenError::Config(_))));
}

#[tokio::test]
async fn mints_caches_rotates_and_serves_host_token_reply() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_for_route = Arc::clone(&hits);
    let app = Router::new().route(
        "/token",
        post(move |body: String| {
            let hits = Arc::clone(&hits_for_route);
            async move {
                assert!(
                    body.contains(
                        "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion="
                    ),
                    "unexpected form body: {body}"
                );
                let assertion = body.split("assertion=").nth(1).expect("assertion");
                assert_eq!(assertion.split('.').count(), 3, "JWT has 3 parts");
                let call = hits.fetch_add(1, Ordering::SeqCst) + 1;
                format!(r#"{{"access_token":"ya29.test-token-{call}","expires_in":3600}}"#)
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });

    let dir = TempDir::new().expect("temp dir");
    let control = DictationControl::open(dir.path()).expect("open control");

    // Unconfigured Host returns 404 dictation_unconfigured.
    let missing = token(&control).await;
    assert_eq!(missing.status, 404);
    let missing_json: Value = serde_json::from_str(&missing.body).expect("error json");
    assert_eq!(missing_json["code"], "dictation_unconfigured");

    let creds = dir.path().join("credentials");
    fs::create_dir_all(&creds).expect("creds dir");
    let file = creds.join("vertex-service-account.json");
    let write_sa = |pem: String| {
        fs::write(
            &file,
            serde_json::json!({
                "client_email": "renoa-vertex@renoa-vertex.iam.gserviceaccount.com",
                "private_key": pem,
                "project_id": "renoa-vertex",
                "token_uri": format!("http://{addr}/token"),
            })
            .to_string(),
        )
        .expect("write key");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).expect("chmod 0600");
    };
    write_sa(test_pkcs8_pem());

    // First endpoint call mints a token without ASR-biasing vocabulary terms.
    let reply1 = token(&control).await;
    assert_eq!(reply1.status, 200);
    let json1: Value = serde_json::from_str(&reply1.body).expect("reply json");
    assert_eq!(json1["access_token"], "ya29.test-token-1");
    assert_eq!(json1["project_id"], "renoa-vertex");
    assert_eq!(json1["location"], "eu");
    assert_eq!(json1["model"], "gemini-transcribe-live-1");
    assert!(
        json1["expires_at_ms"].as_u64().is_some_and(|exp| exp > 0),
        "token reply must include expires_at_ms for client-side caching"
    );
    assert_eq!(
        json1["ws_url"],
        "wss://aiplatform.eu.rep.googleapis.com/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent"
    );
    assert!(
        json1.get("vocabulary").is_none(),
        "token reply must not send vocabulary biasing lists"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // Second call hits the in-memory cache.
    let reply2 = token(&control).await;
    assert_eq!(reply2.status, 200);
    let json2: Value = serde_json::from_str(&reply2.body).expect("reply json");
    assert_eq!(json2["access_token"], "ya29.test-token-1");
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // Rotating the private key under the same email invalidates the cache.
    write_sa(test_pkcs8_pem());
    let reply3 = token(&control).await;
    assert_eq!(reply3.status, 200);
    let json3: Value = serde_json::from_str(&reply3.body).expect("reply json");
    assert_eq!(json3["access_token"], "ya29.test-token-2");
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    server.abort();
}
