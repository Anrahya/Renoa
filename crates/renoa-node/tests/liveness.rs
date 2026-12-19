use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures_util::{SinkExt as _, StreamExt as _};
use renoa_local::{LocalHost, LocalHostAdapters, LocalModelConfiguration, ModelProvider};
use renoa_node::RenoaNode;
use renoa_rcp_wire::{
    DeviceCredential, DeviceCredentials, DeviceId, JSON_WS_VERSION, ServerMessage,
};
use tempfile::TempDir;
use tokio::{net::TcpListener, sync::Notify, time::timeout};
use tokio_tungstenite::{accept_async, tungstenite::Message};
use tokio_util::sync::CancellationToken;

fn open_minimal_host(dir: &TempDir) -> Arc<LocalHost> {
    let data = dir.path().join("host");
    let bridge = dir.path().join("bridge.mjs");
    let credentials = dir.path().join("credentials.sqlite3");
    fs::write(&bridge, "").expect("write bridge placeholder");
    fs::write(&credentials, "").expect("write credential placeholder");
    Arc::new(
        LocalHost::new(
            data,
            LocalModelConfiguration::new(
                bridge,
                vec![ModelProvider::Xai],
                ModelProvider::Xai,
                "fixture-model",
                credentials,
            ),
            LocalHostAdapters::default(),
        )
        .expect("assemble local Host"),
    )
}

#[tokio::test]
async fn node_sends_keepalive_pings_and_reconnects_after_coordinator_silence() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("ws://{}/connect", listener.local_addr().expect("addr"));
    let first_connected = Arc::new(Notify::new());
    let first_connected_tx = Arc::clone(&first_connected);
    let pong_sent = Arc::new(Notify::new());
    let pong_sent_tx = Arc::clone(&pong_sent);
    let saw_ping = Arc::new(AtomicUsize::new(0));
    let saw_ping_srv = Arc::clone(&saw_ping);
    let reconnected = Arc::new(Notify::new());
    let reconnected_tx = Arc::clone(&reconnected);

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept first");
        let mut ws = accept_async(stream).await.expect("upgrade first");
        let _ = ws.next().await; // Authenticate
        let auth_ok = serde_json::to_string(&ServerMessage::Authenticated {
            version: JSON_WS_VERSION,
        })
        .expect("encode auth");
        ws.send(Message::Text(auth_ok.into()))
            .await
            .expect("send auth");
        let _ = ws.next().await; // AdvertiseTargets
        let _ = ws.next().await; // ServeHostControl
        first_connected_tx.notify_one();

        while let Some(Ok(frame)) = ws.next().await {
            if let Message::Ping(payload) = frame {
                saw_ping_srv.fetch_add(1, Ordering::SeqCst);
                ws.send(Message::Pong(payload)).await.expect("send pong");
                pong_sent_tx.notify_one();
                break;
            }
        }
        // Hold first socket silently open without reading or replying to further pings.
        let _held = ws;
        let (_stream2, _) = listener.accept().await.expect("accept reconnect");
        reconnected_tx.notify_one();
    });

    let dir = TempDir::new().expect("tempdir");
    let host = open_minimal_host(&dir);
    let credentials = DeviceCredentials {
        device_id: DeviceId::new(),
        credential: DeviceCredential::new("secret"),
    };
    let node = RenoaNode::open(url, credentials, host).expect("open node");
    let shutdown = CancellationToken::new();
    let node_shutdown = shutdown.clone();
    let node_task = tokio::spawn(async move { node.run(node_shutdown).await });

    first_connected.notified().await;
    // Advance 31s: node sends keepalive Ping, server answers Pong, resetting liveness.
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(31)).await;
    tokio::time::resume();
    timeout(Duration::from_secs(2), pong_sent.notified())
        .await
        .expect("server received ping and answered pong");
    assert_eq!(
        saw_ping.load(Ordering::SeqCst),
        1,
        "node must send a transport keepalive ping after 30s"
    );

    // Advance 75s past the Pong (106s total > 90s original deadline, < 90s since Pong):
    // proves the Pong actually reset the liveness deadline so the node did NOT reconnect early.
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(75)).await;
    tokio::time::resume();
    assert!(
        timeout(Duration::from_millis(50), reconnected.notified())
            .await
            .is_err(),
        "Pong must reset the liveness timer past the original 90s deadline"
    );

    // Advance 20s more (total 95s silence after Pong > 90s deadline + reconnect backoff):
    // resume real clock before awaiting real loopback TCP accept to avoid paused-clock races.
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(20)).await;
    tokio::time::resume();
    timeout(Duration::from_secs(5), reconnected.notified())
        .await
        .expect("node must detect silent coordinator and reconnect after 90s silence");

    shutdown.cancel();
    let _ = timeout(Duration::from_secs(2), node_task).await;
    server.abort();
}
