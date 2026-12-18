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
        "location": "eu",
        "model": "gemini-transcribe-live-1",
        "ws_url": "wss://aiplatform.eu.rep.googleapis.com/ws/test",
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
            "projects/renoa-vertex/locations/eu/publishers/google/models/gemini-transcribe-live-1"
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
        location: "eu".to_owned(),
        model: "gemini-transcribe-live-1".to_owned(),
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
        location: "eu".to_owned(),
        model: "gemini-transcribe-live-1".to_owned(),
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
        location: "eu".to_owned(),
        model: "gemini-transcribe-live-1".to_owned(),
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

#[tokio::test]
async fn stopping_after_finalized_turn_exits_immediately_without_finalize_wait() {
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock ws");
    let addr = listener.local_addr().expect("local addr");
    let (saw_audio_end_tx, saw_audio_end_rx) = oneshot::channel::<bool>();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept ws");
        let mut ws = accept_async(stream).await.expect("ws handshake");
        let _ = ws.next().await; // setup
        ws.send(Message::Text(r#"{"setupComplete":{}}"#.into()))
            .await
            .expect("send setupComplete");

        // Receive one spoken PCM chunk + 3 quiet pause chunks, then finalize via VAD.
        for _ in 0..4 {
            let _ = ws.next().await;
        }
        ws.send(Message::Text(
            json!({
                "serverContent": {
                    "inputTranscription": {"text": "Already done.", "languageCode": "en"}
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send committed");
        ws.send(Message::Text(
            json!({"serverContent": {"generationComplete": true}})
                .to_string()
                .into(),
        ))
        .await
        .expect("send generationComplete");
        // Follow-up empty interim acts as a FIFO barrier proving the client processed
        // generationComplete without relying on wall-clock sleeps.
        ws.send(Message::Text(
            json!({"serverContent": {"interimInputTranscription": {"text": ""}}})
                .to_string()
                .into(),
        ))
        .await
        .expect("send fifo barrier");

        // Stay open and NEVER send a second generationComplete (matching real Vertex
        // behavior when audioStreamEnd arrives after VAD already finalized the turn).
        let mut saw_audio_end = false;
        while let Some(Ok(msg)) = ws.next().await {
            match msg {
                Message::Text(text) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&text)
                        && v["realtimeInput"]["audioStreamEnd"] == json!(true)
                    {
                        saw_audio_end = true;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = saw_audio_end_tx.send(saw_audio_end);
    });

    let token = DictationToken {
        access_token: "ya29.test".to_owned(),
        project_id: "renoa-vertex".to_owned(),
        location: "eu".to_owned(),
        model: "gemini-transcribe-live-1".to_owned(),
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

    assert_eq!(event_rx.recv().await, Some(DictationEvent::Listening));
    pcm_tx
        .send(PcmChunk {
            bytes: vec![1, 2, 3, 4],
            level: 0.45,
        })
        .await
        .expect("send speech chunk");
    assert_eq!(event_rx.recv().await, Some(DictationEvent::Level(0.45)));
    for _ in 0..3 {
        pcm_tx
            .send(PcmChunk {
                bytes: vec![0, 0, 0, 0],
                level: 0.01,
            })
            .await
            .expect("send quiet pause chunk");
        assert_eq!(event_rx.recv().await, Some(DictationEvent::Level(0.01)));
    }
    assert_eq!(
        event_rx.recv().await,
        Some(DictationEvent::Committed("Already done.".to_owned()))
    );
    // Deterministic FIFO barrier confirming generationComplete has been processed.
    assert_eq!(
        event_rx.recv().await,
        Some(DictationEvent::Interim(String::new()))
    );

    let stop_started = Instant::now();
    stop_tx.send(()).expect("stop after finalized pause");
    let result = tokio::time::timeout(Duration::from_secs(1), session)
        .await
        .expect("stopping after an already-finalized turn must not hang for FINALIZE_TIMEOUT")
        .expect("session join");
    assert!(result.is_ok());
    assert!(
        stop_started.elapsed() < Duration::from_millis(500),
        "stop took {:?}, expected immediate exit",
        stop_started.elapsed()
    );
    server.await.expect("server join");
    assert!(
        !saw_audio_end_rx.await.expect("saw_audio_end"),
        "client should close directly without waiting for a redundant audioStreamEnd flush"
    );
}

#[tokio::test]
async fn server_vad_activity_start_still_flushes_soft_speech_on_stop() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock ws");
    let addr = listener.local_addr().expect("local addr");

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept ws");
        let mut ws = accept_async(stream).await.expect("ws handshake");
        let _ = ws.next().await; // setup
        ws.send(Message::Text(r#"{"setupComplete":{}}"#.into()))
            .await
            .expect("send setupComplete");

        // Turn 1 speaks + pauses 300ms, then finalizes cleanly.
        for _ in 0..4 {
            let _ = ws.next().await;
        }
        ws.send(Message::Text(
            json!({
                "serverContent": {
                    "inputTranscription": {"text": "First."},
                    "generationComplete": true
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send turn 1");

        // Next chunk is whispered (below client threshold), but server VAD hears it.
        let _ = ws.next().await;
        ws.send(Message::Text(
            json!({"voiceActivity": {"type": "ACTIVITY_START", "audioOffset": "2.100s"}})
                .to_string()
                .into(),
        ))
        .await
        .expect("send activity start");
        // Empty interim acts as a FIFO barrier without setting pending_interim.
        ws.send(Message::Text(
            json!({"serverContent": {"interimInputTranscription": {"text": ""}}})
                .to_string()
                .into(),
        ))
        .await
        .expect("send fifo barrier");

        // Client MUST send audioStreamEnd and wait for the flushed whisper.
        while let Some(Ok(Message::Text(text))) = ws.next().await {
            let v: Value = serde_json::from_str(&text).expect("frame json");
            if v["realtimeInput"]["audioStreamEnd"] == json!(true) {
                ws.send(Message::Text(
                    json!({
                        "serverContent": {
                            "inputTranscription": {"text": "Whispered."},
                            "generationComplete": true
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("send whispered final");
                break;
            }
        }
    });

    let token = DictationToken {
        access_token: "ya29.test".to_owned(),
        project_id: "renoa-vertex".to_owned(),
        location: "eu".to_owned(),
        model: "gemini-transcribe-live-1".to_owned(),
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

    assert_eq!(event_rx.recv().await, Some(DictationEvent::Listening));
    pcm_tx
        .send(PcmChunk {
            bytes: vec![1, 2, 3, 4],
            level: 0.4,
        })
        .await
        .expect("send loud chunk");
    assert_eq!(event_rx.recv().await, Some(DictationEvent::Level(0.4)));
    for _ in 0..3 {
        pcm_tx
            .send(PcmChunk {
                bytes: vec![0, 0, 0, 0],
                level: 0.01,
            })
            .await
            .expect("send quiet pause chunk");
        assert_eq!(event_rx.recv().await, Some(DictationEvent::Level(0.01)));
    }
    assert_eq!(
        event_rx.recv().await,
        Some(DictationEvent::Committed("First.".to_owned()))
    );

    // Whispered chunk below SPEECH_ACTIVITY_LEVEL.
    pcm_tx
        .send(PcmChunk {
            bytes: vec![0, 1, 0, 1],
            level: 0.02,
        })
        .await
        .expect("send soft chunk");
    assert_eq!(event_rx.recv().await, Some(DictationEvent::Level(0.02)));
    // Deterministic FIFO barrier confirming ACTIVITY_START was processed.
    assert_eq!(
        event_rx.recv().await,
        Some(DictationEvent::Interim(String::new()))
    );

    stop_tx.send(()).expect("stop after whisper");
    let mut second = None;
    while let Some(ev) = event_rx.recv().await {
        if let DictationEvent::Committed(text) = ev {
            second = Some(text);
        }
    }
    assert!(session.await.expect("session join").is_ok());
    server.await.expect("server join");
    assert_eq!(second.as_deref(), Some("Whispered."));
}

#[tokio::test]
async fn soft_prebuffered_speech_stopped_before_setup_still_flushes() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock ws");
    let addr = listener.local_addr().expect("local addr");
    let (release_setup_tx, release_setup_rx) = oneshot::channel::<()>();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept ws");
        let mut ws = accept_async(stream).await.expect("ws handshake");
        let _ = ws.next().await; // setup
        let _ = release_setup_rx.await;
        ws.send(Message::Text(r#"{"setupComplete":{}}"#.into()))
            .await
            .expect("send setupComplete");

        while let Some(Ok(Message::Text(text))) = ws.next().await {
            let v: Value = serde_json::from_str(&text).expect("frame json");
            if v["realtimeInput"]["audioStreamEnd"] == json!(true) {
                ws.send(Message::Text(
                    json!({
                        "serverContent": {
                            "inputTranscription": {"text": "Soft prebuffer."},
                            "generationComplete": true
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("send final");
                break;
            }
        }
    });

    let token = DictationToken {
        access_token: "ya29.test".to_owned(),
        project_id: "renoa-vertex".to_owned(),
        location: "eu".to_owned(),
        model: "gemini-transcribe-live-1".to_owned(),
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

    assert_eq!(event_rx.recv().await, Some(DictationEvent::Listening));
    // Soft whisper below SPEECH_ACTIVITY_LEVEL stopped BEFORE setupComplete arrives.
    pcm_tx
        .send(PcmChunk {
            bytes: vec![1, 2, 3, 4],
            level: 0.02,
        })
        .await
        .expect("send soft chunk");
    assert_eq!(event_rx.recv().await, Some(DictationEvent::Level(0.02)));
    stop_tx.send(()).expect("stop before setup");
    release_setup_tx.send(()).expect("release setup");

    let mut committed = None;
    while let Some(ev) = event_rx.recv().await {
        if let DictationEvent::Committed(text) = ev {
            committed = Some(text);
        }
    }
    assert!(session.await.expect("session join").is_ok());
    server.await.expect("server join");
    assert_eq!(committed.as_deref(), Some("Soft prebuffer."));
}

#[test]
fn finalize_tracker_handles_inflight_turn_done_split_frames_and_transient_decay() {
    use std::time::Duration;

    use super::wire::{FinalizeTracker, FrameOutcome, VoiceActivityKind};

    let full = Duration::from_secs(3);
    let probe = Duration::from_secs(1);

    // 1. Overlapping Turn 2 loud audio arriving right before Turn 1's late generationComplete
    //    must keep full flush armed so Turn 2 is never dropped.
    let mut t = FinalizeTracker::default();
    t.on_audio_chunk(0.4);
    t.on_frame(FrameOutcome {
        committed: true,
        ..Default::default()
    });
    // User starts Turn 2 loudly before Turn 1's generationComplete lands.
    t.on_audio_chunk(0.35);
    t.on_frame(FrameOutcome {
        turn_done: true,
        ..Default::default()
    });
    assert_eq!(t.finalize_timeout(false, full, probe), Some(full));

    // 2. Split generationComplete + trailing turnComplete must NOT wipe Turn 2.
    let mut t = FinalizeTracker::default();
    t.on_audio_chunk(0.4);
    for _ in 0..3 {
        t.on_audio_chunk(0.01);
    }
    t.on_frame(FrameOutcome {
        committed: true,
        turn_done: true,
        ..Default::default()
    });
    assert_eq!(t.finalize_timeout(false, full, probe), None);
    // Turn 2 starts; trailing turnComplete from Turn 1 must be ignored.
    t.on_audio_chunk(0.4);
    t.on_frame(FrameOutcome {
        turn_done: true,
        ..Default::default()
    });
    assert_eq!(t.finalize_timeout(false, full, probe), Some(full));

    // 3. Same-frame ACTIVITY_START + turn_done or open interim must keep full flush armed.
    let mut t = FinalizeTracker::default();
    t.on_audio_chunk(0.01);
    t.on_frame(FrameOutcome {
        committed: true,
        voice_activity: Some(VoiceActivityKind::Start),
        turn_done: true,
        ..Default::default()
    });
    assert_eq!(t.finalize_timeout(false, full, probe), Some(full));

    // 4. Single loud transient (e.g. desk bump) after a finalized turn decays cleanly
    //    after 15 quiet chunks (1.5 s) with zero server activity so Stop exits immediately.
    let mut t = FinalizeTracker::default();
    t.on_audio_chunk(0.4);
    for _ in 0..3 {
        t.on_audio_chunk(0.01);
    }
    t.on_frame(FrameOutcome {
        committed: true,
        turn_done: true,
        ..Default::default()
    });
    assert_eq!(t.finalize_timeout(false, full, probe), None);
    t.on_audio_chunk(0.08); // desk bump
    assert_eq!(t.finalize_timeout(false, full, probe), Some(full));
    for _ in 0..15 {
        t.on_audio_chunk(0.01);
    }
    assert_eq!(t.finalize_timeout(false, full, probe), None);

    // 5. ACTIVITY_END stays armed while inputTranscription is in flight, then decays
    //    only after 15 quiet chunks (1.5 s) pass with no commit or new speech.
    t.on_frame(FrameOutcome {
        voice_activity: Some(VoiceActivityKind::Start),
        ..Default::default()
    });
    assert_eq!(t.finalize_timeout(false, full, probe), Some(full));
    t.on_frame(FrameOutcome {
        voice_activity: Some(VoiceActivityKind::End),
        ..Default::default()
    });
    assert_eq!(t.finalize_timeout(false, full, probe), Some(full));
    for _ in 0..14 {
        t.on_audio_chunk(0.01);
    }
    assert_eq!(t.finalize_timeout(false, full, probe), Some(full));
    t.on_audio_chunk(0.01);
    assert_eq!(t.finalize_timeout(false, full, probe), None);

    // 6. Rejected generationComplete (Turn 2 loud burst before Turn 1 commit) consumes
    //    AwaitingTurnDone so a trailing Turn 1 turnComplete cannot later clear Turn 2.
    let mut t = FinalizeTracker::default();
    t.on_audio_chunk(0.4); // Turn 1
    t.on_audio_chunk(0.4); // Turn 2 starts loudly before Turn 1 commit arrives
    t.on_frame(FrameOutcome {
        committed: true,
        turn_done: true,
        ..Default::default()
    });
    assert_eq!(t.finalize_timeout(false, full, probe), Some(full));
    for _ in 0..3 {
        t.on_audio_chunk(0.01);
    }
    // Trailing turnComplete from Turn 1 must NOT clear Turn 2's loud latch.
    t.on_frame(FrameOutcome {
        turn_done: true,
        ..Default::default()
    });
    assert_eq!(t.finalize_timeout(false, full, probe), Some(full));

    // 7. Quiet audio on an uncommitted first turn uses bounded probe timeout (1s, not 3s).
    let mut t = FinalizeTracker::default();
    t.on_audio_chunk(0.01);
    assert_eq!(t.finalize_timeout(false, full, probe), Some(probe));
}

#[tokio::test]
async fn finalize_loop_ignores_stale_turn_done_until_turn_two_commits() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock ws");
    let addr = listener.local_addr().expect("local addr");

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept ws");
        let mut ws = accept_async(stream).await.expect("ws handshake");
        let _ = ws.next().await; // setup
        ws.send(Message::Text(r#"{"setupComplete":{}}"#.into()))
            .await
            .expect("send setupComplete");

        // Turn 1 speaks + pauses 300ms, then commits + completes on generationComplete.
        for _ in 0..4 {
            let _ = ws.next().await;
        }
        ws.send(Message::Text(
            json!({
                "serverContent": {
                    "inputTranscription": {"text": "First."},
                    "generationComplete": true
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send turn 1");

        // Turn 2 chunk arrives, then client sends audioStreamEnd.
        while let Some(Ok(Message::Text(text))) = ws.next().await {
            let v: Value = serde_json::from_str(&text).expect("frame json");
            if v["realtimeInput"]["audioStreamEnd"] == json!(true) {
                // First send Turn 1's stale trailing turnComplete — client MUST NOT stop early.
                ws.send(Message::Text(
                    json!({"serverContent": {"turnComplete": true}})
                        .to_string()
                        .into(),
                ))
                .await
                .expect("send stale turnComplete");
                // Then send Turn 2's actual commit + generationComplete.
                ws.send(Message::Text(
                    json!({
                        "serverContent": {
                            "inputTranscription": {"text": "Second."},
                            "generationComplete": true
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("send turn 2");
                break;
            }
        }
    });

    let token = DictationToken {
        access_token: "ya29.test".to_owned(),
        project_id: "renoa-vertex".to_owned(),
        location: "eu".to_owned(),
        model: "gemini-transcribe-live-1".to_owned(),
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

    assert_eq!(event_rx.recv().await, Some(DictationEvent::Listening));
    pcm_tx
        .send(PcmChunk {
            bytes: vec![1, 2, 3, 4],
            level: 0.4,
        })
        .await
        .expect("send turn 1");
    assert_eq!(event_rx.recv().await, Some(DictationEvent::Level(0.4)));
    for _ in 0..3 {
        pcm_tx
            .send(PcmChunk {
                bytes: vec![0, 0, 0, 0],
                level: 0.01,
            })
            .await
            .expect("send quiet");
        assert_eq!(event_rx.recv().await, Some(DictationEvent::Level(0.01)));
    }
    assert_eq!(
        event_rx.recv().await,
        Some(DictationEvent::Committed("First.".to_owned()))
    );

    // Speak Turn 2 and stop immediately.
    pcm_tx
        .send(PcmChunk {
            bytes: vec![5, 6, 7, 8],
            level: 0.5,
        })
        .await
        .expect("send turn 2");
    assert_eq!(event_rx.recv().await, Some(DictationEvent::Level(0.5)));
    stop_tx.send(()).expect("stop during turn 2");

    let mut second = None;
    while let Some(ev) = event_rx.recv().await {
        if let DictationEvent::Committed(text) = ev {
            second = Some(text);
        }
    }
    assert!(session.await.expect("session join").is_ok());
    server.await.expect("server join");
    assert_eq!(second.as_deref(), Some("Second."));
}
