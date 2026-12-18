//! Wire protocol encoding and reply parsing for Vertex AI `BidiGenerateContent`
//! live dictation (`gemini-transcribe-live-1` in `VERBATIM` mode).

use std::time::Duration;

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
    voice_activity: Option<VoiceActivity>,
}

#[derive(Deserialize)]
struct VoiceActivity {
    #[serde(rename = "type", default)]
    kind: VoiceActivityKind,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
pub(super) enum VoiceActivityKind {
    #[serde(rename = "ACTIVITY_START")]
    Start,
    #[serde(rename = "ACTIVITY_END")]
    End,
    #[default]
    #[serde(other)]
    Other,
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

/// Normalized loudness threshold (`pcm_level` = `RMS * 4.5`) catching soft speech
/// (`~ -41 dBFS`) while staying above typical quiet room noise.
const SPEECH_ACTIVITY_LEVEL: f32 = 0.04;
/// Consecutive quiet 100 ms chunks (`300 ms`) required after a loud chunk before
/// accepting `generationComplete` / `turnComplete` as closing that turn.
const MIN_QUIET_CHUNKS_FOR_TURN_DONE: usize = 3;
/// Consecutive quiet 100 ms chunks (`1.5 s`) after an unconfirmed loud transient
/// before clearing the client-only speech latch.
const UNCONFIRMED_LOUD_DECAY_CHUNKS: usize = 15;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct FrameOutcome {
    pub(super) closed: bool,
    pub(super) voice_activity: Option<VoiceActivityKind>,
    pub(super) interim_active: Option<bool>,
    pub(super) committed: bool,
    pub(super) turn_done: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum TurnPhase {
    #[default]
    Idle,
    /// Server reported active speech (`ACTIVITY_START`) or a live interim hypothesis.
    Active { pending_interim: bool },
    /// Server reported `ACTIVITY_END` without an open interim; stays armed while
    /// `inputTranscription` is in flight and decays to `Idle` after 1.5 s of silence.
    Ending { quiet_chunks: usize },
    /// Server emitted `inputTranscription` and we are awaiting its matching `turn_done`.
    AwaitingTurnDone,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum LoudLatch {
    #[default]
    Quiet,
    /// A chunk exceeded `SPEECH_ACTIVITY_LEVEL`, followed by `quiet_chunks` quiet chunks.
    Recent { quiet_chunks: usize },
}

/// Tracks whether unfinalized speech is still in flight so Stop can close
/// immediately after an already-finalized pause without ever dropping new or
/// whispered utterances.
#[derive(Debug, Default)]
pub(super) struct FinalizeTracker {
    saw_audio: bool,
    saw_any_commit: bool,
    completed_any_turn: bool,
    turn: TurnPhase,
    loud: LoudLatch,
}

impl FinalizeTracker {
    pub(super) fn on_audio_chunk(&mut self, level: f32) {
        self.saw_audio = true;
        if level >= SPEECH_ACTIVITY_LEVEL {
            self.loud = LoudLatch::Recent { quiet_chunks: 0 };
            if matches!(self.turn, TurnPhase::AwaitingTurnDone) {
                self.turn = TurnPhase::Idle;
            }
            return;
        }
        if let TurnPhase::Ending { quiet_chunks } = &mut self.turn {
            *quiet_chunks = quiet_chunks.saturating_add(1);
            if *quiet_chunks >= UNCONFIRMED_LOUD_DECAY_CHUNKS {
                self.turn = TurnPhase::Idle;
            }
        }
        if let LoudLatch::Recent { quiet_chunks } = &mut self.loud {
            *quiet_chunks = quiet_chunks.saturating_add(1);
            if *quiet_chunks >= UNCONFIRMED_LOUD_DECAY_CHUNKS
                && matches!(self.turn, TurnPhase::Idle)
            {
                self.loud = LoudLatch::Quiet;
            }
        }
    }

    fn apply_pre_turn_done(&mut self, frame: FrameOutcome) {
        match frame.interim_active {
            Some(true) => {
                self.turn = TurnPhase::Active {
                    pending_interim: true,
                };
            }
            Some(false) => {
                if let TurnPhase::Active { pending_interim } = &mut self.turn {
                    *pending_interim = false;
                }
            }
            None => {}
        }
        if frame.committed {
            self.saw_any_commit = true;
            self.turn = TurnPhase::AwaitingTurnDone;
        }
        match frame.voice_activity {
            Some(VoiceActivityKind::Start) => {
                let pending_interim = matches!(
                    self.turn,
                    TurnPhase::Active {
                        pending_interim: true
                    }
                );
                self.turn = TurnPhase::Active { pending_interim };
            }
            Some(VoiceActivityKind::End) => {
                if matches!(
                    self.turn,
                    TurnPhase::Active {
                        pending_interim: false
                    }
                ) {
                    self.turn = TurnPhase::Ending { quiet_chunks: 0 };
                }
            }
            Some(VoiceActivityKind::Other) | None => {}
        }
    }

    pub(super) fn on_frame(&mut self, frame: FrameOutcome) {
        self.apply_pre_turn_done(frame);
        if frame.turn_done {
            // Consume AwaitingTurnDone unconditionally so a rejected generationComplete
            // cannot stay armed and let a trailing turnComplete falsely clear Turn 2.
            let matched_commit = matches!(self.turn, TurnPhase::AwaitingTurnDone);
            if matched_commit {
                self.turn = TurnPhase::Idle;
            }
            let quiet_enough = match self.loud {
                LoudLatch::Quiet => true,
                LoudLatch::Recent { quiet_chunks } => {
                    quiet_chunks >= MIN_QUIET_CHUNKS_FOR_TURN_DONE
                }
            };
            if matched_commit
                && frame.voice_activity != Some(VoiceActivityKind::Start)
                && quiet_enough
            {
                self.completed_any_turn = true;
                self.loud = LoudLatch::Quiet;
            }
        }
    }

    /// Processes a frame received during the post-`audioStreamEnd` finalize loop
    /// and returns `true` when flushing is complete (ignoring stale `turn_done`
    /// frames from an earlier turn while newer speech is still being transcribed).
    pub(super) fn on_finalize_frame(&mut self, frame: FrameOutcome) -> bool {
        if frame.closed {
            return true;
        }
        self.apply_pre_turn_done(frame);
        if frame.turn_done {
            let matched_commit = matches!(self.turn, TurnPhase::AwaitingTurnDone);
            if matched_commit {
                self.turn = TurnPhase::Idle;
            }
            let open_interim = matches!(
                self.turn,
                TurnPhase::Active {
                    pending_interim: true
                }
            );
            return frame.voice_activity != Some(VoiceActivityKind::Start)
                && !open_interim
                && (matched_commit || !self.saw_any_commit);
        }
        false
    }

    pub(super) fn finalize_timeout(
        &self,
        stopped_before_setup: bool,
        full: Duration,
        probe: Duration,
    ) -> Option<Duration> {
        if !self.saw_audio {
            return None;
        }
        if stopped_before_setup
            || !matches!(self.turn, TurnPhase::Idle)
            || !matches!(self.loud, LoudLatch::Quiet)
        {
            return Some(full);
        }
        (!self.completed_any_turn).then_some(probe)
    }
}

pub(super) async fn parse_incoming(
    incoming: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>,
    events: &mpsc::Sender<DictationEvent>,
) -> Result<FrameOutcome, String> {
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
        Some(Ok(Message::Close(_))) | None => {
            return Ok(FrameOutcome {
                closed: true,
                ..FrameOutcome::default()
            });
        }
        Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {
            return Ok(FrameOutcome::default());
        }
        Some(Err(error)) => return Err(format!("Dictation stream error: {error}")),
    };
    let Ok(reply) = reply else {
        return Ok(FrameOutcome::default());
    };
    let mut outcome = FrameOutcome {
        voice_activity: reply.voice_activity.map(|activity| activity.kind),
        ..FrameOutcome::default()
    };
    let Some(content) = reply.server_content else {
        return Ok(outcome);
    };
    if let Some(interim) = content.interim_input_transcription {
        outcome.interim_active = Some(!interim.text.trim().is_empty());
        if events
            .send(DictationEvent::Interim(interim.text))
            .await
            .is_err()
        {
            outcome.closed = true;
            return Ok(outcome);
        }
    }
    if let Some(finalized) = content.input_transcription {
        outcome.committed = true;
        if events
            .send(DictationEvent::Committed(finalized.text))
            .await
            .is_err()
        {
            outcome.closed = true;
            return Ok(outcome);
        }
    }
    outcome.turn_done = content.generation_complete || content.turn_complete;
    Ok(outcome)
}
