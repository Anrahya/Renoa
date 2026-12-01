//! Interactive 2.5D pose, spring hair physics, and live-voice viseme cadence
//! for Stylized Bust avatars. Pure math so every state transition is unit-tested
//! without a GPU or window.

use std::f32::consts::PI;

/// What the avatar shows the agent doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mood {
    /// Calm smile, gentle breathing, tracks cursor when interactive.
    #[default]
    Resting,
    /// Attentive posture while the owner types or speaks in Live Voice mode.
    Listening,
    /// Focused thinking glance while the agent runs tools or reasons.
    Working,
    /// Live lip-sync mouth and talking head nods while speaking.
    Talking,
}

impl Mood {
    /// Short human-readable label for the Companion Stage status pill.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Resting => "Resting",
            Self::Listening => "Listening",
            Self::Working => "Thinking",
            Self::Talking => "Speaking",
        }
    }
}

/// Real-time mouth shape for speech lip-sync. Currently driven by procedural
/// speech cadence; Live Voice mode can pipe live audio RMS and viseme width
/// directly into the same struct.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceSignal {
    /// Vertical mouth openness in `0.0..=1.0`.
    pub open: f32,
    /// Horizontal mouth width multiplier in `0.55..=1.15` (`O/U` narrow, `E/I` wide).
    pub width: f32,
}

impl Default for VoiceSignal {
    fn default() -> Self {
        Self {
            open: 0.,
            width: 1.,
        }
    }
}

/// Snapshot of a character's 2.5D pose passed to the vector painter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    /// Horizontal head/eye turn in `-1.0..=1.0` (positive looks right).
    pub head_x: f32,
    /// Vertical head/eye tilt in `-1.0..=1.0` (positive looks down).
    pub head_y: f32,
    /// Secondary spring-damped hair lag in `-1.2..=1.2`.
    pub hair_x: f32,
    /// Click/poke excitement impulse decaying from `1.0` to `0.0`.
    pub poke: f32,
    /// Subtle vertical breathing phase in radians.
    pub breath_s: f32,
    /// Active lip-sync viseme shape.
    pub voice: VoiceSignal,
}

impl Default for Pose {
    fn default() -> Self {
        Self {
            head_x: 0.,
            head_y: 0.,
            hair_x: 0.,
            poke: 0.,
            breath_s: 0.,
            voice: VoiceSignal::default(),
        }
    }
}

/// Stateful interactive rig advancing one avatar at up to 60 fps.
#[derive(Debug, Clone, Default)]
pub struct Rig {
    pose: Pose,
    hair_vx: f32,
    elapsed_s: f32,
}

impl Rig {
    pub fn new() -> Self {
        Self::default()
    }

    /// Current pose ready for [`super::Face::pose`].
    pub const fn pose(&self) -> Pose {
        self.pose
    }

    /// Triggers a playful poke/headpat reaction (laughing eyes, blush, bounce).
    pub const fn poke(&mut self) {
        self.pose.poke = 1.;
    }

    /// Advances head tracking, secondary spring hair physics, breathing, poke
    /// decay, and speech viseme cadence by `dt_s` seconds.
    pub fn step(
        &mut self,
        dt_s: f32,
        target_gaze: Option<(f32, f32)>,
        mood: Mood,
        voice_override: Option<VoiceSignal>,
    ) -> Pose {
        let dt = dt_s.clamp(0., 0.05);
        self.elapsed_s += dt;
        let t = self.elapsed_s;

        let (tx, ty) = match mood {
            Mood::Working => (
                (t * 0.95).sin() * 0.55 + 0.18,
                -0.42 + (t * 1.45).cos() * 0.12,
            ),
            Mood::Resting | Mood::Listening | Mood::Talking => target_gaze.map_or_else(
                || ((t * 0.65).sin() * 0.24, (t * 0.45).cos() * 0.10),
                |(gx, gy)| clamp_unit(gx, gy),
            ),
        };

        let follow = (dt * 8.5).min(1.);
        self.pose.head_x += (tx - self.pose.head_x) * follow;
        self.pose.head_y += (ty - self.pose.head_y) * follow;

        // Spring-damped secondary motion so back hair trails head turns.
        let accel = (self.pose.head_x - self.pose.hair_x) * 28. - self.hair_vx * 5.4;
        self.hair_vx += accel * dt;
        self.pose.hair_x = (self.pose.hair_x + self.hair_vx * dt).clamp(-1.25, 1.25);

        self.pose.poke = (self.pose.poke - dt * 1.75).max(0.);
        self.pose.breath_s = t;
        self.pose.voice = voice_override.unwrap_or_else(|| cadence(t, mood));
        self.pose
    }
}

/// Converts a window-space cursor delta `(dx, dy)` in pixels around an avatar's
/// centre into a clamped `-1.0..=1.0` gaze vector.
pub fn gaze_from_delta(dx: f32, dy: f32, radius_px: f32) -> (f32, f32) {
    let scale = radius_px.max(1.);
    clamp_unit(dx / scale, dy / scale)
}

/// Procedural speech viseme cadence for `Talking` and gentle listening pulse.
pub fn cadence(t: f32, mood: Mood) -> VoiceSignal {
    match mood {
        Mood::Talking => {
            if (t * 1.35).sin() <= -0.62 {
                return VoiceSignal {
                    open: 0.05,
                    width: 0.92,
                };
            }
            let syllable = 0.5 + 0.5 * (t * 11.4).sin() * (t * 4.5 + 0.6).cos();
            let burst = ((t * 7.2).sin() * 0.5 + 0.5).max(0.);
            let open = (0.14 + 0.62 * syllable + 0.24 * burst).clamp(0.08, 1.);
            let shape = (t * 6.8).sin();
            let width = if shape > 0.35 {
                1.08
            } else if shape < -0.35 {
                0.60
            } else {
                0.86
            };
            VoiceSignal { open, width }
        }
        Mood::Listening => VoiceSignal {
            open: 0.10 + 0.08 * (t * 3.6).sin().abs(),
            width: 1.,
        },
        Mood::Resting | Mood::Working => VoiceSignal::default(),
    }
}

/// Bouncy poke displacement in logical units (`0` when settled).
pub fn poke_bounce(poke: f32) -> f32 {
    if poke <= 0. {
        return 0.;
    }
    (poke * PI * 3.).sin() * poke * 2.2
}

fn clamp_unit(x: f32, y: f32) -> (f32, f32) {
    let mag = x.hypot(y);
    if mag > 1. { (x / mag, y / mag) } else { (x, y) }
}

#[cfg(test)]
mod tests {
    use super::{Mood, Rig, VoiceSignal, cadence, gaze_from_delta};

    #[test]
    fn gaze_clamps_to_unit_circle() {
        let (gx, gy) = gaze_from_delta(400., 300., 160.);
        assert!((gx.hypot(gy) - 1.).abs() < 1e-4);
        assert!(gx > gy && gy > 0.);
        let (nx, ny) = gaze_from_delta(40., -20., 160.);
        assert!((nx - 0.25).abs() < 1e-4);
        assert!((ny + 0.125).abs() < 1e-4);
    }

    #[test]
    fn head_tracks_cursor_and_hair_trails_with_spring_lag() {
        let mut rig = Rig::new();
        let first = rig.step(0.03, Some((1., 0.)), Mood::Resting, None);
        assert!(first.head_x > 0.1);
        assert!(first.hair_x < first.head_x, "hair trails initial turn");
        let mut latest = first;
        for _ in 0..80 {
            latest = rig.step(0.02, Some((1., 0.)), Mood::Resting, None);
        }
        assert!(latest.head_x > 0.98);
        assert!((latest.hair_x - latest.head_x).abs() < 0.05);
    }

    #[test]
    fn poke_triggers_and_decays_to_zero() {
        let mut rig = Rig::new();
        rig.poke();
        assert!((rig.pose().poke - 1.).abs() < 1e-5);
        for _ in 0..40 {
            rig.step(0.02, None, Mood::Resting, None);
        }
        assert_eq!(rig.pose().poke, 0.);
    }

    #[test]
    fn talking_cadence_opens_mouth_and_resting_closes_it() {
        assert_eq!(cadence(1.0, Mood::Resting).open, 0.);
        let mut max_open = 0.0_f32;
        let mut min_width = 2.0_f32;
        let mut max_width = 0.0_f32;
        for step in 0..60 {
            let sig = cadence(step as f32 * 0.05, Mood::Talking);
            max_open = max_open.max(sig.open);
            min_width = min_width.min(sig.width);
            max_width = max_width.max(sig.width);
        }
        assert!(max_open > 0.7, "talking opens mouth visibly: {max_open}");
        assert!(max_width - min_width > 0.3, "talking varies viseme width");
    }

    #[test]
    fn voice_override_replaces_procedural_cadence() {
        let mut rig = Rig::new();
        let live = VoiceSignal {
            open: 0.77,
            width: 0.64,
        };
        let pose = rig.step(0.016, None, Mood::Talking, Some(live));
        assert_eq!(pose.voice, live);
    }
}
