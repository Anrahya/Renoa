//! Pure 60 fps choreography engine for Living Renoa: full-screen walking
//! across the composer balcony, live typing tracking, automatic time/domain
//! wardrobe, animated origami MCP box state, text-pointing cues, pokes, and
//! free screen dragging.

use std::time::{Duration, Instant};

use gpui_kit::{MouseDownEvent, MouseMoveEvent, Pixels, Point, SharedString, Task};

use super::wardrobe::{DONE_QUIPS, POKE_QUIPS, auto_outfit_id};
use crate::face::{
    Mood,
    stage::{StageClip, StagePack},
};

pub(super) const DRAG_THRESHOLD_PX: f32 = 6.;
pub(super) const HOME_BALCONY_BOTTOM: f32 = 64.;
pub(super) const CHAT_BALCONY_BOTTOM: f32 = 58.;
const CHAT_POINT_BOTTOM: f32 = 154.;
const HOME_POINT_BOTTOM: f32 = 205.;
const MCP_STAGE_BOTTOM: f32 = 112.;

/// Active tool/MCP invocation observed from the open turn's live work trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ActiveToolProp {
    pub key: String,
    pub label: String,
}

/// Live workspace snapshot fed into [`Presence::step`] every frame.
#[derive(Debug, Clone)]
pub(super) struct PresenceInput {
    pub on_home: bool,
    pub has_asks: bool,
    pub typed_chars: usize,
    pub mood: Mood,
    pub working: bool,
    pub dictating: bool,
    pub voice_level: f32,
    pub doing: Option<String>,
    pub active_tool: Option<ActiveToolProp>,
    /// Local wall-clock hour (`0..=23`), injected at the UI boundary for determinism.
    pub hour: u32,
}

/// Stateful 60 fps autonomous & interactive Renoa presence owned by [`super::Chats`].
pub(in crate::chats) struct Presence {
    pub(super) visible: bool,
    pub(super) x_frac: f32,
    pub(super) x_vel: f32,
    pub(super) target_x_frac: f32,
    pub(super) bottom_px: f32,
    pub(super) bottom_vel: f32,
    pub(super) target_bottom_px: f32,
    pub(super) hop_y: f32,
    pub(super) hop_vel: f32,
    pub(super) burst: f32,
    pub(super) custom_pos: Option<(f32, f32)>,
    pub(super) dragging: bool,
    pub(super) dragged_far: bool,
    drag_start: Point<Pixels>,
    grab_origin: (f32, f32),
    pub(super) hovered: bool,
    pub(super) override_clip: Option<(StageClip, Instant)>,
    last_clip_key: Option<(&'static str, StageClip)>,
    last_outfit_id: Option<&'static str>,
    pub(super) clip_nonce: usize,
    pub(super) quip: Option<(SharedString, Instant)>,
    pub(super) pointing_until: Option<Instant>,
    pub(super) active_mcp: Option<ActiveToolProp>,
    pub(super) mcp_box_open: f32,
    poke_combo: usize,
    last_poke: Option<Instant>,
    was_working: bool,
    pub(super) elapsed: f64,
    next_roam_at: f64,
    roam_step: usize,
    pub(super) last_tick: Instant,
    pub(super) ticker: Option<Task<()>>,
}

impl Default for Presence {
    fn default() -> Self {
        Self {
            visible: true,
            x_frac: 0.84,
            x_vel: 0.,
            target_x_frac: 0.84,
            bottom_px: HOME_BALCONY_BOTTOM,
            bottom_vel: 0.,
            target_bottom_px: HOME_BALCONY_BOTTOM,
            hop_y: 0.,
            hop_vel: 0.,
            burst: 0.,
            custom_pos: None,
            dragging: false,
            dragged_far: false,
            drag_start: Point::default(),
            grab_origin: (0.84, HOME_BALCONY_BOTTOM),
            hovered: false,
            override_clip: None,
            last_clip_key: None,
            last_outfit_id: None,
            clip_nonce: 1,
            quip: None,
            pointing_until: None,
            active_mcp: None,
            mcp_box_open: 0.,
            poke_combo: 0,
            last_poke: None,
            was_working: false,
            elapsed: 0.,
            // Start first walk soon after launch so she feels immediately alive.
            next_roam_at: 3.5,
            roam_step: 0,
            last_tick: Instant::now(),
            ticker: None,
        }
    }
}

impl Presence {
    pub(in crate::chats) const fn is_visible(&self) -> bool {
        self.visible
    }

    pub(super) fn toggle_visible(&mut self) {
        self.visible = !self.visible;
        if !self.visible {
            self.dragging = false;
            self.ticker = None;
        }
    }

    pub(super) fn on_mouse_down(&mut self, event: &MouseDownEvent) {
        self.dragging = true;
        self.dragged_far = false;
        self.drag_start = event.position;
        self.grab_origin = (self.x_frac, self.bottom_px);
    }

    pub(super) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        main_w: f32,
        main_h: f32,
    ) -> bool {
        if !self.dragging {
            return false;
        }
        let dx = f32::from(event.position.x - self.drag_start.x);
        let dy = f32::from(event.position.y - self.drag_start.y);
        if !self.dragged_far && dx.hypot(dy) >= DRAG_THRESHOLD_PX {
            self.dragged_far = true;
            self.hop_y = 6.;
            self.hop_vel = 0.;
        }
        if !self.dragged_far {
            return false;
        }
        let w = main_w.max(320.);
        let h = main_h.max(320.);
        let next_x = (self.grab_origin.0 + dx / w).clamp(0.08, 0.92);
        let next_b = (self.grab_origin.1 - dy).clamp(14., (h - 220.).max(64.));
        self.x_frac = next_x;
        self.target_x_frac = next_x;
        self.bottom_px = next_b;
        self.target_bottom_px = next_b;
        self.x_vel = 0.;
        self.bottom_vel = 0.;
        true
    }

    pub(super) fn on_mouse_up(&mut self, pack: Option<&StagePack>) -> bool {
        if !self.dragging {
            return false;
        }
        self.dragging = false;
        if self.dragged_far {
            self.dragged_far = false;
            self.custom_pos = Some((self.x_frac, self.bottom_px));
            self.hop_vel = 95.;
            self.say("Nice balcony~", Duration::from_millis(1_800));
            return true;
        }
        self.poke(pack);
        true
    }

    pub(super) fn reset_perch(&mut self) {
        self.custom_pos = None;
        self.hop_vel = 155.;
        self.next_roam_at = self.elapsed + 2.0;
        self.say("Roaming free~", Duration::from_millis(1_800));
    }

    pub(super) fn poke(&mut self, pack: Option<&StagePack>) {
        let now = Instant::now();
        if self
            .last_poke
            .is_some_and(|prev| now.duration_since(prev) < Duration::from_secs(5))
        {
            self.poke_combo += 1;
        } else {
            self.poke_combo = 1;
        }
        self.last_poke = Some(now);
        self.hop_vel = 240.;
        self.burst = 1.0;

        let preferred = self.last_outfit_id.unwrap_or("red");
        let clip = pack.map_or(StageClip::Poke, |p| {
            p.outfit_or_default(Some(preferred))
                .poke_reaction(self.poke_combo)
        });
        self.override_clip = Some((clip, now + Duration::from_millis(3_100)));
        self.clip_nonce = self.clip_nonce.wrapping_add(1);

        if self.poke_combo.is_multiple_of(3) && self.custom_pos.is_none() {
            self.target_x_frac = if self.x_frac > 0.5 { 0.14 } else { 0.86 };
            self.say(POKE_QUIPS[5], Duration::from_millis(2_400));
        } else {
            let line = POKE_QUIPS[(self.poke_combo - 1) % (POKE_QUIPS.len() - 1)];
            self.say(line, Duration::from_millis(2_300));
        }
    }

    fn say(&mut self, text: impl Into<SharedString>, duration: Duration) {
        self.quip = Some((text.into(), Instant::now() + duration));
    }

    pub(super) fn walking_dir(&self) -> i8 {
        if self.dragging {
            return 0;
        }
        if self.x_vel > 0.045 {
            1
        } else if self.x_vel < -0.045 {
            -1
        } else {
            0
        }
    }

    pub(super) fn is_pointing(&self, input: &PresenceInput) -> bool {
        if self.dragging || input.working || self.walking_dir() != 0 {
            return false;
        }
        let timed = self
            .pointing_until
            .is_some_and(|until| Instant::now() < until);
        (timed || (input.on_home && input.has_asks)) && self.x_frac > 0.45
    }

    pub(super) fn on_balcony(&self, input: &PresenceInput) -> bool {
        let ledge = if input.on_home {
            HOME_BALCONY_BOTTOM
        } else {
            CHAT_BALCONY_BOTTOM
        };
        !self.dragging && (self.bottom_px - ledge).abs() < 12.
    }

    /// Automatic wardrobe driven by active MCP/tool domain, live activity, and
    /// local time of day (zero manual outfit controls).
    pub(super) fn auto_outfit_id(&self, input: &PresenceInput, clip: StageClip) -> &'static str {
        auto_outfit_id(input, self.active_mcp.as_ref(), clip)
    }

    /// Periodic animation phase in seconds, wrapped at an exact multiple of `2π`
    /// so `f32` shaders/trigonometry keep full precision even after weeks of uptime.
    pub(super) fn anim_time(&self) -> f32 {
        (self.elapsed % (1_000.0 * std::f64::consts::TAU)) as f32
    }

    /// Advances 60 fps motion, full-screen roaming, balcony tracking, MCP box
    /// lid animation, text pointing, and automatic wardrobe transitions.
    pub(super) fn step(&mut self, dt_s: f32, input: &PresenceInput, pack: Option<&StagePack>) {
        let dt = dt_s.clamp(0.001, 0.05);
        let now = Instant::now();
        self.elapsed += f64::from(dt);
        self.burst = (self.burst - dt * 0.55).max(0.);

        if self.override_clip.is_some_and(|(_, until)| now >= until) {
            self.override_clip = None;
        }
        if self.quip.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.quip = None;
        }
        if self.pointing_until.is_some_and(|until| now >= until) {
            self.pointing_until = None;
        }

        // Track live MCP/tool prop box opening & closing smoothly.
        if let Some(tool) = &input.active_tool {
            if self.active_mcp.as_ref() != Some(tool) {
                self.active_mcp = Some(tool.clone());
                self.mcp_box_open = 0.08;
                self.burst = 0.85;
                self.hop_vel = 155.;
            }
            self.mcp_box_open = (self.mcp_box_open + dt * 2.8).min(1.0);
        } else {
            self.mcp_box_open = (self.mcp_box_open - dt * 3.8).max(0.0);
            if self.mcp_box_open <= 0.01 {
                self.active_mcp = None;
            }
        }

        // When a turn finishes, hop up alongside the fresh reply and point at it!
        if self.was_working && !input.working {
            let clip = pack.map_or(StageClip::Twirl, |p| {
                p.outfit_or_default(self.last_outfit_id).celebrate_clip()
            });
            self.override_clip = Some((clip, now + Duration::from_millis(2_800)));
            self.pointing_until = Some(now + Duration::from_millis(4_600));
            self.clip_nonce = self.clip_nonce.wrapping_add(1);
            self.hop_vel = 220.;
            self.burst = 1.0;
            self.say(
                DONE_QUIPS[self.clip_nonce % DONE_QUIPS.len()],
                Duration::from_millis(3_200),
            );
        }
        self.was_working = input.working;

        if !self.dragging {
            let ledge = if input.on_home {
                HOME_BALCONY_BOTTOM
            } else {
                CHAT_BALCONY_BOTTOM
            };
            if let Some((cx, cb)) = self.custom_pos {
                self.target_x_frac = cx;
                self.target_bottom_px = cb;
            } else if input.active_tool.is_some() {
                // Present the conjured origami MCP box clearly beside the thread.
                self.target_x_frac = 0.82;
                self.target_bottom_px = MCP_STAGE_BOTTOM;
            } else if input.working {
                self.target_bottom_px = CHAT_BALCONY_BOTTOM;
                if self.elapsed >= self.next_roam_at {
                    self.next_roam_at = self.elapsed + 4.4;
                    self.target_x_frac = if self.target_x_frac > 0.5 { 0.16 } else { 0.84 };
                    self.hop_vel = 135.;
                }
            } else if input.dictating {
                // Lean right next to the live glowing voice button on the balcony.
                self.target_x_frac = 0.80;
                self.target_bottom_px = ledge;
            } else if input.typed_chars > 0 {
                // Balcony perch tracking along the input box as you type!
                let progress = (input.typed_chars as f32 / 84.0).min(1.0);
                self.target_x_frac = 0.24 + progress * 0.56;
                self.target_bottom_px = ledge;
            } else if self.pointing_until.is_some() {
                // Hop up beside the new reply and point straight at it!
                self.target_x_frac = 0.85;
                self.target_bottom_px = if input.on_home {
                    HOME_POINT_BOTTOM
                } else {
                    CHAT_POINT_BOTTOM
                };
            } else if input.on_home && input.has_asks {
                // Point directly at the pending Ask card on Home!
                self.target_x_frac = 0.85;
                self.target_bottom_px = HOME_POINT_BOTTOM;
            } else if input.mood == Mood::Talking {
                self.target_x_frac = 0.84;
                self.target_bottom_px = CHAT_POINT_BOTTOM - 26.;
            } else {
                self.target_bottom_px = ledge;
                if self.elapsed >= self.next_roam_at {
                    self.advance_roam(now);
                }
            }

            // Smooth velocity-capped walking horizontally so she genuinely strolls
            // across the full width of the screen instead of teleporting.
            let dx = self.target_x_frac - self.x_frac;
            let max_walk_speed = if input.typed_chars > 0 { 0.36 } else { 0.20 };
            let desired_vx = (dx * 2.2).clamp(-max_walk_speed, max_walk_speed);
            let blend = (dt * 7.0).min(1.0);
            self.x_vel += (desired_vx - self.x_vel) * blend;
            if dx.abs() < 0.004 && self.x_vel.abs() < 0.015 {
                self.x_frac = self.target_x_frac;
                self.x_vel = 0.;
            } else {
                self.x_frac = (self.x_frac + self.x_vel * dt).clamp(0.08, 0.92);
            }

            let ab = (self.target_bottom_px - self.bottom_px) * 26. - self.bottom_vel * 9.5;
            self.bottom_vel += ab * dt;
            self.bottom_px = (self.bottom_px + self.bottom_vel * dt).max(12.);

            if self.hop_y > 0. || self.hop_vel > 0. {
                self.hop_vel -= 920. * dt;
                self.hop_y += self.hop_vel * dt;
                if self.hop_y <= 0. {
                    self.hop_y = 0.;
                    self.hop_vel = 0.;
                }
            }
        }

        let resolved = self.resolved_clip(input);
        let outfit_id = self.auto_outfit_id(input, resolved);
        if self.last_outfit_id != Some(outfit_id) {
            if self.last_outfit_id.is_some() {
                // Paper-fold sparkle burst whenever her outfit shifts automatically!
                self.burst = self.burst.max(0.75);
            }
            self.last_outfit_id = Some(outfit_id);
        }
        let key = (outfit_id, resolved);
        if self.last_clip_key != Some(key) {
            self.last_clip_key = Some(key);
            self.clip_nonce = self.clip_nonce.wrapping_add(1);
        }
    }

    fn advance_roam(&mut self, now: Instant) {
        self.roam_step = self.roam_step.wrapping_add(1);
        self.next_roam_at = self.elapsed + 6.5 + (self.roam_step % 3) as f64 * 1.8;
        const STOPS: [f32; 5] = [0.16, 0.50, 0.84, 0.30, 0.72];
        match self.roam_step % 3 {
            1 | 2 => {
                // Full-screen walk across the composer balcony!
                let next_x = STOPS[self.roam_step % STOPS.len()];
                self.target_x_frac = if (next_x - self.x_frac).abs() < 0.14 {
                    if self.x_frac > 0.5 { 0.16 } else { 0.84 }
                } else {
                    next_x
                };
            }
            _ => {
                // Playful mid-patrol flourish: 360° twirl, origami poof, or balcony lean.
                let clip = match (self.roam_step / 3) % 3 {
                    0 => StageClip::Twirl,
                    1 => StageClip::Poof,
                    _ => StageClip::Lean,
                };
                self.override_clip = Some((clip, now + Duration::from_millis(3_100)));
                self.clip_nonce = self.clip_nonce.wrapping_add(1);
                if matches!(clip, StageClip::Poof | StageClip::Twirl) {
                    self.burst = 0.8;
                }
            }
        }
    }

    pub(super) fn resolved_clip(&self, input: &PresenceInput) -> StageClip {
        if self.dragging && self.dragged_far {
            return StageClip::Lean;
        }
        if let Some((clip, _)) = self.override_clip {
            return clip;
        }
        match self.walking_dir() {
            1 => return StageClip::Walk,
            -1 => return StageClip::WalkLeft,
            _ => {}
        }
        if input.active_tool.is_some() {
            return StageClip::Think;
        }
        if self.is_pointing(input) || input.dictating || input.typed_chars > 0 {
            return StageClip::Lean;
        }
        StageClip::for_mood(input.mood)
    }
}
