use std::time::{Duration, SystemTime};

use futures_util::{SinkExt, StreamExt};
use renoa_control::{Coordinator, PeerIdentity};
use renoa_protocol::{PrincipalId, SurfaceRef, TargetCard, TargetRef};
use renoa_rcp_wire::{
    ClientMessage, DeviceCredentials, EnrollmentToken, JSON_WS_VERSION, NodeId, ServerMessage,
};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Error as WebSocketError, Message, http::StatusCode},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const AUTHENTICATION_DEADLINE: Duration = Duration::from_secs(10);
const MAX_APPLICATION_MESSAGE_BYTES: usize = 1024 * 1024;
const CONNECTION_CAPACITY: usize = 128;

#[tokio::test]
async fn connections_over_the_coordinator_budget_are_rejected_before_upgrade() {
    let server = TestServer::start().await;
    let mut connections = Vec::with_capacity(CONNECTION_CAPACITY);
    for _ in 0..CONNECTION_CAPACITY {
        let (socket, _) = connect_async(&server.url)
            .await
            .expect("connect within coordinator budget");
        connections.push(socket);
    }

    let overflow = match connect_async(&server.url).await {
        Err(WebSocketError::Http(response)) => Ok(response.status()),
        Err(error) => Err(error.to_string()),
        Ok((socket, _)) => {
            drop(socket);
            Err("overflow connection was accepted".to_owned())
        }
    };

    drop(connections);
    server.stop().await;
    assert_eq!(overflow, Ok(StatusCode::SERVICE_UNAVAILABLE));
}

#[tokio::test(start_paused = true)]
async fn an_unauthenticated_connection_is_closed_after_the_deadline() {
    let server = TestServer::start().await;
    let (mut socket, _) = connect_async(&server.url)
        .await
        .expect("connect unauthenticated peer");

    tokio::time::sleep(AUTHENTICATION_DEADLINE + Duration::from_secs(1)).await;

    expect_closed(&mut socket).await;
    server.stop().await;
}

#[tokio::test]
async fn an_oversized_application_message_is_rejected() {
    let server = TestServer::start().await;
    let (mut socket, _) = connect_async(&server.url)
        .await
        .expect("connect oversized-message peer");
    let oversized = "x".repeat(MAX_APPLICATION_MESSAGE_BYTES + 1);

    // Where the socket send buffer is smaller than the frame (macOS), the
    // coordinator's close arrives while the frame is still being written.
    match socket.send(Message::Text(oversized.into())).await {
        Ok(()) => expect_closed(&mut socket).await,
        Err(WebSocketError::Io(error))
            if matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe
            ) => {}
        Err(error) => panic!("send oversized message: {error}"),
    }
    server.stop().await;
}

#[tokio::test]
async fn authenticated_connections_receive_transport_keepalives_without_protocol_errors() {
    let (server, token) = TestServer::start_with_surface().await;
    let credentials = enroll(&server.url, token).await;
    let (mut socket, _) = connect_async(&server.url)
        .await
        .expect("connect authenticated surface");
    send(
        &mut socket,
        &ClientMessage::Authenticate {
            version: JSON_WS_VERSION,
            credentials,
        },
    )
    .await;
    assert!(matches!(
        receive_text(&mut socket).await,
        ServerMessage::Authenticated { .. }
    ));

    let frame = tokio::time::timeout(Duration::from_secs(35), socket.next())
        .await
        .expect("coordinator should send a transport keepalive")
        .expect("coordinator closed before its keepalive")
        .expect("receive transport keepalive");
    let Message::Ping(payload) = frame else {
        panic!("expected a WebSocket ping, received {frame:?}");
    };
    socket
        .send(Message::Pong(payload))
        .await
        .expect("answer transport keepalive");
    send(&mut socket, &ClientMessage::ListTasks { request_id: 7 }).await;
    assert!(matches!(
        receive_text(&mut socket).await,
        ServerMessage::TaskList { request_id: 7, .. }
    ));
    server.stop().await;
}

#[tokio::test]
async fn a_silent_authenticated_peer_is_evicted_after_the_liveness_deadline() {
    let files = tempfile::tempdir().expect("temporary directory");
    let coordinator =
        Coordinator::open(files.path().join("control.sqlite")).expect("open coordinator");
    let principal_id = PrincipalId::new();
    let node_id = NodeId::new();
    let node_token = coordinator
        .create_node_enrollment(
            node_id,
            principal_id,
            SystemTime::now() + Duration::from_mins(1),
        )
        .await
        .expect("create node enrollment");
    let surface_token = coordinator
        .create_enrollment(
            PeerIdentity::Surface {
                principal_id,
                surface: SurfaceRef::new("liveness-observer"),
            },
            SystemTime::now() + Duration::from_mins(1),
        )
        .await
        .expect("create surface enrollment");
    let server = TestServer::serve(files, coordinator).await;

    let mut node = authenticate_ws(&server.url, enroll(&server.url, node_token).await).await;
    send(
        &mut node,
        &ClientMessage::AdvertiseTargets {
            targets: vec![TargetCard::new(TargetRef::new("agent:alpha"), "Alpha")],
        },
    )
    .await;
    let mut surface = authenticate_ws(&server.url, enroll(&server.url, surface_token).await).await;

    // Confirm an inbound client Ping to an idle coordinator gets an immediate Pong.
    surface
        .send(Message::Ping(b"alive".as_slice().into()))
        .await
        .expect("send ping");
    let pong = tokio::time::timeout(Duration::from_secs(2), surface.next())
        .await
        .expect("coordinator flushes pong promptly")
        .expect("socket open")
        .expect("valid pong frame");
    assert_eq!(pong, Message::Pong(b"alive".as_slice().into()));

    let mut online = 0;
    for attempt in 1..=20 {
        online = list_target_count(&mut surface, attempt).await;
        if online == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(online, 1, "advertised node must start online");

    // Hold `node` completely silent for 80s (< 90s): still registered while active
    // `surface` refreshes its own liveness with a request.
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(80)).await;
    tokio::time::resume();
    assert_eq!(
        list_target_count(&mut surface, 100).await,
        1,
        "peer below liveness deadline stays registered"
    );

    // Advance past 90s (total 91s silence on `node`): dead node is evicted and closed,
    // while `surface` (which refreshed at 80s) remains open and sees 0 targets.
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(11)).await;
    tokio::time::resume();
    let mut after = 1;
    for attempt in 101..=120 {
        after = list_target_count(&mut surface, attempt).await;
        if after == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        after, 0,
        "silent peer must be evicted after liveness deadline"
    );

    let mut saw_close = false;
    while let Ok(frame) = tokio::time::timeout(Duration::from_millis(500), node.next()).await {
        if matches!(frame, Some(Ok(Message::Close(_)) | Err(_)) | None) {
            saw_close = true;
            break;
        }
    }
    assert!(saw_close, "coordinator must close the silent peer socket");
    drop(surface);
    drop(node);
    server.stop().await;
}

async fn authenticate_ws(
    url: &str,
    credentials: DeviceCredentials,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let (mut socket, _) = connect_async(url).await.expect("connect peer");
    send(
        &mut socket,
        &ClientMessage::Authenticate {
            version: JSON_WS_VERSION,
            credentials,
        },
    )
    .await;
    assert!(matches!(
        receive_text(&mut socket).await,
        ServerMessage::Authenticated { .. }
    ));
    socket
}

async fn list_target_count<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    request_id: u64,
) -> usize
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    send(socket, &ClientMessage::ListTargets { request_id }).await;
    loop {
        match tokio::time::timeout(Duration::from_secs(2), socket.next()).await {
            Ok(Some(Ok(Message::Ping(payload)))) => {
                let _ = socket.send(Message::Pong(payload)).await;
            }
            Ok(Some(Ok(Message::Pong(_)))) => {}
            Ok(Some(Ok(Message::Text(json)))) => {
                if let ServerMessage::TargetList {
                    request_id: got,
                    targets,
                } = serde_json::from_str(&json).expect("parse target list")
                    && got == request_id
                {
                    return targets.len();
                }
            }
            other => panic!("unexpected frame waiting for target list: {other:?}"),
        }
    }
}

async fn expect_closed<S>(socket: &mut tokio_tungstenite::WebSocketStream<S>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let closed = tokio::time::timeout(Duration::from_secs(1), socket.next())
        .await
        .expect("coordinator should close the connection");
    assert!(matches!(
        closed,
        None | Some(Ok(Message::Close(_)) | Err(_))
    ));
}

struct TestServer {
    url: String,
    shutdown: CancellationToken,
    task: tokio::task::JoinHandle<()>,
    _files: TempDir,
}

impl TestServer {
    async fn start() -> Self {
        let files = tempfile::tempdir().expect("temporary directory");
        let coordinator =
            Coordinator::open(files.path().join("control.sqlite")).expect("open coordinator");
        Self::serve(files, coordinator).await
    }

    async fn start_with_surface() -> (Self, EnrollmentToken) {
        let files = tempfile::tempdir().expect("temporary directory");
        let coordinator =
            Coordinator::open(files.path().join("control.sqlite")).expect("open coordinator");
        let token = coordinator
            .create_enrollment(
                PeerIdentity::Surface {
                    principal_id: PrincipalId::from_uuid(Uuid::from_u128(1)),
                    surface: SurfaceRef::new("keepalive-test"),
                },
                SystemTime::now() + Duration::from_mins(1),
            )
            .await
            .expect("create surface enrollment");
        (Self::serve(files, coordinator).await, token)
    }

    async fn serve(files: TempDir, coordinator: Coordinator) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind coordinator");
        let address = listener.local_addr().expect("coordinator address");
        let shutdown = CancellationToken::new();
        let server_shutdown = shutdown.clone();
        let task = tokio::spawn(async move {
            coordinator
                .serve(listener, server_shutdown)
                .await
                .expect("serve coordinator");
        });
        Self {
            url: format!("ws://{address}/connect"),
            shutdown,
            task,
            _files: files,
        }
    }

    async fn stop(self) {
        self.shutdown.cancel();
        self.task.await.expect("server task");
    }
}

async fn enroll(url: &str, token: EnrollmentToken) -> DeviceCredentials {
    let (mut socket, _) = connect_async(url).await.expect("connect for enrollment");
    send(
        &mut socket,
        &ClientMessage::Enroll {
            version: JSON_WS_VERSION,
            token,
        },
    )
    .await;
    let ServerMessage::Enrolled { credentials, .. } = receive_text(&mut socket).await else {
        panic!("coordinator did not enroll surface");
    };
    credentials
}

async fn send<S>(socket: &mut tokio_tungstenite::WebSocketStream<S>, message: &ClientMessage)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    socket
        .send(Message::Text(
            serde_json::to_string(message)
                .expect("serialize client message")
                .into(),
        ))
        .await
        .expect("send client message");
}

async fn receive_text<S>(socket: &mut tokio_tungstenite::WebSocketStream<S>) -> ServerMessage
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let message = socket
        .next()
        .await
        .expect("coordinator closed socket")
        .expect("receive server message");
    let Message::Text(json) = message else {
        panic!("expected a text frame, received {message:?}");
    };
    serde_json::from_str(&json).expect("parse server message")
}
