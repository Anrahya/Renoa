//! Liquid Glass GPU surface primitives: multi-stop translucent gradients,
//! top-edge specular rim highlights, and theme-aware depth borders.

use gpui_kit::{
    Div, Hsla, IntoElement, ParentElement as _, Styled as _, div, linear_color_stop,
    linear_gradient, rgba,
};

use crate::theme::{Palette, u};

/// Whether `palette` is a dark surface theme.
pub(crate) fn is_dark(palette: Palette) -> bool {
    palette.background.l < 0.5
}

/// Crisp translucent specular border for Liquid Glass surfaces.
pub(crate) fn rim(palette: Palette) -> Hsla {
    if is_dark(palette) {
        rgba(0xffffff24).into()
    } else {
        rgba(0x14161a1f).into()
    }
}

/// Stronger rim border when focused or hovered.
pub(crate) fn rim_strong(palette: Palette) -> Hsla {
    if is_dark(palette) {
        rgba(0xffffff3d).into()
    } else {
        rgba(0x14161a36).into()
    }
}

/// Neutral Liquid Glass vertical fill gradient (luminous top sheen into frosted base).
pub(crate) fn surface_fill(palette: Palette) -> gpui_kit::Background {
    if is_dark(palette) {
        linear_gradient(
            180.,
            linear_color_stop(palette.surface_raised.opacity(0.86), 0.),
            linear_color_stop(palette.card.opacity(0.94), 1.),
        )
    } else {
        linear_gradient(
            180.,
            linear_color_stop(palette.composer.opacity(0.95), 0.),
            linear_color_stop(rgba(0xf4f6f1eb), 1.),
        )
    }
}

/// Accent-tinted Liquid Glass vertical gradient (e.g., OAuth pop-up, Ask card).
pub(crate) fn tinted_fill(tint: Hsla, palette: Palette) -> gpui_kit::Background {
    let top_alpha = if is_dark(palette) { 0.20 } else { 0.14 };
    let bottom = if is_dark(palette) {
        palette.card.opacity(0.95)
    } else {
        rgba(0xfffffff4).into()
    };
    linear_gradient(
        180.,
        linear_color_stop(tint.opacity(top_alpha), 0.),
        linear_color_stop(bottom, 1.),
    )
}

/// Delicate 1px top-edge specular reflection bar positioned inside a `relative()`
/// Liquid Glass container so curved glass catches overhead light on the GPU.
pub(crate) fn top_specular(inset_x: f32, palette: Palette) -> impl IntoElement {
    let peak: Hsla = if is_dark(palette) {
        rgba(0xffffff38).into()
    } else {
        rgba(0xffffffcc).into()
    };
    let mut edge = peak;
    edge.a = 0.;
    div()
        .absolute()
        .top_0()
        .left(u(inset_x))
        .right(u(inset_x))
        .h(u(1.))
        .bg(linear_gradient(
            90.,
            linear_color_stop(edge, 0.),
            linear_color_stop(peak, 0.5),
        ))
}

/// Applies neutral Liquid Glass fill, rim border, and soft depth shadow to a `Div`.
pub(crate) fn panel(base: Div, radius: f32, palette: Palette) -> Div {
    base.relative()
        .overflow_hidden()
        .rounded(u(radius))
        .bg(surface_fill(palette))
        .border_1()
        .border_color(rim(palette))
        .child(top_specular(radius.min(18.), palette))
}
