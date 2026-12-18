use base64::{Engine as _, engine::general_purpose};
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
    sync::{mpsc, oneshot},
};
use tokio_tungstenite::{accept_async, tungstenite::Message};

use super::{
    AudioInput, DictationEvent, DictationToken, PcmChunk, SessionError, append_committed,
    build_ws_request, compose_text, encode_setup_message, run_session_with_audio,
};

#[test]
fn setup_message_uses_verbatim_mode_without_custom_vocabulary() {
    // Also verify deserializing a legacy Host reply that still carries
    // `"vocabulary"` succeeds without forwarding `customVocabulary` on the wire.
    let token: DictationToken = serde_json::from_value(json!({
        "access_token": "ya29.test",
        "project_id": "renoa-vertex",
        "location": "global",
        "model": "gemini-3.5-transcribe-live",
        "ws_url": "wss://aiplatform.googleapis.com/ws/test",
        "expires_at_ms": 9_999_999_999_000_u64,
        "vocabulary": ["Renoa", "Brocky", "Alita"]
    }))
    .expect("deserialize legacy token payload");
    let raw = encode_setup_message(&token).expect("encode setup message");
    let setup: Value = serde_json::from_str(&raw).expect("parse setup JSON");
    assert_eq!(
        setup["setup"]["inputAudioTranscription"]["mode"],
        json!("VERBATIM")
    );
    assert_eq!(
        setup["setup"]["model"],
        json!(
            "projects/renoa-vertex/locations/global/publishers/google/models/gemini-3.5-transcribe-live"
        )
    );
    assert!(
        setup["setup"]["inputAudioTranscription"]
            .get("customVocabulary")
            .is_none(),
        "setup must not send customVocabulary biasing terms that trigger hallucinated names"
    );
}

#[test]
fn append_committed_preserves_verbatim_segments_and_punctuation_boundaries() {
    let mut committed = String::new();
    append_committed(&mut committed, "First sentence.");
    assert_eq!(committed, "First sentence.");
    append_committed(&mut committed, "Second sentence.");
    assert_eq!(committed, "First sentence. Second sentence.");
    append_committed(&mut committed, ", right?");
    assert_eq!(committed, "First sentence. Second sentence., right?");
    append_committed(&mut committed, "   ");
    assert_eq!(committed, "First sentence. Second sentence., right?");

    let mut cjk = String::new();
    append_committed(&mut cjk, "你好");
    append_committed(&mut cjk, "世界");
    assert_eq!(cjk, "你好世界");
}

#[test]
fn compose_text_combines_prefix_committed_and_interim_cleanly() {
    assert_eq!(compose_text("", "", ""), "");
    assert_eq!(compose_text("Hey", "", ""), "Hey");
    assert_eq!(compose_text("", "", "hello world"), "hello world");
    assert_eq!(
        compose_text("Note:", "", "hello world"),
        "Note: hello world"
    );
    assert_eq!(
        compose_text("Line one\n", "", "line two"),
        "Line one\nline two"
    );
    assert_eq!(
        compose_text("Note:", "First sentence.", "Second bit"),
        "Note: First sentence. Second bit"
    );
    assert_eq!(
        compose_text("", "First sentence.", "First sentence. Second bit"),
        "First sentence. Second bit"
    );
    // Word-boundary check: "yes" + "yesterday" must NOT drop "yes".
    assert_eq!(compose_text("", "yes", "yesterday"), "yes yesterday");
}

#[tokio::test]
async fn parallel_mic_prebuffers_audio_before_setup_complete_and_flushes_in_order() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock ws");
    let addr = listener.local_addr().expect("local addr");
    let (release_setup_tx, release_setup_rx) = oneshot::channel::<()>();
    let (received_tx, received_rx) = oneshot::channel::<Vec<Vec<u8>>>();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept ws");
        let mut ws = accept_async(stream).await.expect("ws handshake");
        let setup_msg = ws
            .next()
            .await
            .expect("setup msg")
            .expect("valid setup frame");
        let setup_json: Value =
            serde_json::from_str(&setup_msg.into_text().expect("setup text")).expect("setup json");
        assert_eq!(
            setup_json["setup"]["inputAudioTranscription"]["mode"],
            json!("VERBATIM")
        );
        assert!(
            setup_json["setup"]["inputAudioTranscription"]
                .get("customVocabulary")
                .is_none()
        );

        // Hold setupComplete until the client has already emitted Listening and
        // buffered multiple PCM chunks locally.
        let _ = release_setup_rx.await;
        ws.send(Message::Text(r#"{"setupComplete":{}}"#.into()))
            .await
            .expect("send setupComplete");

        let mut chunks = Vec::new();
        while let Some(Ok(Message::Text(text))) = ws.next().await {
            let v: Value = serde_json::from_str(&text).expect("client frame json");
            if let Some(b64) = v["realtimeInput"]["audio"]["data"].as_str() {
                chunks.push(
                    general_purpose::STANDARD
                        .decode(b64)
                        .expect("decode pcm b64"),
                );
            } else if v["realtimeInput"]["audioStreamEnd"] == json!(true) {
                ws.send(Message::Text(
                    json!({
                        "serverContent": {
                            "inputTranscription": {"text": "Deploy now."},
                            "turnComplete": true
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("send final transcript");
                break;
            }
        }
        let _ = received_tx.send(chunks);
    });

    let token = DictationToken {
        access_token: "ya29.test".to_owned(),
        project_id: "renoa-vertex".to_owned(),
        location: "global".to_owned(),
        model: "gemini-3.5-transcribe-live".to_owned(),
        ws_url: format!("ws://{addr}"),
        expires_at_ms: None,
    };
    let request = build_ws_request(&token, true).expect("ws request");
    let setup_json = encode_setup_message(&token).expect("setup json");

    let (pcm_tx, pcm_rx) = mpsc::channel(8);
    let (event_tx, mut event_rx) = mpsc::channel(16);
    let (stop_tx, stop_rx) = oneshot::channel();

    let session = tokio::spawn(async move {
        run_session_with_audio(
            request,
            setup_json,
            AudioInput::Channel(pcm_rx),
            stop_rx,
            &event_tx,
        )
        .await
    });

    // Listening MUST fire immediately — before Vertex sends setupComplete!
    assert_eq!(
        event_rx.recv().await,
        Some(DictationEvent::Listening),
        "mic must enter Listening before setupComplete"
    );

    // Speak two chunks while setupComplete is still blocked, then hit Stop!
    pcm_tx
        .send(PcmChunk {
            bytes: vec![1, 2, 3, 4],
            level: 0.4,
        })
        .await
        .expect("send chunk 1");
    pcm_tx
        .send(PcmChunk {
            bytes: vec![5, 6, 7, 8],
            level: 0.8,
        })
        .await
        .expect("send chunk 2");
    assert_eq!(event_rx.recv().await, Some(DictationEvent::Level(0.4)));
    assert_eq!(event_rx.recv().await, Some(DictationEvent::Level(0.8)));

    // User finishes a short phrase even before setupComplete arrives.
    stop_tx.send(()).expect("stop early");
    release_setup_tx.send(()).expect("release setupComplete");

    let mut committed = None;
    while let Some(ev) = event_rx.recv().await {
        if let DictationEvent::Committed(text) = ev {
            committed = Some(text);
        }
    }
    assert!(session.await.expect("session join").is_ok());
    server.await.expect("server join");

    let received = received_rx.await.expect("received chunks");
    assert_eq!(
        received,
        vec![vec![1, 2, 3, 4], vec![5, 6, 7, 8]],
        "pre-buffered PCM chunks must flush in exact order once setupComplete arrives"
    );
    assert_eq!(committed.as_deref(), Some("Deploy now."));
}

#[tokio::test]
async fn http_401_during_connect_emits_auth_rejected_for_cache_retry() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind 401 server");
    let addr = listener.local_addr().expect("local addr");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut buf = [0_u8; 2048];
        let _ = stream.read(&mut buf).await;
        let _ = stream
            .write_all(
                b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
    });

    let token = DictationToken {
        access_token: "ya29.expired".to_owned(),
        project_id: "renoa-vertex".to_owned(),
        location: "global".to_owned(),
        model: "gemini-3.5-transcribe-live".to_owned(),
        ws_url: format!("ws://{addr}"),
        expires_at_ms: None,
    };
    let request = build_ws_request(&token, true).expect("ws request");
    let setup_json = encode_setup_message(&token).expect("setup json");
    let (_pcm_tx, pcm_rx) = mpsc::channel(4);
    let (event_tx, _event_rx) = mpsc::channel(8);
    let (_stop_tx, stop_rx) = oneshot::channel();

    let result = run_session_with_audio(
        request,
        setup_json,
        AudioInput::Channel(pcm_rx),
        stop_rx,
        &event_tx,
    )
    .await;
    assert!(
        matches!(result, Err(SessionError::AuthRejected(_))),
        "HTTP 401 must surface as AuthRejected so stale cached tokens retry once"
    );
    server.await.expect("server join");
}

#[tokio::test]
async fn ws_policy_close_during_setup_emits_auth_rejected() {
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind close server");
    let addr = listener.local_addr().expect("local addr");
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut ws = accept_async(stream).await.expect("ws handshake");
        let _ = ws.next().await;
        let _ = ws
            .close(Some(CloseFrame {
                code: CloseCode::Policy,
                reason: "Request had invalid authentication credentials.".into(),
            }))
            .await;
    });

    let token = DictationToken {
        access_token: "ya29.revoked".to_owned(),
        project_id: "renoa-vertex".to_owned(),
        location: "global".to_owned(),
        model: "gemini-3.5-transcribe-live".to_owned(),
        ws_url: format!("ws://{addr}"),
        expires_at_ms: None,
    };
    let request = build_ws_request(&token, true).expect("ws request");
    let setup_json = encode_setup_message(&token).expect("setup json");
    let (_pcm_tx, pcm_rx) = mpsc::channel(4);
    let (event_tx, _event_rx) = mpsc::channel(8);
    let (_stop_tx, stop_rx) = oneshot::channel();

    let result = run_session_with_audio(
        request,
        setup_json,
        AudioInput::Channel(pcm_rx),
        stop_rx,
        &event_tx,
    )
    .await;
    assert!(
        matches!(result, Err(SessionError::AuthRejected(_))),
        "WS 1008 policy/auth close during setup must emit AuthRejected"
    );
    server.await.expect("server join");
}
