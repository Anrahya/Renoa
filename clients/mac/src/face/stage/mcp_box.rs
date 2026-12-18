//! 3D-isometric Origami MCP Box conjured beside Renoa while an MCP/tool call
//! runs: folds open with spring-animated lid flaps, upward glow rays, and the
//! real embedded service logo (Exa, Upstox, Groww, Gmail, GitHub, etc.)
//! levitating right out of the box.

use std::f32::consts::PI;

use gpui_kit::{
    Bounds, Div, FontWeight, Hsla, ParentElement as _, PathBuilder, PathStyle, Pixels,
    SharedString, StrokeOptions, Styled as _, Window, canvas, div, point, px, rgb,
};
use lyon_tessellation::{LineCap, LineJoin};

use crate::{
    glass, icons,
    theme::{Palette, u},
};

/// Renders the animated origami MCP box with `service_key` levitating out of
/// its open lid (`open_progress` in `0.0..=1.0`, `elapsed` in seconds).
pub fn mcp_box_prop(
    service_key: &str,
    service_label: &str,
    open_progress: f32,
    elapsed: f32,
    accent: Hsla,
    palette: Palette,
) -> Div {
    let dark = glass::is_dark(palette);
    let open = open_progress.clamp(0.0, 1.0);
    // Smooth pop-out rise + gentle floating bob for the levitating service icon.
    let bob = (elapsed * 4.2).sin() * 3.5;
    let icon_top = 42. - open * 28. + bob * open;

    div()
        .relative()
        .w(u(96.))
        .h(u(108.))
        .flex_none()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    paint_origami_box(bounds, open, elapsed, accent, dark, window);
                },
            )
            .absolute()
            .inset_0()
            .size_full(),
        )
        .child(
            div()
                .absolute()
                .top(u(icon_top))
                .left_0()
                .right_0()
                .flex()
                .flex_col()
                .items_center()
                .gap(u(4.))
                .opacity((open * 1.4).clamp(0.0, 1.0))
                .child(
                    div()
                        .size(u(32.))
                        .rounded(u(9.))
                        .bg(palette.card.opacity(0.96))
                        .border_1()
                        .border_color(accent.opacity(0.55))
                        .shadow_sm()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icons::step_icon(service_key, false, 20., palette)),
                )
                .child(
                    div()
                        .max_w(u(92.))
                        .px(u(7.))
                        .py(u(2.))
                        .rounded_full()
                        .bg(palette.card.opacity(0.94))
                        .border_1()
                        .border_color(palette.outline_strong)
                        .text_size(u(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text)
                        .truncate()
                        .child(SharedString::from(service_label.to_owned())),
                ),
        )
}

fn paint_origami_box(
    bounds: Bounds<Pixels>,
    open: f32,
    elapsed: f32,
    accent: Hsla,
    dark: bool,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 10.0 || h <= 10.0 {
        return;
    }
    let cx = f32::from(bounds.origin.x) + w * 0.5;
    let cy = f32::from(bounds.origin.y) + h * 0.72;
    let rx = w * 0.28;
    let ry = w * 0.14;
    let depth = h * 0.22;

    // 1) Upward luminous magic beam spilling out of the open origami box.
    if open > 0.05 {
        let pulse = 0.85 + 0.15 * (elapsed * 5.0).sin();
        let top_y = cy - depth * 2.4 * open;
        let spread = rx * (1.25 + 0.45 * open);
        let mut beam = PathBuilder::fill();
        beam.move_to(point(px(cx - rx * 0.85), px(cy - ry * 0.15)));
        beam.line_to(point(px(cx - spread), px(top_y)));
        beam.line_to(point(px(cx + spread), px(top_y)));
        beam.line_to(point(px(cx + rx * 0.85), px(cy - ry * 0.15)));
        beam.close();
        if let Ok(built) = beam.build() {
            window.paint_path(built, accent.opacity(0.11 * open * pulse));
        }
    }

    // Isometric vertices of the cube base & top rim.
    let top_back = (cx, cy - ry);
    let top_left = (cx - rx, cy);
    let top_front = (cx, cy + ry);
    let top_right = (cx + rx, cy);
    let bot_left = (cx - rx, cy + depth);
    let bot_front = (cx, cy + ry + depth);
    let bot_right = (cx + rx, cy + depth);

    let paper_light: Hsla = if dark {
        rgb(0x2a2623).into()
    } else {
        rgb(0xfaf6ee).into()
    };
    let paper_mid: Hsla = if dark {
        rgb(0x211e1b).into()
    } else {
        rgb(0xede6d8).into()
    };
    let paper_inner: Hsla = if dark {
        rgb(0x161412).into()
    } else {
        rgb(0xdcd3c3).into()
    };
    let crease = accent.opacity(0.75);

    // 2) Dark open cavity interior (visible as flaps swing open).
    fill_quad(
        [top_back, top_right, top_front, top_left],
        paper_inner,
        window,
    );

    // 3) Back two origami flaps swinging outward as `open` goes 0 -> 1.
    let flap_lift = ry * (0.35 + 1.35 * open);
    let flap_out = rx * (0.20 + 0.52 * open);
    fill_quad(
        [
            top_back,
            top_left,
            (top_left.0 - flap_out, top_left.1 - flap_lift),
            (top_back.0 - flap_out * 0.8, top_back.1 - flap_lift * 0.85),
        ],
        paper_light,
        window,
    );
    fill_quad(
        [
            top_back,
            top_right,
            (top_right.0 + flap_out, top_right.1 - flap_lift),
            (top_back.0 + flap_out * 0.8, top_back.1 - flap_lift * 0.85),
        ],
        paper_mid,
        window,
    );

    // 4) Front-left and front-right origami box walls.
    fill_quad(
        [top_left, top_front, bot_front, bot_left],
        paper_light,
        window,
    );
    fill_quad(
        [top_front, top_right, bot_right, bot_front],
        paper_mid,
        window,
    );

    // 5) Crisp ink-fold crease lines defining the MCP cube silhouette.
    stroke_polyline(&[top_left, top_front, top_right], 1.4, crease, window);
    stroke_polyline(
        &[top_left, bot_left, bot_front, bot_right, top_right],
        1.3,
        crease.opacity(0.65),
        window,
    );
    stroke_polyline(&[top_front, bot_front], 1.3, crease.opacity(0.65), window);

    // 6) Tiny rising origami sparkles out of the open box.
    if open > 0.2 {
        let gold: Hsla = rgb(0xe8b84b).into();
        for i in 0..4 {
            let fi = i as f32;
            let p = (elapsed * 1.15 + fi * 0.27).rem_euclid(1.0);
            let sx = cx + (fi * 1.9 + elapsed * 2.2).sin() * rx * 0.95;
            let sy = cy - p * h * 0.62;
            let alpha = (p * PI).sin() * open * 0.85;
            let r = 2.6 + (i % 2) as f32 * 1.2;
            let mut d = PathBuilder::fill();
            d.move_to(point(px(sx), px(sy - r)));
            d.line_to(point(px(sx + r * 0.7), px(sy)));
            d.line_to(point(px(sx), px(sy + r)));
            d.line_to(point(px(sx - r * 0.7), px(sy)));
            d.close();
            if let Ok(built) = d.build() {
                window.paint_path(built, if i % 2 == 0 { accent } else { gold }.opacity(alpha));
            }
        }
    }
}

fn fill_quad(pts: [(f32, f32); 4], color: Hsla, window: &mut Window) {
    let mut path = PathBuilder::fill();
    path.move_to(point(px(pts[0].0), px(pts[0].1)));
    for &(x, y) in &pts[1..] {
        path.line_to(point(px(x), px(y)));
    }
    path.close();
    if let Ok(built) = path.build() {
        window.paint_path(built, color);
    }
}

fn stroke_polyline(pts: &[(f32, f32)], width: f32, color: Hsla, window: &mut Window) {
    if pts.len() < 2 {
        return;
    }
    let style = StrokeOptions {
        line_width: width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    let mut path = PathBuilder::fill().with_style(PathStyle::Stroke(style));
    path.move_to(point(px(pts[0].0), px(pts[0].1)));
    for &(x, y) in &pts[1..] {
        path.line_to(point(px(x), px(y)));
    }
    if let Ok(built) = path.build() {
        window.paint_path(built, color);
    }
}
