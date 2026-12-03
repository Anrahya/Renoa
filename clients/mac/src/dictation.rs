//! Live streaming dictation over Vertex AI (`gemini-3.5-transcribe-live`) in `VERBATIM` mode.

pub(crate) mod audio;
mod transcript;

pub(crate) use transcript::{append_committed, compose_text};

use std::time::Duration;

use base64::{Engine as _, engine::general_purpose};
use futures_util::{SinkExt as _, StreamExt as _};
use serde::{Deserialize, Serialize, de::IgnoredAny};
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

/// Bounded capacity for dictation UI events; loudness meter samples drop on backpressure.
pub(crate) const EVENT_CHANNEL_CAPACITY: usize = 64;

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
    events: mpsc::Sender<DictationEvent>,
) -> DictationHandle {
    let (stop_tx, stop_rx) = oneshot::channel();
    let task = crate::link::runtime().spawn(async move {
        if let Err(error) = run_session(token, stop_rx, &events).await {
            let _ = events.send(DictationEvent::Error(error)).await;
        }
        let _ = events.send(DictationEvent::Stopped).await;
    });
    DictationHandle {
        stop_tx: Some(stop_tx),
        task,
    }
}

#[derive(Serialize)]
struct SetupEnvelope<'a> {
    setup: SetupBody<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SetupBody<'a> {
    model: String,
    generation_config: GenerationConfig,
    input_audio_transcription: AudioTranscriptionConfig<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GenerationConfig {
    response_modalities: [&'static str; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AudioTranscriptionConfig<'a> {
    mode: &'static str,
    language_codes: [&'static str; 0],
    custom_vocabulary: &'a [String],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AudioFrameEnvelope<'a> {
    realtime_input: RealtimeAudio<'a>,
}

#[derive(Serialize)]
struct RealtimeAudio<'a> {
    audio: AudioPayload<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AudioPayload<'a> {
    data: &'a str,
    mime_type: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AudioEndEnvelope {
    realtime_input: RealtimeAudioEnd,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RealtimeAudioEnd {
    audio_stream_end: bool,
}

fn encode_setup_message(token: &DictationToken) -> Result<String, String> {
    let envelope = SetupEnvelope {
        setup: SetupBody {
            model: format!(
                "projects/{}/locations/{}/publishers/google/models/{}",
                token.project_id, token.location, token.model
            ),
            generation_config: GenerationConfig {
                response_modalities: ["TEXT"],
            },
            input_audio_transcription: AudioTranscriptionConfig {
                mode: "VERBATIM",
                language_codes: [],
                custom_vocabulary: &token.vocabulary,
            },
        },
    };
    serde_json::to_string(&envelope)
        .map_err(|error| format!("Failed to serialize dictation setup: {error}"))
}

async fn run_session(
    token: DictationToken,
    mut stop_rx: oneshot::Receiver<()>,
    events: &mpsc::Sender<DictationEvent>,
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

    let setup_json = encode_setup_message(&token)?;
    timeout(SEND_TIMEOUT, socket.send(Message::Text(setup_json.into())))
        .await
        .map_err(|_| "Timed out configuring Vertex AI dictation.".to_owned())?
        .map_err(|error| format!("Failed to configure dictation session: {error}"))?;

    wait_for_setup_complete(&mut socket).await?;

    let mut mic = MicStream::start()?;
    if events.send(DictationEvent::Listening).await.is_err() {
        mic.stop().await;
        return Ok(());
    }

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
                        let _ = events.try_send(DictationEvent::Level(pcm.level));
                        let encoded = general_purpose::STANDARD.encode(&pcm.bytes);
                        let frame = serde_json::to_string(&AudioFrameEnvelope {
                            realtime_input: RealtimeAudio {
                                audio: AudioPayload {
                                    data: &encoded,
                                    mime_type: "audio/pcm;rate=16000",
                                },
                            },
                        })
                        .map_err(|error| format!("Failed to encode audio frame: {error}"))?;
                        timeout(SEND_TIMEOUT, socket.send(Message::Text(frame.into())))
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
                if matches!(parse_incoming(incoming, events).await?, StreamStep::Closed) {
                    mic.stop().await;
                    return Ok(());
                }
            }
        }
    }

    if saw_audio {
        if let Ok(end) = serde_json::to_string(&AudioEndEnvelope {
            realtime_input: RealtimeAudioEnd {
                audio_stream_end: true,
            },
        }) {
            let _ = timeout(SEND_TIMEOUT, socket.send(Message::Text(end.into()))).await;
        }
        let deadline = Instant::now() + FINALIZE_TIMEOUT;
        while let Ok(incoming) = timeout(
            deadline.saturating_duration_since(Instant::now()),
            socket.next(),
        )
        .await
        {
            if !matches!(
                parse_incoming(incoming, events).await?,
                StreamStep::Continue
            ) {
                break;
            }
        }
    }
    let _ = timeout(CLOSE_TIMEOUT, socket.close(None)).await;
    Ok(())
}

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetupReply {
    setup_complete: Option<IgnoredAny>,
}

async fn wait_for_setup_complete(socket: &mut WsStream) -> Result<(), String> {
    let deadline = Instant::now() + SETUP_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("Timed out waiting for Vertex AI dictation setup.".to_owned());
        }
        match timeout(remaining, socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                let parsed: SetupReply = serde_json::from_str(&text)
                    .map_err(|error| format!("Invalid Vertex setup reply: {error}"))?;
                if parsed.setup_complete.is_some() {
                    return Ok(());
                }
            }
            Ok(Some(Ok(Message::Binary(bytes)))) => {
                let parsed: SetupReply = serde_json::from_slice(&bytes)
                    .map_err(|error| format!("Invalid Vertex setup reply: {error}"))?;
                if parsed.setup_complete.is_some() {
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

enum StreamStep {
    Continue,
    TurnDone,
    Closed,
}

async fn parse_incoming(
    incoming: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>,
    events: &mpsc::Sender<DictationEvent>,
) -> Result<StreamStep, String> {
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
        Some(Ok(Message::Close(_))) | None => return Ok(StreamStep::Closed),
        Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {
            return Ok(StreamStep::Continue);
        }
        Some(Err(error)) => return Err(format!("Dictation stream error: {error}")),
    };
    let Ok(reply) = reply else {
        return Ok(StreamStep::Continue);
    };
    let Some(content) = reply.server_content else {
        return Ok(StreamStep::Continue);
    };
    if let Some(interim) = content.interim_input_transcription
        && events
            .send(DictationEvent::Interim(interim.text))
            .await
            .is_err()
    {
        return Ok(StreamStep::Closed);
    }
    if let Some(finalized) = content.input_transcription
        && events
            .send(DictationEvent::Committed(finalized.text))
            .await
            .is_err()
    {
        return Ok(StreamStep::Closed);
    }
    if content.generation_complete || content.turn_complete {
        Ok(StreamStep::TurnDone)
    } else {
        Ok(StreamStep::Continue)
    }
}

#[cfg(test)]
mod tests;
