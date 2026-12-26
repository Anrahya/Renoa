//! End-to-end HTTP and cryptographic proof tests for QR device pairing.

use std::{
    collections::HashMap,
    path::Path,
    time::{Duration, SystemTime},
};

use aws_lc_rs::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use renoa_control::{BrowserSessions, Coordinator};
use renoa_protocol::PrincipalId;
use renoa_rcp_wire::{
    ApprovedCredentials, DEVICE_PAIR_PATH, DEVICE_PAIRINGS_PATH, DevicePairingToken,
    DeviceRequestProof, PairDeviceRequest, RequestingDevice, device_pair_message,
};
use reqwest::{StatusCode, header};
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

struct TestPhoneKey {
    pair: EcdsaKeyPair,
    public_key: String,
}

impl TestPhoneKey {
    fn generate() -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .expect("generate P-256 key");
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref())
            .expect("parse P-256 key");
        let public_key = URL_SAFE_NO_PAD.encode(pair.public_key().as_ref());
        Self { pair, public_key }
    }

    fn sign(&self, message: &[u8]) -> String {
        let rng = SystemRandom::new();
        let sig = self.pair.sign(&rng, message).expect("sign message");
        URL_SAFE_NO_PAD.encode(sig.as_ref())
    }
}

async fn pair_browser_cookie(
    http: &reqwest::Client,
    path: &Path,
    base: &str,
    origin: &str,
    principal: PrincipalId,
) -> String {
    let sessions = BrowserSessions::open(path).expect("browser sessions");
    let browser_token = sessions
        .create_pairing(principal, SystemTime::now() + Duration::from_mins(5))
        .await
        .expect("browser pairing");
    let paired_browser = http
        .post(format!("{base}/v1/identity/pair"))
        .header(header::ORIGIN, origin)
        .json(&serde_json::json!({
            "pairingToken": browser_token,
            "browserNonce": "11".repeat(32),
        }))
        .send()
        .await
        .expect("pair browser");
    assert_eq!(paired_browser.status(), StatusCode::OK);
    paired_browser
        .headers()
        .get(header::SET_COOKIE)
        .expect("session cookie")
        .to_str()
        .expect("cookie header")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned()
}

async fn post_redeem(
    http: &reqwest::Client,
    base: &str,
    token: DevicePairingToken,
    phone: &TestPhoneKey,
    label: &str,
    signed_origin: &str,
) -> reqwest::Response {
    let proof = phone.sign(&device_pair_message(signed_origin, token.expose()));
    http.post(format!("{base}{DEVICE_PAIR_PATH}"))
        .json(&PairDeviceRequest {
            pairing_token: token,
            surface: "android".to_owned(),
            device: RequestingDevice {
                public_key: phone.public_key.clone(),
                label: label.to_owned(),
            },
            device_proof: DeviceRequestProof::new(proof),
        })
        .send()
        .await
        .expect("redeem request")
}

#[tokio::test]
async fn browser_mints_qr_and_phone_redeems_with_signed_origin_proof() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("control.sqlite3");
    let origin = "http://localhost:8080";
    let principal = PrincipalId::new();
    let coordinator =
        Coordinator::open_with_passkeys(&path, "localhost", origin).expect("coordinator");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let shutdown = CancellationToken::new();
    let server = tokio::spawn(coordinator.serve(listener, shutdown.clone()));

    let http = reqwest::Client::new();
    let unauth = http
        .post(format!("{base}{DEVICE_PAIRINGS_PATH}"))
        .header(header::ORIGIN, origin)
        .send()
        .await
        .expect("unauth request");
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let cookie = pair_browser_cookie(&http, &path, &base, origin, principal).await;
    let cross_origin = http
        .post(format!("{base}{DEVICE_PAIRINGS_PATH}"))
        .header(header::ORIGIN, "https://evil.example")
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .expect("cross-origin");
    assert_eq!(cross_origin.status(), StatusCode::UNAUTHORIZED);

    let created = http
        .post(format!("{base}{DEVICE_PAIRINGS_PATH}"))
        .header(header::ORIGIN, origin)
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .expect("create pairing");
    assert_eq!(created.status(), StatusCode::OK);
    assert_eq!(
        created
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let payload: serde_json::Value = created.json().await.expect("json");
    assert!(payload["qr"]["size"].as_u64().expect("qr size") >= 21);
    let parsed_uri = url::Url::parse(payload["uri"].as_str().expect("uri")).expect("renoa uri");
    assert_eq!(parsed_uri.scheme(), "renoa");
    assert_eq!(parsed_uri.host_str(), Some("pair"));
    let pairs: HashMap<_, _> = parsed_uri.query_pairs().into_owned().collect();
    assert_eq!(pairs.get("origin").map(String::as_str), Some(origin));
    let token = DevicePairingToken::new(pairs.get("code").expect("code param").clone());

    let phone = TestPhoneKey::generate();
    let bad_resp = post_redeem(
        &http,
        &base,
        token.clone(),
        &phone,
        "Pixel 9",
        "https://wrong.example",
    )
    .await;
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

    let redeem = post_redeem(&http, &base, token.clone(), &phone, "Pixel 9", origin).await;
    assert_eq!(redeem.status(), StatusCode::OK);
    let approved: ApprovedCredentials = redeem.json().await.expect("credentials");
    assert_eq!(approved.credentials.credential.expose().len(), 64);

    let intruder = TestPhoneKey::generate();
    let stolen = post_redeem(&http, &base, token, &intruder, "Intruder", origin).await;
    assert_eq!(stolen.status(), StatusCode::UNAUTHORIZED);

    shutdown.cancel();
    server.await.expect("join").expect("serve exit");
}
