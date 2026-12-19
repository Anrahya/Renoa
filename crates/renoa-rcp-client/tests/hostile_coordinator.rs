//! The client against a coordinator, or something in front of it, that
//! misbehaves.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures_util::{SinkExt as _, StreamExt as _};
use renoa_rcp_client::{ClientError, DeviceKey, ask_to_sign_in};
use renoa_rcp_wire::{
    ClientMessage, DeviceCredential, DeviceCredentials, DeviceId, EnrollmentToken, JSON_WS_VERSION,
    ServerMessage,
};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _},
};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
    task::JoinHandle,
    time::timeout,
};
use tokio_tungstenite::{accept_async, tungstenite::Message};
use uuid::Uuid;

/// A software key that counts what it signs.
struct CountingKey {
    pair: EcdsaKeyPair,
    signed: AtomicUsize,
}

impl CountingKey {
    fn generate() -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .expect("generate key");
        Self {
            pair: EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
                .expect("load key"),
            signed: AtomicUsize::new(0),
        }
    }
}

impl DeviceKey for CountingKey {
    fn public_key(&self) -> [u8; 65] {
        self.pair
            .public_key()
            .as_ref()
            .try_into()
            .expect("uncompressed point")
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, ClientError> {
        self.signed.fetch_add(1, Ordering::SeqCst);
        Ok(self
            .pair
            .sign(&SystemRandom::new(), message)
            .expect("sign")
            .as_ref()
            .to_vec())
    }
}

fn credentials() -> DeviceCredentials {
    DeviceCredentials {
        device_id: DeviceId::new(),
        credential: DeviceCredential::new("credential"),
    }
}

/// A coordinator that answers every proof with another challenge, and counts
/// the proofs it receives until the client goes.
async fn challenging_forever() -> (String, JoinHandle<usize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("ws://{}/connect", listener.local_addr().expect("address"));
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut socket = accept_async(stream).await.expect("websocket");
        let mut proofs = 0;
        let mut frame = socket.next().await;
        while let Some(Ok(Message::Text(text))) = frame {
            match serde_json::from_str::<ClientMessage>(&text).expect("client frame") {
                ClientMessage::Authenticate { .. } => {}
                ClientMessage::DeviceProof { .. } => proofs += 1,
                other => panic!("unexpected frame {other:?}"),
            }
            let challenge = ServerMessage::DeviceChallenge {
                nonce: format!("nonce-{proofs}"),
            };
            let json = serde_json::to_string(&challenge).expect("encode");
            if socket.send(Message::Text(json.into())).await.is_err() {
                break;
            }
            frame = socket.next().await;
        }
        proofs
    });
    (url, server)
}

#[tokio::test]
async fn a_key_answers_one_challenge_and_a_second_ends_the_connection() {
    let (url, server) = challenging_forever().await;
    let key = CountingKey::generate();
    let refused = timeout(
        Duration::from_secs(10),
        renoa_rcp_client::connect_with_key(&url, credentials(), &key),
    )
    .await
    .expect("the client stops answering");
    assert!(matches!(refused, Err(ClientError::Protocol(_))));
    assert_eq!(key.signed.load(Ordering::SeqCst), 1);
    assert_eq!(server.await.expect("server"), 1);
}

#[tokio::test]
async fn a_connection_without_a_key_refuses_a_challenge_and_says_why() {
    let (url, server) = challenging_forever().await;
    let Err(ClientError::Protocol(reason)) = renoa_rcp_client::connect(&url, credentials()).await
    else {
        panic!("a keyless connection cannot answer a challenge");
    };
    assert!(reason.contains("registered a key"), "{reason}");
    assert_eq!(server.await.expect("server"), 0);
}

/// An HTTP server that gives every request `answer` and counts the requests.
async fn answering(answer: String) -> (String, JoinHandle<usize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let origin = format!("http://{}", listener.local_addr().expect("address"));
    let server = tokio::spawn(async move {
        let mut requests = 0;
        while let Ok(Ok((mut stream, _))) =
            timeout(Duration::from_millis(500), listener.accept()).await
        {
            requests += 1;
            let mut request = vec![0; 4096];
            let _ = stream.read(&mut request).await;
            stream.write_all(answer.as_bytes()).await.expect("answer");
        }
        requests
    });
    (origin, server)
}

fn http(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n{body}",
        body.len()
    )
}

async fn ask(origin: &str) -> Result<renoa_rcp_client::SignInRequest, ClientError> {
    ask_to_sign_in(
        origin,
        Uuid::new_v4(),
        "mac",
        "MacBook",
        &CountingKey::generate(),
    )
    .await
}

#[tokio::test]
async fn a_proxy_that_cannot_reach_renoa_is_a_transport_failure() {
    let (origin, _server) = answering(http(
        "502 Bad Gateway",
        "content-type: text/html\r\n",
        "<h1>502</h1>",
    ))
    .await;
    assert!(matches!(ask(&origin).await, Err(ClientError::Transport(_))));
}

#[tokio::test]
async fn a_redirect_is_not_followed_with_the_proof() {
    let (elsewhere, followed) = answering(http("200 OK", "", "{}")).await;
    let (origin, _server) = answering(http(
        "307 Temporary Redirect",
        &format!("location: {elsewhere}/v1/identity/device-requests\r\n"),
        "",
    ))
    .await;
    assert!(matches!(ask(&origin).await, Err(ClientError::Protocol(_))));
    assert_eq!(followed.await.expect("server"), 0);
}

#[tokio::test]
async fn an_answer_may_carry_fields_this_client_does_not_know() {
    let (origin, _server) = answering(http(
        "200 OK",
        "content-type: application/json\r\n",
        r#"{"code":"7K3MQX9D","expiresAtMs":1,"addedLater":true}"#,
    ))
    .await;
    let asked = ask(&origin).await.expect("the answer is read");
    assert_eq!((asked.code.expose(), asked.expires_at_ms), ("7K3MQX9D", 1));
}

#[tokio::test]
async fn connect_and_enroll_time_out_against_a_hung_coordinator() {
    // 1. Hung TCP/WebSocket upgrade -> 15s connect timeout.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("ws://{}/connect", listener.local_addr().expect("addr"));
    let accepted = Arc::new(tokio::sync::Notify::new());
    let accepted_tx = Arc::clone(&accepted);
    let _hung_tcp = tokio::spawn(async move {
        let (_stream, _) = listener.accept().await.expect("accept");
        accepted_tx.notify_one();
        std::future::pending::<()>().await;
    });
    let connect_task =
        tokio::spawn(async move { renoa_rcp_client::connect(&url, credentials()).await });
    accepted.notified().await;
    tokio::time::pause();
    let err = timeout(Duration::from_secs(20), connect_task)
        .await
        .expect("connect must time out within 20s")
        .expect("join")
        .err()
        .expect("connect times out");
    tokio::time::resume();
    assert!(matches!(err, ClientError::Transport(ref msg) if msg.contains("timed out")));

    // 2. Hung auth handshake -> 15s handshake timeout.
    let listener2 = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url2 = format!("ws://{}/connect", listener2.local_addr().expect("addr"));
    let auth_seen = Arc::new(tokio::sync::Notify::new());
    let auth_seen_tx = Arc::clone(&auth_seen);
    let _hung_auth = tokio::spawn(async move {
        let (stream, _) = listener2.accept().await.expect("accept");
        let mut ws = accept_async(stream).await.expect("upgrade");
        let _ = ws.next().await;
        auth_seen_tx.notify_one();
        std::future::pending::<()>().await;
    });
    let auth_task =
        tokio::spawn(async move { renoa_rcp_client::connect(&url2, credentials()).await });
    auth_seen.notified().await;
    tokio::time::pause();
    let err = timeout(Duration::from_secs(20), auth_task)
        .await
        .expect("auth must time out within 20s")
        .expect("join")
        .err()
        .expect("auth times out");
    tokio::time::resume();
    assert!(matches!(err, ClientError::Transport(ref msg) if msg.contains("timed out")));

    // 3. Hung enroll handshake -> 15s handshake timeout.
    let listener3 = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url3 = format!("ws://{}/connect", listener3.local_addr().expect("addr"));
    let enroll_seen = Arc::new(tokio::sync::Notify::new());
    let enroll_seen_tx = Arc::clone(&enroll_seen);
    let _hung_enroll = tokio::spawn(async move {
        let (stream, _) = listener3.accept().await.expect("accept");
        let mut ws = accept_async(stream).await.expect("upgrade");
        let _ = ws.next().await;
        enroll_seen_tx.notify_one();
        std::future::pending::<()>().await;
    });
    let enroll_task =
        tokio::spawn(
            async move { renoa_rcp_client::enroll(&url3, EnrollmentToken::new("tok")).await },
        );
    enroll_seen.notified().await;
    tokio::time::pause();
    let err = timeout(Duration::from_secs(20), enroll_task)
        .await
        .expect("enroll must time out within 20s")
        .expect("join")
        .expect_err("enroll times out");
    tokio::time::resume();
    assert!(matches!(err, ClientError::Transport(ref msg) if msg.contains("timed out")));
}

#[tokio::test]
async fn a_silent_coordinator_ends_the_connection_after_the_liveness_deadline() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("ws://{}/connect", listener.local_addr().expect("addr"));
    let saw_ping = Arc::new(AtomicUsize::new(0));
    let saw_ping_srv = Arc::clone(&saw_ping);
    let pong_sent = Arc::new(tokio::sync::Notify::new());
    let pong_sent_tx = Arc::clone(&pong_sent);
    let _server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut ws = accept_async(stream).await.expect("upgrade");
        let _ = ws.next().await; // Authenticate
        let ok = serde_json::to_string(&ServerMessage::Authenticated {
            version: JSON_WS_VERSION,
        })
        .expect("encode auth");
        ws.send(Message::Text(ok.into())).await.expect("send auth");
        // Answer the first keepalive Ping, then go completely silent forever.
        while let Some(Ok(frame)) = ws.next().await {
            if let Message::Ping(payload) = frame {
                saw_ping_srv.fetch_add(1, Ordering::SeqCst);
                ws.send(Message::Pong(payload)).await.expect("send pong");
                pong_sent_tx.notify_one();
                break;
            }
        }
        std::future::pending::<()>().await;
    });

    let (connection, mut events) = renoa_rcp_client::connect(&url, credentials())
        .await
        .expect("connect");

    // Advance 31s: client sends Ping, server answers Pong, keeping connection alive.
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(31)).await;
    tokio::time::resume();
    timeout(Duration::from_secs(2), pong_sent.notified())
        .await
        .expect("server received ping and answered pong");
    assert_eq!(
        saw_ping.load(Ordering::SeqCst),
        1,
        "client sends keepalive ping"
    );

    // Advance 75s past the Pong (106s total > 90s original deadline, < 90s since Pong):
    // proves the Pong reset the liveness deadline so the link stays open.
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(75)).await;
    tokio::time::resume();
    assert!(
        timeout(Duration::from_millis(50), connection.closed())
            .await
            .is_err(),
        "Pong must reset liveness deadline past the original 90s mark"
    );

    // Advance another 20s of silence (95s since Pong > 90s deadline): closes connection,
    // fails any in-flight RPC, and ends Events with a transport error.
    let pending_rpc = tokio::spawn({
        let conn = connection.clone();
        async move { conn.list_targets().await }
    });
    tokio::task::yield_now().await;
    tokio::time::pause();
    timeout(Duration::from_secs(20), connection.closed())
        .await
        .expect("client closes after 90s of silence following Pong");
    tokio::time::resume();

    let rpc_err = pending_rpc
        .await
        .expect("join")
        .expect_err("pending RPC fails on liveness timeout");
    assert!(matches!(rpc_err, ClientError::Transport(ref msg) if msg.contains("liveness")));
    let event_err = timeout(Duration::from_secs(2), events.next())
        .await
        .expect("events receives error")
        .expect("stream ends with error")
        .expect_err("transport error");
    assert!(matches!(event_err, ClientError::Transport(ref msg) if msg.contains("liveness")));
}

#[tokio::test]
async fn rpcs_after_disconnect_with_full_event_channel_fail_instead_of_deadlocking() {
    use renoa_protocol::{
        CommandId, ExecutionEvent, ExecutionEventId, ExecutionEventKind, ExecutionId,
    };
    use renoa_rcp_wire::{TaskEvent, TaskEventId, TaskEventKind, TaskId};

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("ws://{}/connect", listener.local_addr().expect("addr"));
    let task_id = TaskId::new();
    let command_id = CommandId::new();
    let execution_id = ExecutionId::new();
    let _server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut ws = accept_async(stream).await.expect("upgrade");
        let _ = ws.next().await; // Authenticate
        let ok = serde_json::to_string(&ServerMessage::Authenticated {
            version: JSON_WS_VERSION,
        })
        .expect("encode auth");
        ws.send(Message::Text(ok.into())).await.expect("send auth");
        // Flood 300 TaskEvents (> 256 EVENT_CAPACITY) and immediately close socket
        // while the caller has not polled `Events` yet.
        for sequence in 0..300u64 {
            let msg = ServerMessage::TaskEvent {
                event: TaskEvent {
                    event_id: TaskEventId::new(),
                    task_id,
                    sequence,
                    kind: TaskEventKind::ExecutionEvent {
                        command_id,
                        event: ExecutionEvent {
                            event_id: ExecutionEventId::new(),
                            execution_id,
                            sequence,
                            recorded_at_ms: 0,
                            kind: ExecutionEventKind::ExecutionStarted,
                        },
                    },
                },
            };
            let json = serde_json::to_string(&msg).expect("encode event");
            ws.send(Message::Text(json.into()))
                .await
                .expect("send event");
        }
        let _ = ws.close(None).await;
    });

    let (connection, mut events) = renoa_rcp_client::connect(&url, credentials())
        .await
        .expect("connect");

    // Wait until transport::run exits its loop (and enters flush_on_close because
    // `events` is full and unpolled).
    timeout(Duration::from_secs(2), connection.closed())
        .await
        .expect("transport marks connection closed on disconnect");

    // Calling an RPC NOW while `flush_on_close` is blocked on the full `events`
    // channel must fail immediately rather than succeeding on `outgoing.send` and
    // hanging forever on `waiting.await`.
    let rpc = timeout(Duration::from_secs(2), connection.list_targets())
        .await
        .expect("RPC after disconnect with full event buffer must not deadlock")
        .expect_err("RPC must return transport error");
    assert!(matches!(rpc, ClientError::Transport(_)));

    // Draining `events` afterward still delivers all 300 buffered events in order
    // followed by the terminal transport error.
    for expected in 0..300u64 {
        let ev = timeout(Duration::from_secs(2), events.next())
            .await
            .expect("buffered event arrives")
            .expect("stream open")
            .expect("task event");
        assert_eq!(ev.sequence, expected);
    }
    let end = timeout(Duration::from_secs(2), events.next())
        .await
        .expect("terminal error arrives")
        .expect("stream delivers final error");
    assert!(matches!(end, Err(ClientError::Transport(_))));
}
