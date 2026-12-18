//! Voice button waveform glyph, acoustic button ripple, and composer halo/sheen
//! painted on the GPU while live microphone dictation is active.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use gpui_kit::{
    Bounds, Hsla, PathBuilder, PathStyle, Pixels, Point, StrokeOptions, Window, point, px,
};
use lyon_tessellation::{LineCap, LineJoin};

use super::DictatePhase;
use crate::theme::{Palette, u};

const SHEEN_PERIOD_SECS: f32 = 3.2;
const BREATH_PERIOD_SECS: f32 = 2.4;
const RIPPLE_PERIOD_SECS: f32 = 1.65;

/// Paints a sleek 5-bar rounded soundwave glyph inside the voice button.
///
/// - `Idle`: crisp static acoustic silhouette (modern voice-mode icon).
/// - `Connecting` / `Finalizing`: gentle left-to-right harmonic wave.
/// - `Listening`: 60 fps live audio-reactive 5-bar equalizer.
pub(in crate::chats) fn paint_voice_glyph(
    bounds: Bounds<Pixels>,
    phase: DictatePhase,
    elapsed: f32,
    level: f32,
    color: Hsla,
    window: &mut Window,
) {
    let rem = window.rem_size();
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 2.0 || h <= 2.0 {
        return;
    }
    let cx = f32::from(bounds.origin.x) + w * 0.5;
    let cy = f32::from(bounds.origin.y) + h * 0.5;
    let bar_width = f32::from(u(1.85).to_pixels(rem));
    let spacing = f32::from(u(3.15).to_pixels(rem));
    let max_half = (h * 0.44).max(bar_width * 0.5);
    let min_half = (bar_width * 0.35).min(max_half);

    // Optical bar weights: symmetric modern voice waveform silhouette.
    const WEIGHTS: [f32; 5] = [0.34, 0.72, 1.0, 0.72, 0.34];
    const PHASES: [f32; 5] = [0.0, 1.15, 2.3, 3.45, 4.6];
    let voice = level.clamp(0.0, 1.0);

    let style = StrokeOptions {
        line_width: bar_width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };

    for (idx, (&weight, &offset)) in WEIGHTS.iter().zip(PHASES.iter()).enumerate() {
        let ratio = match phase {
            DictatePhase::Idle => weight,
            DictatePhase::Connecting | DictatePhase::Finalizing => {
                let wave = 0.5 + 0.5 * (elapsed * 5.2 - idx as f32 * 0.75).sin();
                (0.24 + 0.52 * weight * (0.45 + 0.55 * wave)).clamp(0.18, 0.95)
            }
            DictatePhase::Listening => {
                // Live harmonic motion: calm organic breath when silent, snappy
                // staggered response across all five bars as speech energy rises.
                let primary = 0.5 + 0.5 * (elapsed * 9.5 + offset).sin();
                let secondary = 0.5 + 0.5 * (elapsed * 14.8 - offset * 1.4).sin();
                let harmonic = 0.65 * primary + 0.35 * secondary;
                let idle_breath =
                    0.22 + 0.20 * weight * (0.5 + 0.5 * (elapsed * 3.1 + offset).sin());
                let active_energy = voice * (0.38 + 0.68 * harmonic) * (0.55 + 0.55 * weight);
                (idle_breath + active_energy).clamp(0.18, 1.0)
            }
        };
        let half = min_half + (max_half - min_half) * ratio;
        let x = cx + (idx as f32 - 2.0) * spacing;
        let mut bar = PathBuilder::fill().with_style(PathStyle::Stroke(style));
        bar.move_to(point(px(x), px(cy - half)));
        bar.line_to(point(px(x), px(cy + half)));
        if let Ok(path) = bar.build() {
            window.paint_path(path, color);
        }
    }
}

/// Paints soft expanding acoustic ripples behind the voice button while listening.
pub(in crate::chats) fn paint_voice_button_ripple(
    bounds: Bounds<Pixels>,
    elapsed: f32,
    level: f32,
    palette: Palette,
    window: &mut Window,
) {
    let rem = window.rem_size();
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 2.0 || h <= 2.0 {
        return;
    }
    let cx = f32::from(bounds.origin.x) + w * 0.5;
    let cy = f32::from(bounds.origin.y) + h * 0.5;
    let base_r = f32::from(u(15.5).to_pixels(rem));
    let voice = level.clamp(0.0, 1.0);
    let max_expand = f32::from(u(4.5 + voice * 3.0).to_pixels(rem));

    for ring in 0..2 {
        let progress = ((elapsed / RIPPLE_PERIOD_SECS) + ring as f32 * 0.5).rem_euclid(1.0);
        // Ease-out expansion with cubic fade so rings dissolve cleanly without popping.
        let eased = 1.0 - (1.0 - progress).powi(2);
        let radius = base_r + max_expand * eased;
        let alpha = (1.0 - progress).powi(2) * (0.20 + voice * 0.28);
        if alpha < 0.015 {
            continue;
        }
        let stroke = f32::from(u(1.4 - 0.5 * progress).to_pixels(rem));
        paint_circle_stroke(cx, cy, radius, stroke, palette.clay.opacity(alpha), window);
    }
}

/// Paints a soft, multi-layered atmospheric bloom behind the composer pill while dictating.
pub(in crate::chats) fn paint_dictation_halo(
    bounds: Bounds<Pixels>,
    elapsed: f32,
    level: f32,
    listening: bool,
    palette: Palette,
    window: &mut Window,
) {
    let rem = window.rem_size();
    let inset = f32::from(u(3.0).to_pixels(rem));
    let radius = f32::from(u(23.0).to_pixels(rem));
    let Some(rect) = RoundedRect::inset_from(bounds, inset, radius) else {
        return;
    };
    let breath = 0.5 + 0.5 * (elapsed * TAU / BREATH_PERIOD_SECS).sin();
    let voice = if listening {
        level.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let scale = if listening { 1.0 } else { 0.55 };

    // Three feathered layers replace the old thick muddy outline with a soft glow.
    let layers = [
        (
            7.5 + voice * 3.0,
            (0.025 + breath * 0.02 + voice * 0.035) * scale,
            palette.ochre,
        ),
        (
            4.2 + voice * 1.4,
            (0.055 + breath * 0.03 + voice * 0.055) * scale,
            palette.clay,
        ),
        (
            1.8 + voice * 0.5,
            (0.11 + breath * 0.04 + voice * 0.09) * scale,
            palette.clay,
        ),
    ];
    for (width_u, alpha, tint) in layers {
        rect.stroke_loop(
            f32::from(u(width_u).to_pixels(rem)),
            tint.opacity(alpha),
            window,
        );
    }
}

/// Paints dual opposing silk light arcs gliding along the composer's rounded border.
pub(in crate::chats) fn paint_dictation_sheen(
    bounds: Bounds<Pixels>,
    elapsed: f32,
    level: f32,
    listening: bool,
    palette: Palette,
    window: &mut Window,
) {
    let rem = window.rem_size();
    let inset = f32::from(u(0.75).to_pixels(rem));
    let radius = f32::from(u(22.5).to_pixels(rem));
    let Some(rect) = RoundedRect::inset_from(bounds, inset, radius) else {
        return;
    };
    let voice = if listening {
        level.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let head = (elapsed / SHEEN_PERIOD_SECS).rem_euclid(1.0);
    let arc_len = 0.22 + voice * 0.06;
    let steps = 20usize;
    let peak = if listening { 0.56 + voice * 0.28 } else { 0.28 };
    let base_width = f32::from(u(1.35 + voice * 0.45).to_pixels(rem));

    for arc_idx in 0..2 {
        let arc_head = head + arc_idx as f32 * 0.5;
        let arc_scale = if arc_idx == 0 { 1.0 } else { 0.62 };
        for i in 0..steps {
            let f0 = i as f32 / steps as f32;
            let f1 = (i + 1) as f32 / steps as f32;
            let mid = 0.5 * (f0 + f1);
            let envelope = (mid * PI).sin().powi(3);
            let alpha = peak * arc_scale * envelope;
            if alpha < 0.02 {
                continue;
            }
            let t0 = arc_head - arc_len * (1.0 - f0);
            let t1 = arc_head - arc_len * (1.0 - f1);
            let p0 = rect.sample(t0);
            let p1 = rect.sample(t1);
            let color = if (mid - 0.5).abs() < 0.24 && listening {
                palette.ochre.opacity(alpha)
            } else {
                palette.clay.opacity(alpha)
            };
            let style = StrokeOptions {
                line_width: base_width * (0.65 + 0.45 * envelope),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            };
            let mut path = PathBuilder::fill().with_style(PathStyle::Stroke(style));
            path.move_to(p0);
            path.line_to(p1);
            if let Ok(built) = path.build() {
                window.paint_path(built, color);
            }
        }
    }
}

fn paint_circle_stroke(
    cx: f32,
    cy: f32,
    radius: f32,
    width: f32,
    color: Hsla,
    window: &mut Window,
) {
    let style = StrokeOptions {
        line_width: width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    let mut path = PathBuilder::fill().with_style(PathStyle::Stroke(style));
    let segments = 36usize;
    for i in 0..=segments {
        let angle = (i as f32 / segments as f32) * TAU;
        let pt = point(px(cx + radius * angle.cos()), px(cy + radius * angle.sin()));
        if i == 0 {
            path.move_to(pt);
        } else {
            path.line_to(pt);
        }
    }
    if let Ok(built) = path.build() {
        window.paint_path(built, color);
    }
}

struct RoundedRect {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    radius: f32,
    straight_w: f32,
    straight_h: f32,
    corner: f32,
    perimeter: f32,
}

impl RoundedRect {
    fn inset_from(bounds: Bounds<Pixels>, inset: f32, radius: f32) -> Option<Self> {
        let width = f32::from(bounds.size.width) - 2.0 * inset;
        let height = f32::from(bounds.size.height) - 2.0 * inset;
        if width <= 2.0 || height <= 2.0 {
            return None;
        }
        let r = radius.clamp(0.0, (width * 0.5).min(height * 0.5));
        let straight_w = (width - 2.0 * r).max(0.0);
        let straight_h = (height - 2.0 * r).max(0.0);
        let corner = FRAC_PI_2 * r;
        let perimeter = 2.0 * straight_w + 2.0 * straight_h + 4.0 * corner;
        if perimeter <= f32::EPSILON {
            return None;
        }
        Some(Self {
            left: f32::from(bounds.origin.x) + inset,
            top: f32::from(bounds.origin.y) + inset,
            width,
            height,
            radius: r,
            straight_w,
            straight_h,
            corner,
            perimeter,
        })
    }

    fn sample(&self, t: f32) -> Point<Pixels> {
        let mut d = t.rem_euclid(1.0) * self.perimeter;
        if d <= self.straight_w {
            return point(px(self.left + self.radius + d), px(self.top));
        }
        d -= self.straight_w;
        if d <= self.corner && self.corner > 0.0 {
            let angle = -FRAC_PI_2 + (d / self.corner) * FRAC_PI_2;
            return point(
                px(self.left + self.width - self.radius + self.radius * angle.cos()),
                px(self.top + self.radius + self.radius * angle.sin()),
            );
        }
        d = (d - self.corner).max(0.0);
        if d <= self.straight_h {
            return point(px(self.left + self.width), px(self.top + self.radius + d));
        }
        d -= self.straight_h;
        if d <= self.corner && self.corner > 0.0 {
            let angle = (d / self.corner) * FRAC_PI_2;
            return point(
                px(self.left + self.width - self.radius + self.radius * angle.cos()),
                px(self.top + self.height - self.radius + self.radius * angle.sin()),
            );
        }
        d = (d - self.corner).max(0.0);
        if d <= self.straight_w {
            return point(
                px(self.left + self.width - self.radius - d),
                px(self.top + self.height),
            );
        }
        d -= self.straight_w;
        if d <= self.corner && self.corner > 0.0 {
            let angle = FRAC_PI_2 + (d / self.corner) * FRAC_PI_2;
            return point(
                px(self.left + self.radius + self.radius * angle.cos()),
                px(self.top + self.height - self.radius + self.radius * angle.sin()),
            );
        }
        d = (d - self.corner).max(0.0);
        if d <= self.straight_h {
            return point(px(self.left), px(self.top + self.height - self.radius - d));
        }
        d = (d - self.straight_h).max(0.0);
        let angle = if self.corner > 0.0 {
            PI + (d / self.corner).min(1.0) * FRAC_PI_2
        } else {
            PI
        };
        point(
            px(self.left + self.radius + self.radius * angle.cos()),
            px(self.top + self.radius + self.radius * angle.sin()),
        )
    }

    fn stroke_loop(&self, width: f32, color: Hsla, window: &mut Window) {
        let style = StrokeOptions {
            line_width: width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        let mut path = PathBuilder::fill().with_style(PathStyle::Stroke(style));
        let segments = 72usize;
        for i in 0..=segments {
            let pt = self.sample(i as f32 / segments as f32);
            if i == 0 {
                path.move_to(pt);
            } else {
                path.line_to(pt);
            }
        }
        if let Ok(built) = path.build() {
            window.paint_path(built, color);
        }
    }
}
