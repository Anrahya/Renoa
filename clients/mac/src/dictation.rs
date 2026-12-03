//! Live streaming dictation over Vertex AI (`gemini-3.5-transcribe-live`) in `VERBATIM` mode.

pub(crate) mod audio;

use std::time::Duration;

use base64::{Engine as _, engine::general_purpose};
use futures_util::{SinkExt as _, StreamExt as _};
use serde::Deserialize;
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{Instant, timeout},
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{
        Message,
        client::IntoClientRequest as _,
        http::header::{AUTHORIZATION, HeaderName, HeaderValue},
        protocol::frame::coding::CloseCode,
    },
};

use audio::MicStream;

const SETUP_TIMEOUT: Duration = Duration::from_secs(12);
const SEND_TIMEOUT: Duration = Duration::from_secs(5);
const FINALIZE_TIMEOUT: Duration = Duration::from_secs(3);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

/// Short-lived Vertex AI dictation session parameters returned by `POST /v1/host/dictation/token`.
#[derive(Clone, Deserialize)]
pub(crate) struct DictationToken {
    pub(crate) access_token: String,
    pub(crate) project_id: String,
    pub(crate) location: String,
    pub(crate) model: String,
    pub(crate) ws_url: String,
    #[serde(default)]
    pub(crate) vocabulary: Vec<String>,
}

/// Progress and transcript updates pushed to the UI while dictating.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DictationEvent {
    Listening,
    Level(f32),
    Interim(String),
    Committed(String),
    Error(String),
    Stopped,
}

/// Handle controlling one active live dictation session.
pub(crate) struct DictationHandle {
    stop_tx: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl DictationHandle {
    /// Stops microphone capture and flushes the final transcript from Vertex AI.
    pub(crate) fn stop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
    }

    /// Immediately aborts the dictation session without waiting for finalization.
    pub(crate) fn cancel(self) {
        self.task.abort();
    }
}

impl Drop for DictationHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Starts a live dictation session on the shared Tokio runtime.
pub(crate) fn start(
    token: DictationToken,
    events: mpsc::UnboundedSender<DictationEvent>,
) -> DictationHandle {
    let (stop_tx, stop_rx) = oneshot::channel();
    let task = crate::link::runtime().spawn(async move {
        if let Err(error) = run_session(token, stop_rx, &events).await {
            let _ = events.send(DictationEvent::Error(error));
        }
        let _ = events.send(DictationEvent::Stopped);
    });
    DictationHandle {
        stop_tx: Some(stop_tx),
        task,
    }
}

/// Appends a finalized `VERBATIM` transcription segment to the committed buffer.
///
/// In `VERBATIM` mode, Vertex AI emits each finalized utterance as a delta in
/// `serverContent.inputTranscription.text`. Punctuation-leading, opening-bracket,
/// and CJK boundaries join without spurious ASCII spaces.
pub(crate) fn append_committed(committed: &mut String, segment: &str) {
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return;
    }
    if committed.is_empty() {
        committed.push_str(trimmed);
        return;
    }
    if needs_space_between(committed, trimmed) {
        committed.push(' ');
    }
    committed.push_str(trimmed);
}

/// Combines existing composer text (`prefix`), accumulated finalized `VERBATIM`
/// transcript (`committed`), and the current live hypothesis (`interim`).
pub(crate) fn compose_text(prefix: &str, committed: &str, interim: &str) -> String {
    let dictated = merge_dictated(committed.trim(), interim.trim());
    match (prefix.is_empty(), dictated.is_empty()) {
        (true, true) => String::new(),
        (false, true) => prefix.to_owned(),
        (true, false) => dictated,
        (false, false) => {
            if needs_space_between(prefix, &dictated) {
                format!("{prefix} {dictated}")
            } else {
                format!("{prefix}{dictated}")
            }
        }
    }
}

fn merge_dictated(committed: &str, interim: &str) -> String {
    match (committed.is_empty(), interim.is_empty()) {
        (true, true) => String::new(),
        (false, true) => committed.to_owned(),
        (true, false) => interim.to_owned(),
        (false, false) => {
            if let Some(rest) = interim.strip_prefix(committed)
                && (rest.is_empty()
                    || rest.starts_with(char::is_whitespace)
                    || starts_with_attaching_punctuation(rest))
            {
                interim.to_owned()
            } else if needs_space_between(committed, interim) {
                format!("{committed} {interim}")
            } else {
                format!("{committed}{interim}")
            }
        }
    }
}

fn needs_space_between(left: &str, right: &str) -> bool {
    let Some(prev) = left.chars().next_back() else {
        return false;
    };
    let Some(next) = right.chars().next() else {
        return false;
    };
    if prev.is_whitespace() || next.is_whitespace() {
        return false;
    }
    if matches!(prev, '(' | '[' | '{' | '“' | '‘') || starts_with_attaching_punctuation(right) {
        return false;
    }
    !(is_cjk(prev) && is_cjk(next))
}

fn starts_with_attaching_punctuation(text: &str) -> bool {
    text.chars().next().is_some_and(|ch| {
        matches!(
            ch,
            ',' | '.' | '!' | '?' | ';' | ':' | ')' | ']' | '}' | '"' | '”' | '\'' | '’'
        )
    })
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xFF00..=0xFFEF
    )
}

fn setup_message(token: &DictationToken) -> serde_json::Value {
    let model_resource = format!(
        "projects/{}/locations/{}/publishers/google/models/{}",
        token.project_id, token.location, token.model
    );
    serde_json::json!({
        "setup": {
            "model": model_resource,
            "generationConfig": { "responseModalities": ["TEXT"] },
            "inputAudioTranscription": {
                "mode": "VERBATIM",
                "languageCodes": [],
                "customVocabulary": token.vocabulary,
            },
        }
    })
}

async fn run_session(
    token: DictationToken,
    mut stop_rx: oneshot::Receiver<()>,
    events: &mpsc::UnboundedSender<DictationEvent>,
) -> Result<(), String> {
    if !token.ws_url.starts_with("wss://") {
        return Err("Dictation endpoint must use wss://".to_owned());
    }
    let mut request = token
        .ws_url
        .as_str()
        .into_client_request()
        .map_err(|error| format!("Invalid Vertex WebSocket URL: {error}"))?;
    let auth = HeaderValue::from_str(&format!("Bearer {}", token.access_token))
        .map_err(|_| "Invalid Vertex access token header".to_owned())?;
    let project = HeaderValue::from_str(&token.project_id)
        .map_err(|_| "Invalid Vertex project header".to_owned())?;
    request.headers_mut().insert(AUTHORIZATION, auth);
    request
        .headers_mut()
        .insert(HeaderName::from_static("x-goog-user-project"), project);

    let (mut socket, _) = timeout(SETUP_TIMEOUT, connect_async(request))
        .await
        .map_err(|_| "Timed out connecting to Vertex AI dictation.".to_owned())?
        .map_err(|error| format!("Could not connect to Vertex AI dictation: {error}"))?;

    let setup = setup_message(&token);
    timeout(
        SEND_TIMEOUT,
        socket.send(Message::Text(setup.to_string().into())),
    )
    .await
    .map_err(|_| "Timed out configuring Vertex AI dictation.".to_owned())?
    .map_err(|error| format!("Failed to configure dictation session: {error}"))?;

    wait_for_setup_complete(&mut socket).await?;

    let mut mic = MicStream::start()?;
    let _ = events.send(DictationEvent::Listening);

    let mut saw_audio = false;
    loop {
        tokio::select! {
            biased;
            _ = &mut stop_rx => {
                mic.stop().await;
                break;
            }
            chunk = mic.next_chunk() => {
                match chunk? {
                    Some(pcm) => {
                        saw_audio = true;
                        let _ = events.send(DictationEvent::Level(pcm.level));
                        let encoded = general_purpose::STANDARD.encode(&pcm.bytes);
                        let frame = serde_json::json!({
                            "realtimeInput": {
                                "audio": {
                                    "data": encoded,
                                    "mimeType": "audio/pcm;rate=16000",
                                }
                            }
                        });
                        timeout(
                            SEND_TIMEOUT,
                            socket.send(Message::Text(frame.to_string().into())),
                        )
                        .await
                        .map_err(|_| "Timed out sending audio to Vertex AI.".to_owned())?
                        .map_err(|error| format!("Dictation connection lost: {error}"))?;
                    }
                    None => {
                        mic.stop().await;
                        break;
                    }
                }
            }
            incoming = socket.next() => {
                if !handle_incoming(incoming, events)? {
                    mic.stop().await;
                    return Ok(());
                }
            }
        }
    }

    if saw_audio {
        let end = serde_json::json!({ "realtimeInput": { "audioStreamEnd": true } });
        let _ = timeout(
            SEND_TIMEOUT,
            socket.send(Message::Text(end.to_string().into())),
        )
        .await;
        let deadline = Instant::now() + FINALIZE_TIMEOUT;
        while let Ok(incoming) = timeout(
            deadline.saturating_duration_since(Instant::now()),
            socket.next(),
        )
        .await
        {
            if !handle_incoming_finalizing(incoming, events)? {
                break;
            }
        }
    }
    let _ = timeout(CLOSE_TIMEOUT, socket.close(None)).await;
    Ok(())
}

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn wait_for_setup_complete(socket: &mut WsStream) -> Result<(), String> {
    let deadline = Instant::now() + SETUP_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("Timed out waiting for Vertex AI dictation setup.".to_owned());
        }
        match timeout(remaining, socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                let parsed: serde_json::Value = serde_json::from_str(&text)
                    .map_err(|error| format!("Invalid Vertex setup reply: {error}"))?;
                if parsed.get("setupComplete").is_some() {
                    return Ok(());
                }
            }
            Ok(Some(Ok(Message::Binary(bytes)))) => {
                let parsed: serde_json::Value = serde_json::from_slice(&bytes)
                    .map_err(|error| format!("Invalid Vertex setup reply: {error}"))?;
                if parsed.get("setupComplete").is_some() {
                    return Ok(());
                }
            }
            Ok(Some(Ok(Message::Ping(payload)))) => {
                let _ = timeout(SEND_TIMEOUT, socket.send(Message::Pong(payload))).await;
            }
            Ok(Some(Ok(Message::Close(frame)))) => {
                let reason = frame
                    .map(|f| f.reason.to_string())
                    .filter(|r| !r.is_empty())
                    .unwrap_or_else(|| "connection closed during setup".to_owned());
                return Err(format!("Vertex AI rejected dictation setup: {reason}"));
            }
            Ok(Some(Ok(Message::Pong(_) | Message::Frame(_)))) => {}
            Ok(Some(Err(error))) => return Err(format!("Vertex AI setup error: {error}")),
            Ok(None) => return Err("Vertex AI closed dictation before setup completed.".to_owned()),
            Err(_) => return Err("Timed out waiting for Vertex AI dictation setup.".to_owned()),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiveReply {
    server_content: Option<ServerContent>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerContent {
    interim_input_transcription: Option<TranscriptionFragment>,
    input_transcription: Option<TranscriptionFragment>,
    #[serde(default)]
    generation_complete: bool,
    #[serde(default)]
    turn_complete: bool,
}

#[derive(Deserialize)]
struct TranscriptionFragment {
    #[serde(default)]
    text: String,
}

fn handle_incoming(
    incoming: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>,
    events: &mpsc::UnboundedSender<DictationEvent>,
) -> Result<bool, String> {
    parse_incoming(incoming, events).map(|(open, _)| open)
}

fn handle_incoming_finalizing(
    incoming: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>,
    events: &mpsc::UnboundedSender<DictationEvent>,
) -> Result<bool, String> {
    parse_incoming(incoming, events).map(|(open, done)| open && !done)
}

fn parse_incoming(
    incoming: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>,
    events: &mpsc::UnboundedSender<DictationEvent>,
) -> Result<(bool, bool), String> {
    let reply = match incoming {
        Some(Ok(Message::Text(text))) => serde_json::from_str::<LiveReply>(&text),
        Some(Ok(Message::Binary(bytes))) => serde_json::from_slice::<LiveReply>(&bytes),
        Some(Ok(Message::Close(Some(frame))))
            if !matches!(frame.code, CloseCode::Normal | CloseCode::Away) =>
        {
            let reason = if frame.reason.is_empty() {
                format!("status {}", u16::from(frame.code))
            } else {
                frame.reason.to_string()
            };
            return Err(format!("Vertex AI closed dictation: {reason}"));
        }
        Some(Ok(Message::Close(_))) | None => return Ok((false, true)),
        Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {
            return Ok((true, false));
        }
        Some(Err(error)) => return Err(format!("Dictation stream error: {error}")),
    };
    let Ok(reply) = reply else {
        return Ok((true, false));
    };
    let Some(content) = reply.server_content else {
        return Ok((true, false));
    };
    if let Some(interim) = content.interim_input_transcription {
        let _ = events.send(DictationEvent::Interim(interim.text));
    }
    if let Some(finalized) = content.input_transcription {
        let _ = events.send(DictationEvent::Committed(finalized.text));
    }
    Ok((true, content.generation_complete || content.turn_complete))
}

#[cfg(test)]
mod tests;
