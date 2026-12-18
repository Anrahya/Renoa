//! GPU-painted living ambience around Renoa's full-body stage figure:
//! warm studio aura, lift-aware ground/balcony shadow, trailing footsteps while
//! walking, expressive ink text-pointer arcs, voice ripples, and origami sparks.

use std::f32::consts::{PI, TAU};

use gpui_kit::{
    Bounds, Hsla, PathBuilder, PathStyle, Pixels, StrokeOptions, Window, point, px, rgb,
};
use lyon_tessellation::{LineCap, LineJoin};

/// Live visual FX parameters painted smoothly around Renoa on the GPU.
#[derive(Debug, Clone, Copy, Default)]
pub struct StageFx {
    pub elapsed: f32,
    pub voice_level: f32,
    pub listening: bool,
    pub working: bool,
    pub burst: f32,
    pub lift: f32,
    /// `-1` walking left, `0` stationary, `+1` walking right.
    pub walking_dir: i8,
    /// `0.0..=1.0` strength of the directional pointer arc toward chat/home text.
    pub pointing_left: f32,
    /// Whether her feet are perched directly on the composer balcony rim.
    pub on_balcony: bool,
}

pub(super) fn paint_stage_fx(
    bounds: Bounds<Pixels>,
    accent: Hsla,
    fx: StageFx,
    dark: bool,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 8.0 || h <= 8.0 {
        return;
    }
    let cx = f32::from(bounds.origin.x) + w * 0.5;
    let body_cy = f32::from(bounds.origin.y) + h * 0.48;
    let foot_y = f32::from(bounds.origin.y) + h * 0.945;

    // Soft ambient studio aura behind Renoa.
    let glow_scale = if dark { 1.0 } else { 0.55 };
    let pulse = 1.0 + 0.14 * (fx.elapsed * 2.4).sin() + fx.burst * 0.4 + fx.voice_level * 0.3;
    for (rx_f, ry_f, alpha) in [
        (0.46, 0.40, 0.032 * glow_scale * pulse),
        (0.30, 0.26, 0.050 * glow_scale * pulse),
    ] {
        paint_ellipse(
            cx,
            body_cy,
            w * rx_f,
            h * ry_f,
            accent.opacity(alpha.min(0.18)),
            window,
        );
    }

    // Dynamic ground/balcony contact shadow that softens as she hops or lifts.
    let lift_factor = (1.0 - fx.lift * 0.012).clamp(0.45, 1.0);
    let shadow_base: Hsla = if dark {
        rgb(0x000000).into()
    } else {
        rgb(0x1a1816).into()
    };
    let shadow_scale = if dark { 1.0 } else { 0.42 } * lift_factor;
    for (rx_f, ry_f, alpha) in [
        (0.32 * lift_factor, 0.028 * lift_factor, 0.14 * shadow_scale),
        (0.22 * lift_factor, 0.019 * lift_factor, 0.22 * shadow_scale),
        (0.14 * lift_factor, 0.011 * lift_factor, 0.26 * shadow_scale),
    ] {
        paint_ellipse(
            cx,
            foot_y,
            w * rx_f,
            h * ry_f,
            shadow_base.opacity(alpha),
            window,
        );
    }

    // Subtle luminous balcony-edge contact gleam when perched on the input box.
    if fx.on_balcony && fx.lift < 10.0 {
        let style = StrokeOptions {
            line_width: 1.5,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        let mut ledge = PathBuilder::fill().with_style(PathStyle::Stroke(style));
        ledge.move_to(point(px(cx - w * 0.26), px(foot_y + 1.5)));
        ledge.line_to(point(px(cx + w * 0.26), px(foot_y + 1.5)));
        if let Ok(built) = ledge.build() {
            window.paint_path(built, accent.opacity(0.24));
        }
    }

    // Trailing ink/paper footstep puffs while strolling across the screen.
    if fx.walking_dir != 0 {
        let trail_dir = -f32::from(fx.walking_dir);
        for i in 0..3 {
            let p = (fx.elapsed * 2.8 + i as f32 * 0.33).rem_euclid(1.0);
            let px_x = cx + trail_dir * (w * 0.12 + p * w * 0.34);
            let px_y = foot_y - p * 8.0;
            let alpha = (1.0 - p).powi(2) * 0.45;
            let r = 2.8 + (1.0 - p) * 2.2;
            paint_diamond(px_x, px_y, r, accent.opacity(alpha), window);
        }
    }

    // Expressive ink pointer ribbon + chevron dart pointing left toward fresh text.
    if fx.pointing_left > 0.05 {
        let strength = fx.pointing_left.clamp(0.0, 1.0);
        let nudge = (fx.elapsed * 5.2).sin() * 4.5;
        let hand_x = cx - w * 0.26;
        let hand_y = body_cy - h * 0.04;
        let tip_x = cx - w * 0.50 + nudge;
        let tip_y = hand_y - 6.0;
        let style = StrokeOptions {
            line_width: 2.0,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        let mut arc = PathBuilder::fill().with_style(PathStyle::Stroke(style));
        arc.move_to(point(px(hand_x), px(hand_y)));
        arc.line_to(point(px((hand_x + tip_x) * 0.5), px(tip_y - 5.0)));
        arc.line_to(point(px(tip_x), px(tip_y)));
        // Arrowhead dart pointing toward the text
        arc.move_to(point(px(tip_x + 7.5), px(tip_y - 5.5)));
        arc.line_to(point(px(tip_x), px(tip_y)));
        arc.line_to(point(px(tip_x + 7.5), px(tip_y + 5.5)));
        if let Ok(built) = arc.build() {
            window.paint_path(built, accent.opacity(0.82 * strength));
        }
        paint_diamond(tip_x - 6.0, tip_y, 3.6, rgb(0xe8b84b).into(), window);
    }

    // Audio-reactive acoustic ripples beneath her feet while Voice Mode listens.
    if fx.listening {
        let voice = fx.voice_level.clamp(0.0, 1.0);
        for ring in 0..2 {
            let p = ((fx.elapsed / 1.55) + ring as f32 * 0.5).rem_euclid(1.0);
            let eased = 1.0 - (1.0 - p).powi(2);
            let alpha = (1.0 - p).powi(2) * (0.24 + voice * 0.36);
            if alpha > 0.015 {
                let rx = w * (0.22 + (0.22 + voice * 0.10) * eased);
                let ry = h * (0.024 + 0.024 * eased);
                paint_ellipse_stroke(cx, foot_y, rx, ry, 1.6, accent.opacity(alpha), window);
            }
        }
    }

    // Floating origami diamond sparks when poked, transforming, celebrating, or working.
    let spark_energy = fx.burst.max(if fx.working { 0.48 } else { 0.0 });
    if spark_energy > 0.04 {
        let count = if fx.burst > 0.15 { 9usize } else { 4usize };
        let gold: Hsla = rgb(0xe8b84b).into();
        for i in 0..count {
            let fi = i as f32;
            let phase = (fx.elapsed * 0.92 + fi * 0.31).rem_euclid(1.0);
            let spread = (fi * 2.17).sin() * w * (0.30 + 0.16 * fx.burst);
            let sx = cx + spread + (fx.elapsed * 2.8 + fi).cos() * 6.5;
            let sy = body_cy + h * 0.14 - phase * h * 0.46;
            let alpha = (phase * PI).sin() * spark_energy * 0.78;
            let sz = (3.4 + (i % 3) as f32 * 1.5) * (0.7 + 0.3 * spark_energy);
            let tint = if i % 2 == 0 { accent } else { gold };
            paint_diamond(sx, sy, sz, tint.opacity(alpha), window);
        }
    }
}

fn paint_ellipse(cx: f32, cy: f32, rx: f32, ry: f32, color: Hsla, window: &mut Window) {
    let mut path = PathBuilder::fill();
    let segments = 28usize;
    for i in 0..=segments {
        let angle = (i as f32 / segments as f32) * TAU;
        let pt = point(px(cx + rx * angle.cos()), px(cy + ry * angle.sin()));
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

fn paint_ellipse_stroke(
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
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
    let segments = 32usize;
    for i in 0..=segments {
        let angle = (i as f32 / segments as f32) * TAU;
        let pt = point(px(cx + rx * angle.cos()), px(cy + ry * angle.sin()));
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

fn paint_diamond(cx: f32, cy: f32, radius: f32, color: Hsla, window: &mut Window) {
    let mut path = PathBuilder::fill();
    path.move_to(point(px(cx), px(cy - radius)));
    path.line_to(point(px(cx + radius * 0.72), px(cy)));
    path.line_to(point(px(cx), px(cy + radius)));
    path.line_to(point(px(cx - radius * 0.72), px(cy)));
    path.close();
    if let Ok(built) = path.build() {
        window.paint_path(built, color);
    }
}
