//! Composer dictation state: caches and pre-warms a Host-minted Vertex token,
//! opens live microphone capture immediately, and writes `VERBATIM` transcripts
//! into the composer.

mod halo;
mod token_cache;

use std::time::{Duration, Instant};

use gpui_kit::{Context, Task, Window, component::input::Position};
use renoa_rcp_wire::TaskId;
use tokio::sync::mpsc;

pub(super) use halo::{
    paint_dictation_halo, paint_dictation_sheen, paint_voice_button_ripple, paint_voice_glyph,
};

use super::{Chats, keys};
use crate::dictation::{
    self, DictationEvent, DictationHandle, EVENT_CHANNEL_CAPACITY, append_committed, compose_text,
};
use token_cache::{TokenCache, await_token_or_fail, current_unix_ms, request_host_token};

const ANIM_FRAME: Duration = Duration::from_millis(16);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum DictatePhase {
    #[default]
    Idle,
    Connecting,
    Listening,
    Finalizing,
}

/// Active-only dictation state; dropping it cancels the Tokio recorder/socket
/// handle, UI worker, and animation ticker together so idle holds zero live state.
struct ActiveSession {
    phase: DictatePhase,
    level: f32,
    smooth_level: f32,
    started_at: Instant,
    task_id: TaskId,
    prefix: String,
    committed: String,
    interim: String,
    rendered: String,
    handle: Option<DictationHandle>,
    _worker: Option<Task<()>>,
    _anim: Option<Task<()>>,
}

#[derive(Default)]
pub(super) struct DictateState {
    pub(super) notice: Option<String>,
    generation: u64,
    session: Option<ActiveSession>,
    pub(super) tokens: TokenCache,
}

impl DictateState {
    #[cfg(test)]
    pub(super) const fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) const fn active(&self) -> bool {
        self.session.is_some()
    }

    pub(super) fn clear_token_cache(&mut self) {
        self.tokens.clear();
    }

    pub(super) fn phase(&self) -> DictatePhase {
        self.session
            .as_ref()
            .map_or(DictatePhase::Idle, |session| session.phase)
    }

    pub(super) fn smooth_level(&self) -> f32 {
        self.session
            .as_ref()
            .map_or(0.0, |session| session.smooth_level)
    }

    pub(super) fn elapsed_secs(&self) -> f32 {
        self.session
            .as_ref()
            .map_or(0.0, |session| session.started_at.elapsed().as_secs_f32())
    }

    pub(super) fn status_hint(&self) -> Option<String> {
        match self.phase() {
            DictatePhase::Idle => None,
            DictatePhase::Connecting => Some("Starting dictation…".to_owned()),
            DictatePhase::Listening => Some(format!(
                "Listening · {} or Esc to finish",
                keys::shown("⌘D")
            )),
            DictatePhase::Finalizing => Some("Finishing dictation…".to_owned()),
        }
    }
}

impl Chats {
    /// Whether dictation can currently be started or stopped from the active view.
    pub(super) fn can_dictate(&self) -> bool {
        self.on_chat()
            && self.sheet.is_none()
            && self.jumping.is_none()
            && (self.dictation.active() || (self.linked && self.chosen_task().is_some()))
    }

    /// Starts live dictation when idle, or stops & finalizes when listening.
    pub(super) fn toggle_dictation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.dictation.phase() {
            DictatePhase::Idle => self.start_dictation(window, cx),
            DictatePhase::Listening => self.stop_dictation(cx),
            DictatePhase::Connecting | DictatePhase::Finalizing => self.cancel_dictation(cx),
        }
    }

    /// Stops active dictation and waits briefly for the final verbatim segment.
    pub(super) fn stop_dictation(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.dictation.session.as_mut() else {
            return;
        };
        if session.phase != DictatePhase::Listening {
            self.cancel_dictation(cx);
            return;
        }
        session.phase = DictatePhase::Finalizing;
        session.level = 0.0;
        if let Some(handle) = session.handle.as_mut() {
            handle.stop();
        }
        cx.notify();
    }

    /// Cancels active dictation if the user actually modified the composer text.
    ///
    /// No-op keystrokes such as Forward Delete at the end of the draft still emit
    /// `InputEvent::Change` without altering the text, so compare against the last
    /// value rendered by the dictation session.
    pub(super) fn on_composer_change(&mut self, cx: &mut Context<Self>) {
        let changed = self
            .dictation
            .session
            .as_ref()
            .is_some_and(|session| self.composer.read(cx).value().as_ref() != session.rendered);
        if changed {
            self.cancel_dictation(cx);
        }
    }

    /// Immediately aborts any in-flight dictation without altering the composer.
    pub(super) fn cancel_dictation(&mut self, cx: &mut Context<Self>) {
        if self.dictation.session.is_none() {
            return;
        }
        self.dictation.generation = self.dictation.generation.wrapping_add(1);
        if let Some(mut session) = self.dictation.session.take()
            && let Some(handle) = session.handle.take()
        {
            handle.cancel();
        }
        cx.notify();
    }

    fn start_dictation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task_id) = self.chosen_task() else {
            return;
        };
        if !self.on_chat() || !self.linked || self.sheet.is_some() || self.jumping.is_some() {
            return;
        }
        self.dictation.generation = self.dictation.generation.wrapping_add(1);
        let generation = self.dictation.generation;
        self.dictation.notice = None;
        let prefix = self.composer.read(cx).value().to_string();
        let rendered = prefix.clone();
        self.dictation.session = Some(ActiveSession {
            phase: DictatePhase::Connecting,
            level: 0.0,
            smooth_level: 0.0,
            started_at: Instant::now(),
            task_id,
            prefix,
            committed: String::new(),
            interim: String::new(),
            rendered,
            handle: None,
            _worker: None,
            _anim: None,
        });

        let cached = self.dictation.tokens.fresh(current_unix_ms());
        let pending_rx = if cached.is_some() {
            None
        } else {
            match request_host_token(self) {
                Ok(rx) => Some(rx),
                Err(message) => {
                    self.fail_dictation(generation, message, cx);
                    return;
                }
            }
        };

        let worker = cx.spawn_in(window, async move |this, cx| {
            let (mut token, mut used_cached) = if let Some(token) = cached {
                (token, true)
            } else {
                let Some(rx) = pending_rx else { return };
                let Some(token) = await_token_or_fail(rx, &this, cx, generation).await else {
                    return;
                };
                (token, false)
            };

            loop {
                let (tx, mut events) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
                let started = this.update(cx, |this, cx| {
                    let stale = this.dictation.generation != generation
                        || this.chosen_task() != Some(task_id)
                        || !this.on_chat()
                        || this.sheet.is_some()
                        || this.jumping.is_some();
                    if stale {
                        if this.dictation.generation == generation {
                            this.cancel_dictation(cx);
                        }
                        return false;
                    }
                    let Some(session) = this.dictation.session.as_mut() else {
                        return false;
                    };
                    if session.task_id != task_id {
                        this.cancel_dictation(cx);
                        return false;
                    }
                    session.handle = Some(dictation::start(token, tx));
                    true
                });
                if !matches!(started, Ok(true)) {
                    return;
                }

                let mut retry_fresh = false;
                while let Some(event) = events.recv().await {
                    if let DictationEvent::AuthRejected(msg) = event {
                        if used_cached {
                            retry_fresh = true;
                            break;
                        }
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.dictation.clear_token_cache();
                            this.apply_dictation_event(
                                generation,
                                task_id,
                                DictationEvent::Error(msg),
                                window,
                                cx,
                            )
                        });
                        continue;
                    }
                    let keep_going = this.update_in(cx, |this, window, cx| {
                        this.apply_dictation_event(generation, task_id, event, window, cx)
                    });
                    if !matches!(keep_going, Ok(true)) {
                        return;
                    }
                }

                if !retry_fresh {
                    break;
                }
                let refresh_rx = this.update(cx, |this, cx| {
                    this.dictation.clear_token_cache();
                    if this.dictation.generation != generation {
                        return None;
                    }
                    let session = this.dictation.session.as_mut()?;
                    if session.phase == DictatePhase::Finalizing {
                        this.cancel_dictation(cx);
                        return None;
                    }
                    session.phase = DictatePhase::Connecting;
                    session.handle = None;
                    let rx = match request_host_token(this) {
                        Ok(rx) => rx,
                        Err(message) => {
                            this.fail_dictation(generation, message, cx);
                            return None;
                        }
                    };
                    cx.notify();
                    Some(rx)
                });
                let Ok(Some(rx)) = refresh_rx else {
                    return;
                };
                let Some(fresh) = await_token_or_fail(rx, &this, cx, generation).await else {
                    return;
                };
                token = fresh;
                used_cached = false;
            }

            let _ = this.update(cx, |this, cx| {
                if this.dictation.generation == generation && this.dictation.active() {
                    this.cancel_dictation(cx);
                }
            });
        });
        let anim = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(ANIM_FRAME).await;
                let keep_going = this.update(cx, |this, cx| {
                    if this.dictation.generation != generation {
                        return false;
                    }
                    let Some(session) = this.dictation.session.as_mut() else {
                        return false;
                    };
                    let target = session.level.clamp(0.0, 1.0);
                    let rate = if target > session.smooth_level {
                        0.42
                    } else {
                        0.14
                    };
                    session.smooth_level += (target - session.smooth_level) * rate;
                    cx.notify();
                    true
                });
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
            }
        });
        if let Some(session) = self.dictation.session.as_mut() {
            session._worker = Some(worker);
            session._anim = Some(anim);
        }
        cx.notify();
    }

    pub(super) fn apply_dictation_event(
        &mut self,
        generation: u64,
        task_id: TaskId,
        event: DictationEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.dictation.generation != generation {
            return false;
        }
        if self.chosen_task() != Some(task_id)
            || !self.on_chat()
            || self.sheet.is_some()
            || self.jumping.is_some()
        {
            self.cancel_dictation(cx);
            return false;
        }
        match event {
            DictationEvent::Listening => {
                let Some(session) = self.dictation.session.as_mut() else {
                    return false;
                };
                session.phase = DictatePhase::Listening;
                self.composer
                    .update(cx, |composer, cx| composer.focus(window, cx));
            }
            DictationEvent::Level(level) => {
                if let Some(session) = self.dictation.session.as_mut()
                    && session.phase == DictatePhase::Listening
                {
                    session.level = level;
                }
            }
            DictationEvent::Interim(text) => {
                if let Some(session) = self.dictation.session.as_mut() {
                    session.interim = text;
                }
                self.sync_dictated_composer(window, cx);
            }
            DictationEvent::Committed(text) => {
                if let Some(session) = self.dictation.session.as_mut() {
                    append_committed(&mut session.committed, &text);
                    session.interim.clear();
                }
                self.sync_dictated_composer(window, cx);
            }
            DictationEvent::AuthRejected(message) | DictationEvent::Error(message) => {
                self.dictation.notice = Some(message);
            }
            DictationEvent::Stopped => {
                self.dictation.session = None;
                cx.notify();
                return false;
            }
        }
        cx.notify();
        true
    }

    fn sync_dictated_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.dictation.session.as_mut() else {
            return;
        };
        let value = compose_text(&session.prefix, &session.committed, &session.interim);
        session.rendered = value.clone();
        let end = end_position(&value);
        self.composer.update(cx, |composer, cx| {
            composer.set_value(value, window, cx);
            composer.set_cursor_position(end, window, cx);
        });
    }

    pub(super) fn fail_dictation(
        &mut self,
        generation: u64,
        message: &str,
        cx: &mut Context<Self>,
    ) {
        if self.dictation.generation != generation {
            return;
        }
        if let Some(mut session) = self.dictation.session.take()
            && let Some(handle) = session.handle.take()
        {
            handle.cancel();
        }
        self.dictation.notice = Some(message.to_owned());
        cx.notify();
    }
}

/// Cursor position at the very end of a (potentially multi-line) composer string.
pub(super) fn end_position(text: &str) -> Position {
    let line = u32::try_from(text.bytes().filter(|&b| b == b'\n').count()).unwrap_or(u32::MAX);
    let col = u32::try_from(
        text.rsplit('\n')
            .next()
            .map_or(0, |tail| tail.chars().count()),
    )
    .unwrap_or(u32::MAX);
    Position::new(line, col)
}
