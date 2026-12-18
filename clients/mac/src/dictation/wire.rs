//! Wire protocol encoding and reply parsing for Vertex AI `BidiGenerateContent`
//! live dictation (`gemini-3.5-transcribe-live` in `VERBATIM` mode).

use base64::{Engine as _, engine::general_purpose};
use futures_util::{SinkExt as _, StreamExt as _};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use tokio::{
    sync::mpsc,
    time::{Instant, timeout},
};
use tokio_tungstenite::tungstenite::{Message, protocol::frame::coding::CloseCode};

use super::{DictationEvent, DictationToken, SEND_TIMEOUT, SETUP_TIMEOUT, SessionError, WsStream};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SetupEnvelope {
    setup: SetupBody,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SetupBody {
    model: String,
    generation_config: GenerationConfig,
    input_audio_transcription: AudioTranscriptionConfig,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GenerationConfig {
    response_modalities: [&'static str; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AudioTranscriptionConfig {
    mode: &'static str,
    language_codes: [&'static str; 0],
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

pub(super) fn encode_setup_message(token: &DictationToken) -> Result<String, String> {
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
            },
        },
    };
    serde_json::to_string(&envelope)
        .map_err(|error| format!("Failed to serialize dictation setup: {error}"))
}

pub(super) fn encode_audio_frame(bytes: &[u8]) -> Result<String, String> {
    let encoded = general_purpose::STANDARD.encode(bytes);
    serde_json::to_string(&AudioFrameEnvelope {
        realtime_input: RealtimeAudio {
            audio: AudioPayload {
                data: &encoded,
                mime_type: "audio/pcm;rate=16000",
            },
        },
    })
    .map_err(|error| format!("Failed to encode audio frame: {error}"))
}

pub(super) fn encode_audio_end() -> Result<String, String> {
    serde_json::to_string(&AudioEndEnvelope {
        realtime_input: RealtimeAudioEnd {
            audio_stream_end: true,
        },
    })
    .map_err(|error| format!("Failed to encode audio stream end: {error}"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetupReply {
    setup_complete: Option<IgnoredAny>,
}

pub(super) async fn wait_for_setup_complete(socket: &mut WsStream) -> Result<(), SessionError> {
    let deadline = Instant::now() + SETUP_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(SessionError::Failed(
                "Timed out waiting for Vertex AI dictation setup.".to_owned(),
            ));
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
                let is_policy = frame
                    .as_ref()
                    .is_some_and(|f| matches!(f.code, CloseCode::Policy));
                let reason = frame
                    .map(|f| f.reason.to_string())
                    .filter(|r| !r.is_empty())
                    .unwrap_or_else(|| "connection closed during setup".to_owned());
                let msg = format!("Vertex AI rejected dictation setup: {reason}");
                let lower = reason.to_ascii_lowercase();
                if is_policy
                    || lower.contains("unauthenticated")
                    || lower.contains("unauthorized")
                    || lower.contains("invalid_grant")
                    || lower.contains("token")
                {
                    return Err(SessionError::AuthRejected(msg));
                }
                return Err(SessionError::Failed(msg));
            }
            Ok(Some(Ok(Message::Pong(_) | Message::Frame(_)))) => {}
            Ok(Some(Err(error))) => {
                return Err(SessionError::Failed(format!(
                    "Vertex AI setup error: {error}"
                )));
            }
            Ok(None) => {
                return Err(SessionError::Failed(
                    "Vertex AI closed dictation before setup completed.".to_owned(),
                ));
            }
            Err(_) => {
                return Err(SessionError::Failed(
                    "Timed out waiting for Vertex AI dictation setup.".to_owned(),
                ));
            }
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

pub(super) enum StreamStep {
    Continue,
    TurnDone,
    Closed,
}

pub(super) async fn parse_incoming(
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
