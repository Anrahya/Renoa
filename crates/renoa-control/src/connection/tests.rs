use std::{sync::Arc, time::Duration};

use axum::{Router, extract::WebSocketUpgrade, routing::get};
use futures_util::StreamExt as _;
use renoa_protocol::{
    CommandEnvelope, CommandId, CommandInput, PrincipalId, SurfaceRef, TargetRef,
};
use tokio::{net::TcpListener, sync::oneshot, time::timeout};
use tokio_tungstenite::tungstenite::Message as ClientWsMessage;
use tokio_util::sync::CancellationToken;

use super::spawn_writer;
use crate::{DeviceId, JSON_WS_VERSION, ServerMessage, TaskId, wire::Outgoing};

async fn collect_cancelled_frames(setup: impl FnOnce(&Outgoing) + Send + 'static) -> Vec<String> {
    let (done_tx, done_rx) = oneshot::channel();
    let setup = Arc::new(std::sync::Mutex::new(Some((setup, done_tx))));
    let app = Router::new().route(
        "/ws",
        get(move |upgrade: WebSocketUpgrade| {
            let setup = Arc::clone(&setup);
            async move {
                let (setup, done_tx) = setup
                    .lock()
                    .expect("lock")
                    .take()
                    .expect("single connection");
                upgrade.on_upgrade(move |socket| async move {
                    let (wire_sender, _wire_receiver) = socket.split();
                    let (outgoing, outbound) = Outgoing::channel(16);
                    setup(&outgoing);
                    let cancelled = CancellationToken::new();
                    cancelled.cancel();
                    let writer = spawn_writer(wire_sender, outbound, cancelled);
                    let _ = writer.await;
                    let _ = done_tx.send(());
                })
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
        .await
        .expect("connect");
    let mut frames = Vec::new();
    while let Ok(Some(Ok(message))) = timeout(Duration::from_secs(2), client.next()).await {
        match message {
            ClientWsMessage::Text(text) => frames.push(text.to_string()),
            ClientWsMessage::Close(_) => break,
            _ => {}
        }
    }
    done_rx.await.expect("writer finished");
    server.abort();
    frames
}

#[tokio::test]
async fn cancelled_writer_stops_at_unsent_activation_batch_and_never_sends_trailing_execute() {
    let task_id = TaskId::new();
    let command = CommandEnvelope {
        command_id: CommandId::new(),
        principal_id: PrincipalId::new(),
        surface: SurfaceRef::new("test"),
        target: TargetRef::new("agent:main"),
        input: CommandInput::from_text("secret prompt"),
        origin: None,
    };

    let frames = collect_cancelled_frames(move |outgoing| {
        outgoing
            .try_send_batch(vec![ServerMessage::Authenticated {
                version: JSON_WS_VERSION,
            }])
            .expect("queue batch");
        outgoing
            .try_send(ServerMessage::Execute { task_id, command })
            .expect("queue trailing execute");
    })
    .await;
    assert!(
        frames.is_empty(),
        "cancelled writer must not send Execute queued behind an unsent activation Batch: {frames:?}"
    );
}

#[tokio::test]
async fn cancelled_writer_still_flushes_queued_device_revoked_reply() {
    let device_id = DeviceId::new();
    let frames = collect_cancelled_frames(move |outgoing| {
        outgoing
            .try_send(ServerMessage::DeviceRevoked {
                request_id: 9,
                device_id,
            })
            .expect("queue revocation ack");
    })
    .await;
    assert_eq!(frames.len(), 1);
    let reply: ServerMessage = serde_json::from_str(&frames[0]).expect("valid server message");
    assert_eq!(
        reply,
        ServerMessage::DeviceRevoked {
            request_id: 9,
            device_id,
        }
    );
}
