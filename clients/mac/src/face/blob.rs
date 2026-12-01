//! Bioluminescent liquid-glass blob painter for companion bots: 4-layer
//! subsurface shading, spring-lagged trailing aura shell, orbiting liquid
//! droplets, backlit glowing eyes with double catchlights, dual harmonic voice
//! ribbons, soft ground shadow, and drifting fireflies.

use std::f32::consts::{PI, TAU};

use gpui_kit::{PathBuilder, Rgba, Transform, rgb};
use lyon_tessellation::{geom::Angle, math::vector};

use super::{
    Pen,
    look::{Eyes, Look, Tile},
    rig::{Mood, Pose},
    shapes,
};

/// Number of angular samples around the organic liquid blob perimeter.
const RING_STEPS: usize = 56;

/// Palette for one bioluminescent liquid-glass companion theme.
struct Theme {
    bg: Rgba,
    bg_glow: Rgba,
    bg_glow2: Rgba,
    shell: Rgba,
    body_deep: Rgba,
    body_mid: Rgba,
    body_core: Rgba,
    rim_hi: Rgba,
    bounce: Rgba,
    cheek: Rgba,
    eye_glow: Rgba,
    pupil: Rgba,
    iris: Rgba,
    mote1: Rgba,
    mote2: Rgba,
}

impl Theme {
    fn resolve(tile: Tile, primary: bool) -> Self {
        if primary {
            return Self {
                bg: rgb(0x141318),
                bg_glow: rgb(0x453224),
                bg_glow2: rgb(0xc4822e),
                shell: rgb(0xf2ba5c),
                body_deep: rgb(0x1b1921),
                body_mid: rgb(0x2e2a38),
                body_core: rgb(0x4a4258),
                rim_hi: rgb(0xfff1cf),
                bounce: rgb(0xe89c42),
                cheek: rgb(0xf09d8b),
                eye_glow: rgb(0xffe4a8),
                pupil: rgb(0x14121a),
                iris: rgb(0xf2b554),
                mote1: rgb(0xffd67a),
                mote2: rgb(0xf07d6c),
            };
        }
        match tile {
            Tile::Cobalt => Self {
                bg: rgb(0x0f1420),
                bg_glow: rgb(0x233b6e),
                bg_glow2: rgb(0x4678d6),
                shell: rgb(0x5e96ff),
                body_deep: rgb(0x1f3669),
                body_mid: rgb(0x3761b8),
                body_core: rgb(0x5c94fa),
                rim_hi: rgb(0xc8e0ff),
                bounce: rgb(0x64d8c8),
                cheek: rgb(0x88b8ff),
                eye_glow: rgb(0xa8d4ff),
                pupil: rgb(0x111d38),
                iris: rgb(0x6de3cc),
                mote1: rgb(0x9ac5ff),
                mote2: rgb(0x6de3cc),
            },
            Tile::Ochre => Self {
                bg: rgb(0x18130d),
                bg_glow: rgb(0x593b14),
                bg_glow2: rgb(0xc98828),
                shell: rgb(0xf7c15c),
                body_deep: rgb(0x5c390f),
                body_mid: rgb(0xb8761c),
                body_core: rgb(0xe8a83e),
                rim_hi: rgb(0xfff0c4),
                bounce: rgb(0xff8a5c),
                cheek: rgb(0xffaa6b),
                eye_glow: rgb(0xffe59c),
                pupil: rgb(0x261708),
                iris: rgb(0xff8b5c),
                mote1: rgb(0xffd67a),
                mote2: rgb(0xff9066),
            },
            Tile::Clay => Self {
                bg: rgb(0x1a1112),
                bg_glow: rgb(0x5e231d),
                bg_glow2: rgb(0xcc5844),
                shell: rgb(0xff8c75),
                body_deep: rgb(0x5e221b),
                body_mid: rgb(0xbd4a38),
                body_core: rgb(0xe66c56),
                rim_hi: rgb(0xffdcd4),
                bounce: rgb(0xffb36b),
                cheek: rgb(0xff968a),
                eye_glow: rgb(0xffc4b5),
                pupil: rgb(0x2b100e),
                iris: rgb(0xffb570),
                mote1: rgb(0xffa48f),
                mote2: rgb(0xffd08a),
            },
        }
    }
}

/// Paints the shiny bioluminescent liquid-glass blob into a 100×100 unit board.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    pen: &mut Pen<'_>,
    worn: Look,
    primary: bool,
    mood: Mood,
    blinking: bool,
    pose: Pose,
    _tile: Rgba,
    detailed: bool,
) {
    let th = Theme::resolve(worn.tile, primary);
    let t = pose.breath_s;
    let amp = pose.voice.open;
    let hx = pose.head_x;
    let hy = pose.head_y;
    let lag_x = pose.hair_x;
    let poke = pose.poke;

    let float_y = (t * 2.0).sin() * 2.2
        - if poke > 0. {
            (poke * PI * 3.).sin() * poke * 4.5
        } else {
            0.
        };
    let cx = 50. + hx * 4.0;
    let cy = if detailed { 48. } else { 50. } + hy * 2.8 + float_y;
    let base_r = if detailed { 27.5 } else { 35. }
        + if mood == Mood::Listening { 2.0 } else { 0. }
        + if mood == Mood::Talking { amp * 1.8 } else { 0. };

    // 1. Deep atmospheric studio backdrop with soft layered nebula glow.
    pen.fill(th.bg, |b| {
        shapes::round_rect(b, (0., 0.), (100., 100.), 22.)
    });
    pen.fill(with_alpha(th.bg_glow, 0.50), |b| {
        shapes::ellipse(b, (50. + hx * 4., 48. + hy * 3.), (46., 42.));
    });
    pen.fill(with_alpha(th.bg_glow2, 0.22 + amp * 0.16), |b| {
        shapes::ellipse(b, (cx, cy), (34. + amp * 6., 32. + amp * 5.));
    });

    // 2. Soft floating ground shadow (shrinks as the orb lifts).
    if detailed {
        let sh = (1. - (50. - cy) * 0.025).max(0.65);
        pen.fill(with_alpha(rgb(0x000000), 0.42), |b| {
            shapes::ellipse(b, (cx, 85.5), (22. * sh, 4.4 * sh));
        });
        pen.fill(with_alpha(th.shell, 0.14 + amp * 0.12), |b| {
            shapes::ellipse(b, (cx, 85.5), (14. * sh, 2.2 * sh));
        });
    }

    // 3. Drifting bioluminescent fireflies.
    if detailed {
        paint_fireflies(pen, &th, t, amp, mood);
    }

    // 4. Dual counter-rotating harmonic voice ribbons (Listening & Talking).
    if detailed && matches!(mood, Mood::Talking | Mood::Listening) {
        pen.stroke(
            1.6 + amp * 1.3,
            with_alpha(th.shell, 0.40 + amp * 0.45),
            |b| {
                trace_ring(b, cx, cy, base_r + 6.5 + amp * 4.5, |a| {
                    (a * 4. + t * 7.5).sin() * amp * 4.2 + (a * 3. - t * 5.2).cos() * amp * 2.5
                });
            },
        );
        pen.stroke(1.1, with_alpha(th.bounce, 0.22 + amp * 0.32), |b| {
            trace_ring(b, cx, cy, base_r + 11.5 + amp * 6.5, |a| {
                (a * 5. - t * 6.0).cos() * amp * 3.4 + (a * 2. + t * 4.0).sin() * amp * 2.0
            });
        });
    }

    // 5. Spring-lagged trailing translucent liquid aura shell.
    let w_speed = if mood == Mood::Talking { 6.8 } else { 2.2 };
    let t_speed = if mood == Mood::Working { 4.8 } else { 3.0 };
    if detailed {
        let lx = cx - lag_x * 3.2;
        let ly = cy - hy * 1.6;
        pen.fill(with_alpha(th.shell, 0.24 + amp * 0.14), |b| {
            trace_ring(b, lx, ly, base_r + 2.6 + amp * 1.5, |a| {
                (a * 3. + t * w_speed - 0.5).sin() * (1.8 + amp * 3.6)
                    + (a * 5. - t * t_speed).cos() * (1.0 + amp * 2.0)
                    + (a.cos() * hx + a.sin() * hy) * 2.4
            });
        });
    }

    // 6. 4-layer subsurface liquid-glass body.
    let wobble = |a: f32| -> f32 {
        let w1 = (a * 3. + t * w_speed).sin() * (1.5 + amp * 3.6);
        let w2 = (a * 5. - t * t_speed).cos() * (0.9 + amp * 2.0);
        let pw = if poke > 0. {
            (a * 2. + poke * 12.).sin() * poke * 5.5
        } else {
            0.
        };
        w1 + w2 + pw + (a.cos() * hx + a.sin() * hy) * 2.8
    };

    pen.fill(th.body_deep, |b| trace_ring(b, cx, cy, base_r, wobble));
    pen.fill(th.body_mid, |b| {
        trace_ring(b, cx - 1.2 + hx, cy - 1.5 + hy * 0.8, base_r * 0.89, |a| {
            wobble(a) * 0.85
        });
    });
    pen.fill(with_alpha(th.body_core, 0.88), |b| {
        trace_ring(b, cx - 2.4 + hx * 1.4, cy - 3.2 + hy, base_r * 0.72, |a| {
            wobble(a) * 0.65
        });
    });

    if detailed {
        let bounce_at = Transform::rotation(Angle::radians(-0.15))
            .then_translate(vector(cx + 3., cy + base_r * 0.56));
        pen.fill_at(bounce_at, with_alpha(th.bounce, 0.30 + amp * 0.18), |b| {
            shapes::ellipse(b, (0., 0.), (base_r * 0.50, base_r * 0.22));
        });
    }

    // Crisp luminous outer rim-light stroke.
    pen.stroke(
        if detailed { 1.4 } else { 2.0 },
        with_alpha(th.rim_hi, if detailed { 0.55 } else { 0.45 }),
        |b| trace_ring(b, cx, cy, base_r, wobble),
    );

    // Dual glossy liquid-glass specular droplets (upper-left).
    let sheen_at = Transform::rotation(Angle::radians(-0.48))
        .then_translate(vector(cx - base_r * 0.36, cy - base_r * 0.44));
    pen.fill_at(sheen_at, with_alpha(th.rim_hi, 0.52), |b| {
        shapes::ellipse(b, (0., 0.), (base_r * 0.24, base_r * 0.10));
    });
    if detailed {
        pen.fill(with_alpha(th.rim_hi, 0.48), |b| {
            shapes::ellipse(b, (cx - base_r * 0.56, cy - base_r * 0.18), (1.5, 1.5));
        });
        paint_orbiting_beads(pen, &th, cx, cy, base_r, t, amp, poke, lag_x, hy, mood);
    }

    // 7. Soft glowing cheeks + backlit luminous eyes + minimal voice/laugh dot.
    paint_face(pen, &th, worn.eyes, cx, cy, mood, blinking, pose, detailed);

    if primary {
        let star_at =
            Transform::rotation(Angle::degrees(12.)).then_translate(vector(cx + 21., cy - 21.));
        pen.fill_at(star_at, rgb(0xfdfcf9), |b| shapes::trace(b, shapes::STAR));
        pen.stroke_at(star_at, 1.0, rgb(0x16171a), |b| {
            shapes::trace(b, shapes::STAR);
        });
    }
}

fn paint_fireflies(pen: &mut Pen<'_>, th: &Theme, t: f32, amp: f32, mood: Mood) {
    let count = if mood == Mood::Talking { 7 } else { 4 };
    for i in 0..count {
        let fi = i as f32;
        let speed = 7. + fi * 2.2 + amp * 9.;
        let x = (fi * 23. + 11. + (t * 1.3 + fi * 1.7).sin() * 7.).rem_euclid(88.) + 6.;
        let y = 96. - (t * speed + fi * 19.).rem_euclid(92.);
        let alpha = ((0.20 + amp * 0.35) * ((y / 96.) * PI).sin()).max(0.);
        let color = if i % 2 == 0 { th.mote1 } else { th.mote2 };
        let r = 0.9 + (i % 3) as f32 * 0.45;
        pen.fill(with_alpha(color, alpha), |b| {
            shapes::ellipse(b, (x, y), (r, r))
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_orbiting_beads(
    pen: &mut Pen<'_>,
    th: &Theme,
    cx: f32,
    cy: f32,
    base_r: f32,
    t: f32,
    amp: f32,
    poke: f32,
    lag_x: f32,
    hy: f32,
    mood: Mood,
) {
    let beads = [
        (-2.35_f32, base_r + 8.5, 2.8_f32, 0.7_f32, th.body_core),
        (0.45, base_r + 10.5, 2.0, -0.55, th.bounce),
        (2.45, base_r + 7.5, 1.6, 0.9, th.bounce),
    ];
    let mul = if mood == Mood::Working { 2.4 } else { 0.7 };
    for (ang, dist, r, spd, color) in beads {
        let a = ang + t * spd * mul;
        let d = dist + amp * 5. + poke * 8.;
        let bx = cx - lag_x * 4. + a.cos() * d;
        let by = cy - hy * 2.2 + a.sin() * d * 0.85;
        pen.fill(with_alpha(color, 0.78), |b| {
            shapes::ellipse(b, (bx, by), (r, r))
        });
        pen.fill(with_alpha(th.rim_hi, 0.70), |b| {
            shapes::ellipse(b, (bx - r * 0.28, by - r * 0.28), (r * 0.32, r * 0.32));
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_face(
    pen: &mut Pen<'_>,
    th: &Theme,
    eyes: Eyes,
    cx: f32,
    cy: f32,
    mood: Mood,
    blinking: bool,
    pose: Pose,
    detailed: bool,
) {
    let hx = pose.head_x;
    let hy = pose.head_y;
    let amp = pose.voice.open;
    let poke = pose.poke;
    let ex_off = hx * 6.8;
    let ey_off = hy * 4.8;
    let white = rgb(0xfcfbf7);

    if detailed {
        let cheek_a = if poke > 0.08 { 0.55 } else { 0.18 + amp * 0.15 };
        for side in [-1.0_f32, 1.0] {
            pen.fill(with_alpha(th.cheek, cheek_a), |b| {
                shapes::ellipse(
                    b,
                    (cx + side * 14.5 + ex_off, cy + 6.5 + ey_off),
                    (4.2, 2.2),
                );
            });
        }
    }

    for side in [-1.0_f32, 1.0] {
        let ex = cx + side * 9.8 + ex_off;
        let ey = cy - 0.5 + ey_off;

        if detailed {
            pen.fill(with_alpha(th.eye_glow, 0.26 + amp * 0.16), |b| {
                shapes::ellipse(b, (ex, ey), (7.6, 8.6));
            });
        }

        if poke > 0.12 {
            pen.stroke(2.8, white, |b| {
                b.move_to(shapes::pt(ex - 4.8, ey + 1.4));
                b.curve_to(shapes::pt(ex + 4.8, ey + 1.4), shapes::pt(ex, ey - 4.8));
            });
            continue;
        }
        if blinking {
            pen.stroke(2.5, white, |b| {
                b.move_to(shapes::pt(ex - 4.6, ey + 0.3));
                b.curve_to(shapes::pt(ex + 4.6, ey + 0.3), shapes::pt(ex, ey + 2.2));
            });
            continue;
        }

        let (mut rx, mut ry) = match eyes {
            Eyes::Round => (4.7, 5.7),
            Eyes::Oval => (4.3, 6.2),
            Eyes::Lashes => (4.7, 5.8),
            Eyes::Sparkle => (5.0, 6.2),
            Eyes::Cat => (5.2, 4.8),
        };
        if mood == Mood::Listening {
            rx *= 1.10;
            ry *= 1.12;
        } else if mood == Mood::Talking {
            rx += amp * 0.8;
            ry = (ry - amp * 0.9).max(3.0);
        }

        pen.fill(white, |b| shapes::ellipse(b, (ex, ey), (rx, ry)));
        if detailed {
            let px = ex + hx * 1.9;
            let py = ey + hy * 1.6;
            pen.fill(th.iris, |b| {
                shapes::ellipse(b, (px, py + 0.6), (rx * 0.58, ry * 0.56));
            });
            pen.fill(th.pupil, |b| {
                shapes::ellipse(
                    b,
                    (px, py),
                    (
                        rx * 0.38,
                        if eyes == Eyes::Cat {
                            ry * 0.52
                        } else {
                            ry * 0.40
                        },
                    ),
                );
            });
            pen.fill(rgb(0xffffff), |b| {
                shapes::ellipse(b, (px + 1.25, py - 1.35), (1.15, 1.15));
            });
            pen.fill(rgb(0xffffff), |b| {
                shapes::ellipse(b, (px - 1.0, py + 1.2), (0.55, 0.55));
            });
            if matches!(eyes, Eyes::Cat | Eyes::Lashes) {
                pen.stroke(1.5, white, |b| {
                    b.move_to(shapes::pt(ex + side * rx * 0.8, ey - ry * 0.45));
                    b.line_to(shapes::pt(ex + side * (rx + 2.0), ey - ry * 0.80));
                });
            }
        }
    }

    if detailed && (mood == Mood::Talking || poke > 0.15) {
        let mx = cx + ex_off * 0.95;
        let my = cy + 8.5 + ey_off * 0.85;
        if poke > 0.15 {
            pen.stroke(1.9, rgb(0xffffff), |b| {
                b.move_to(shapes::pt(mx - 3.6, my - 0.5));
                b.curve_to(shapes::pt(mx + 3.6, my - 0.5), shapes::pt(mx, my + 3.2));
            });
        } else if amp > 0.18 {
            pen.fill(with_alpha(rgb(0xffffff), 0.85), |b| {
                shapes::ellipse(b, (mx, my), (2.2 + amp * 2.4, 1.0 + amp * 2.6));
            });
        }
    }
}

fn trace_ring(b: &mut PathBuilder, cx: f32, cy: f32, base_r: f32, offset: impl Fn(f32) -> f32) {
    for i in 0..=RING_STEPS {
        let a = (i as f32 / RING_STEPS as f32) * TAU - PI * 0.5;
        let r = (base_r + offset(a)).max(6.);
        let pt = shapes::pt(cx + a.cos() * r, cy + a.sin() * r);
        if i == 0 {
            b.move_to(pt);
        } else {
            b.line_to(pt);
        }
    }
    b.close();
}

const fn with_alpha(color: Rgba, a: f32) -> Rgba {
    Rgba { a, ..color }
}
