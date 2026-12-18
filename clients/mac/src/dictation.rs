//! Live streaming dictation over Vertex AI (`gemini-transcribe-live-1`) in `VERBATIM` mode.
//!
//! Microphone capture opens immediately on start and buffers PCM chunks in a
//! bounded queue while the Vertex WebSocket connects and completes setup in
//! parallel, flushing every captured syllable as soon as `setupComplete` lands.

pub(crate) mod audio;
mod transcript;
mod wire;

pub(crate) use transcript::{append_committed, compose_text};

use std::{collections::VecDeque, time::Duration};

use futures_util::{FutureExt as _, SinkExt as _, StreamExt as _};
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
        http::{
            Request,
            header::{AUTHORIZATION, HeaderName, HeaderValue},
        },
    },
};

use audio::{MicStream, PcmChunk};
use wire::{
    FinalizeTracker, encode_audio_end, encode_audio_frame, encode_setup_message, parse_incoming,
    wait_for_setup_complete,
};

const SETUP_TIMEOUT: Duration = Duration::from_secs(12);
const SEND_TIMEOUT: Duration = Duration::from_secs(5);
const FINALIZE_TIMEOUT: Duration = Duration::from_secs(3);
/// Bounded flush wait when quiet audio was sent on an uncommitted first turn
/// (covers EU RTT for soft whispers without hanging a full 3 s on pure silence).
const QUIET_FIRST_TURN_TIMEOUT: Duration = Duration::from_secs(1);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
/// Cap on buffered WebSocket frames drained non-blockingly when Stop wins `select!`.
const MAX_STOP_DRAIN_FRAMES: usize = 64;
/// Cap on 100 ms PCM chunks buffered while Vertex connects (`100 * 100 ms = 10 s`, ~320 KiB).
const MAX_PREBUFFER_CHUNKS: usize = 100;

/// Bounded capacity for dictation UI events; loudness meter samples drop on backpressure.
pub(crate) const EVENT_CHANNEL_CAPACITY: usize = 64;

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Short-lived Vertex AI dictation session parameters returned by `POST /v1/host/dictation/token`.
#[derive(Clone, Deserialize)]
pub(crate) struct DictationToken {
    pub(crate) access_token: String,
    pub(crate) project_id: String,
    pub(crate) location: String,
    pub(crate) model: String,
    pub(crate) ws_url: String,
    #[serde(default)]
    pub(crate) expires_at_ms: Option<u64>,
}

/// Progress and transcript updates pushed to the UI while dictating.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DictationEvent {
    Listening,
    Level(f32),
    Interim(String),
    Committed(String),
    /// Emitted when Vertex rejects credentials during connect/setup so a cached
    /// token can be invalidated and retried once with a freshly minted token.
    AuthRejected(String),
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
            let event = match error {
                SessionError::AuthRejected(msg) => DictationEvent::AuthRejected(msg),
                SessionError::Failed(msg) => DictationEvent::Error(msg),
            };
            let _ = events.send(event).await;
        }
        let _ = events.send(DictationEvent::Stopped).await;
    });
    DictationHandle {
        stop_tx: Some(stop_tx),
        task,
    }
}

pub(super) enum SessionError {
    AuthRejected(String),
    Failed(String),
}

impl From<String> for SessionError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

enum AudioInput {
    Mic(Box<MicStream>),
    #[cfg(test)]
    Channel(mpsc::Receiver<PcmChunk>),
}

impl AudioInput {
    async fn next_chunk(&mut self) -> Result<Option<PcmChunk>, String> {
        match self {
            Self::Mic(mic) => mic.next_chunk().await,
            #[cfg(test)]
            Self::Channel(rx) => Ok(rx.recv().await),
        }
    }

    async fn stop(self) {
        match self {
            Self::Mic(mic) => mic.stop().await,
            #[cfg(test)]
            Self::Channel(rx) => drop(rx),
        }
    }
}

fn build_ws_request(
    token: &DictationToken,
    allow_ws_loopback: bool,
) -> Result<Request<()>, String> {
    let scheme_ok = token.ws_url.starts_with("wss://")
        || (allow_ws_loopback && token.ws_url.starts_with("ws://127.0.0.1:"));
    if !scheme_ok {
        return Err("Dictation endpoint must use wss://".to_owned());
    }
    let mut request = token
        .ws_url
        .as_str()
        .into_client_request()
        .map_err(|error| format!("Invalid Vertex WebSocket URL: {error}"))?;
    let mut auth = HeaderValue::from_str(&format!("Bearer {}", token.access_token))
        .map_err(|_| "Invalid Vertex access token header".to_owned())?;
    auth.set_sensitive(true);
    let project = HeaderValue::from_str(&token.project_id)
        .map_err(|_| "Invalid Vertex project header".to_owned())?;
    request.headers_mut().insert(AUTHORIZATION, auth);
    request
        .headers_mut()
        .insert(HeaderName::from_static("x-goog-user-project"), project);
    Ok(request)
}

async fn connect_and_setup(
    request: Request<()>,
    setup_json: String,
) -> Result<WsStream, SessionError> {
    let (mut socket, _) = timeout(SETUP_TIMEOUT, connect_async(request))
        .await
        .map_err(|_| {
            SessionError::Failed("Timed out connecting to Vertex AI dictation.".to_owned())
        })?
        .map_err(|error| {
            let msg = format!("Could not connect to Vertex AI dictation: {error}");
            if matches!(
                &error,
                tokio_tungstenite::tungstenite::Error::Http(resp)
                    if matches!(resp.status().as_u16(), 401 | 403)
            ) {
                SessionError::AuthRejected(msg)
            } else {
                SessionError::Failed(msg)
            }
        })?;

    timeout(SEND_TIMEOUT, socket.send(Message::Text(setup_json.into())))
        .await
        .map_err(|_| SessionError::Failed("Timed out configuring Vertex AI dictation.".to_owned()))?
        .map_err(|error| {
            SessionError::Failed(format!("Failed to configure dictation session: {error}"))
        })?;

    wait_for_setup_complete(&mut socket).await?;
    Ok(socket)
}

async fn send_audio_chunk(socket: &mut WsStream, bytes: &[u8]) -> Result<(), String> {
    let frame = encode_audio_frame(bytes)?;
    timeout(SEND_TIMEOUT, socket.send(Message::Text(frame.into())))
        .await
        .map_err(|_| "Timed out sending audio to Vertex AI.".to_owned())?
        .map_err(|error| format!("Dictation connection lost: {error}"))
}

async fn run_session(
    token: DictationToken,
    stop_rx: oneshot::Receiver<()>,
    events: &mpsc::Sender<DictationEvent>,
) -> Result<(), SessionError> {
    let request = build_ws_request(&token, false)?;
    let setup_json = encode_setup_message(&token)?;
    let audio = AudioInput::Mic(Box::new(MicStream::start()?));
    run_session_with_audio(request, setup_json, audio, stop_rx, events).await
}

async fn run_session_with_audio(
    request: Request<()>,
    setup_json: String,
    audio: AudioInput,
    mut stop_rx: oneshot::Receiver<()>,
    events: &mpsc::Sender<DictationEvent>,
) -> Result<(), SessionError> {
    // Enter Listening immediately as soon as mic capture starts so the user can
    // speak on millisecond 0 while Vertex completes TLS + setup in parallel.
    if events.send(DictationEvent::Listening).await.is_err() {
        audio.stop().await;
        return Ok(());
    }

    let mut prebuffer: VecDeque<PcmChunk> = VecDeque::with_capacity(32);
    let mut connect = Box::pin(connect_and_setup(request, setup_json));
    let mut audio_opt = Some(audio);
    let mut socket = loop {
        let Some(mic) = audio_opt.as_mut() else {
            break connect.await?;
        };
        tokio::select! {
            biased;
            _ = &mut stop_rx => {
                if let Some(mic) = audio_opt.take() {
                    mic.stop().await;
                }
                if prebuffer.is_empty() {
                    return Ok(());
                }
                break connect.await?;
            }
            connected = &mut connect => {
                match connected {
                    Ok(socket) => break socket,
                    Err(error) => {
                        if let Some(mic) = audio_opt.take() {
                            mic.stop().await;
                        }
                        return Err(error);
                    }
                }
            }
            chunk = mic.next_chunk() => {
                match chunk {
                    Ok(Some(pcm)) => {
                        let _ = events.try_send(DictationEvent::Level(pcm.level));
                        if prebuffer.len() >= MAX_PREBUFFER_CHUNKS {
                            prebuffer.pop_front();
                        }
                        prebuffer.push_back(pcm);
                    }
                    Ok(None) => {
                        if let Some(mic) = audio_opt.take() {
                            mic.stop().await;
                        }
                        if prebuffer.is_empty() {
                            return Ok(());
                        }
                        break connect.await?;
                    }
                    Err(error) => {
                        if let Some(mic) = audio_opt.take() {
                            mic.stop().await;
                        }
                        return Err(SessionError::Failed(error));
                    }
                }
            }
        }
    };

    let stopped_before_setup = audio_opt.is_none();
    let mut tracker = FinalizeTracker::default();
    while let Some(pcm) = prebuffer.pop_front() {
        tracker.on_audio_chunk(pcm.level);
        if let Err(error) = send_audio_chunk(&mut socket, &pcm.bytes).await {
            if let Some(mic) = audio_opt.take() {
                mic.stop().await;
            }
            return Err(SessionError::Failed(error));
        }
    }

    if let Some(mut mic) = audio_opt.take() {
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
                            tracker.on_audio_chunk(pcm.level);
                            let _ = events.try_send(DictationEvent::Level(pcm.level));
                            send_audio_chunk(&mut socket, &pcm.bytes).await?;
                        }
                        None => {
                            mic.stop().await;
                            break;
                        }
                    }
                }
                incoming = socket.next() => {
                    let outcome = parse_incoming(incoming, events).await?;
                    tracker.on_frame(outcome);
                    if outcome.closed {
                        mic.stop().await;
                        return Ok(());
                    }
                }
            }
        }
        // Drain any already-buffered frames that arrived before Stop won the biased
        // select so queued ACTIVITY_START / Interim / Committed events are never lost.
        for _ in 0..MAX_STOP_DRAIN_FRAMES {
            let Some(incoming) = socket.next().now_or_never() else {
                break;
            };
            let outcome = parse_incoming(incoming, events).await?;
            tracker.on_frame(outcome);
            if outcome.closed {
                return Ok(());
            }
        }
    }

    if let Some(wait) = tracker.finalize_timeout(
        stopped_before_setup,
        FINALIZE_TIMEOUT,
        QUIET_FIRST_TURN_TIMEOUT,
    ) {
        if let Ok(end) = encode_audio_end() {
            let _ = timeout(SEND_TIMEOUT, socket.send(Message::Text(end.into()))).await;
        }
        let deadline = Instant::now() + wait;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let Ok(incoming) = timeout(remaining, socket.next()).await else {
                break;
            };
            let outcome = parse_incoming(incoming, events).await?;
            if tracker.on_finalize_frame(outcome) {
                break;
            }
        }
    }
    let _ = timeout(CLOSE_TIMEOUT, socket.close(None)).await;
    Ok(())
}

#[cfg(test)]
mod tests;
