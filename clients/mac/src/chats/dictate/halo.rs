//! Subtle ambient halo and traveling border sheen painted around the composer
//! while live microphone dictation is active.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use gpui_kit::{
    Bounds, Hsla, PathBuilder, PathStyle, Pixels, Point, StrokeOptions, Window, point, px,
};
use lyon_tessellation::{LineCap, LineJoin};

use crate::theme::{Palette, u};

const SHEEN_PERIOD_SECS: f32 = 4.6;
const BREATH_PERIOD_SECS: f32 = 2.8;

/// Paints the soft ambient breathing halo behind the composer pill while dictating.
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
    let scale = if listening { 1.0 } else { 0.65 };

    let outer_alpha = (0.045 + breath * 0.035 + voice * 0.055) * scale;
    let inner_alpha = (0.10 + breath * 0.06 + voice * 0.09) * scale;

    rect.stroke_loop(
        f32::from(u(5.5 + voice * 1.5).to_pixels(rem)),
        palette.clay.opacity(outer_alpha),
        window,
    );
    rect.stroke_loop(
        f32::from(u(2.6 + voice * 0.6).to_pixels(rem)),
        palette.clay.opacity(inner_alpha),
        window,
    );
}

/// Paints a calm traveling light sheen along the composer's rounded border while dictating.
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
    let arc_len = 0.24;
    let steps = 18usize;
    let peak = if listening { 0.48 + voice * 0.22 } else { 0.30 };
    let base_width = f32::from(u(1.55 + voice * 0.35).to_pixels(rem));

    for i in 0..steps {
        let f0 = i as f32 / steps as f32;
        let f1 = (i + 1) as f32 / steps as f32;
        let mid = 0.5 * (f0 + f1);
        let envelope = (mid * PI).sin().powi(2);
        let alpha = peak * envelope;
        if alpha < 0.02 {
            continue;
        }
        let t0 = head - arc_len * (1.0 - f0);
        let t1 = head - arc_len * (1.0 - f1);
        let p0 = rect.sample(t0);
        let p1 = rect.sample(t1);
        let color = if (mid - 0.5).abs() < 0.22 && listening {
            palette.ochre.opacity(alpha)
        } else {
            palette.clay.opacity(alpha)
        };
        let style = StrokeOptions::default()
            .with_line_width(base_width * (0.75 + 0.35 * envelope))
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round);
        let mut path = PathBuilder::fill().with_style(PathStyle::Stroke(style));
        path.move_to(p0);
        path.line_to(p1);
        if let Ok(built) = path.build() {
            window.paint_path(built, color);
        }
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
        let (x, y) = if d <= self.straight_w {
            (self.left + self.radius + d, self.top)
        } else {
            d -= self.straight_w;
            if d <= self.corner && self.corner > 0.0 {
                let angle = -FRAC_PI_2 + (d / self.corner) * FRAC_PI_2;
                (
                    self.left + self.width - self.radius + self.radius * angle.cos(),
                    self.top + self.radius + self.radius * angle.sin(),
                )
            } else {
                d = (d - self.corner).max(0.0);
                if d <= self.straight_h {
                    (self.left + self.width, self.top + self.radius + d)
                } else {
                    d -= self.straight_h;
                    if d <= self.corner && self.corner > 0.0 {
                        let angle = (d / self.corner) * FRAC_PI_2;
                        (
                            self.left + self.width - self.radius + self.radius * angle.cos(),
                            self.top + self.height - self.radius + self.radius * angle.sin(),
                        )
                    } else {
                        d = (d - self.corner).max(0.0);
                        if d <= self.straight_w {
                            (
                                self.left + self.width - self.radius - d,
                                self.top + self.height,
                            )
                        } else {
                            d -= self.straight_w;
                            if d <= self.corner && self.corner > 0.0 {
                                let angle = FRAC_PI_2 + (d / self.corner) * FRAC_PI_2;
                                (
                                    self.left + self.radius + self.radius * angle.cos(),
                                    self.top + self.height - self.radius
                                        + self.radius * angle.sin(),
                                )
                            } else {
                                d = (d - self.corner).max(0.0);
                                if d <= self.straight_h {
                                    (self.left, self.top + self.height - self.radius - d)
                                } else {
                                    d = (d - self.straight_h).max(0.0);
                                    let angle = if self.corner > 0.0 {
                                        PI + (d / self.corner).min(1.0) * FRAC_PI_2
                                    } else {
                                        PI
                                    };
                                    (
                                        self.left + self.radius + self.radius * angle.cos(),
                                        self.top + self.radius + self.radius * angle.sin(),
                                    )
                                }
                            }
                        }
                    }
                }
            }
        };
        point(px(x), px(y))
    }

    fn stroke_loop(&self, width: f32, color: Hsla, window: &mut Window) {
        let style = StrokeOptions::default()
            .with_line_width(width)
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round);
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
