//! Embedded official brand icons for connected apps and MCP services.
//!
//! Sources & licenses:
//! - `x.svg`, `github.svg`, `colab.svg`: adapted from `simple-icons` v14 (CC0 1.0 Universal).
//! - `google-drive.png`, `google-calendar.png`, `gmail.png`: official Google Workspace product marks.
//! - `exa.svg`, `agentmail.png`, `upstox.png`, `groww.png`: official service brand marks.

use std::sync::{Arc, OnceLock};

use gpui_kit::{
    Div, Image, ImageFormat, ObjectFit, ParentElement as _, Styled as _, StyledImage as _, div,
    img, rgba,
};

use crate::{
    glass,
    theme::{Palette, u},
};

/// A recognized real-world service brand icon embedded in the desktop binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Brand {
    AgentMail,
    Colab,
    Exa,
    GitHub,
    Gmail,
    GoogleCalendar,
    GoogleDrive,
    Groww,
    Upstox,
    X,
}

impl Brand {
    /// Whether the asset already fills its square tile edge-to-edge (needs no
    /// inner padding or white backing).
    const fn full_bleed(self) -> bool {
        matches!(
            self,
            Self::AgentMail | Self::Exa | Self::GitHub | Self::Upstox | Self::X
        )
    }

    pub(crate) fn image(self) -> Arc<Image> {
        match self {
            Self::AgentMail => cached(
                &AGENTMAIL,
                ImageFormat::Png,
                include_bytes!("../../assets/brands/agentmail.png"),
            ),
            Self::Colab => cached(
                &COLAB,
                ImageFormat::Svg,
                include_bytes!("../../assets/brands/colab.svg"),
            ),
            Self::Exa => cached(
                &EXA,
                ImageFormat::Svg,
                include_bytes!("../../assets/brands/exa.svg"),
            ),
            Self::GitHub => cached(
                &GITHUB,
                ImageFormat::Svg,
                include_bytes!("../../assets/brands/github.svg"),
            ),
            Self::Gmail => cached(
                &GMAIL,
                ImageFormat::Png,
                include_bytes!("../../assets/brands/gmail.png"),
            ),
            Self::GoogleCalendar => cached(
                &CALENDAR,
                ImageFormat::Png,
                include_bytes!("../../assets/brands/google-calendar.png"),
            ),
            Self::GoogleDrive => cached(
                &DRIVE,
                ImageFormat::Png,
                include_bytes!("../../assets/brands/google-drive.png"),
            ),
            Self::Groww => cached(
                &GROWW,
                ImageFormat::Png,
                include_bytes!("../../assets/brands/groww.png"),
            ),
            Self::Upstox => cached(
                &UPSTOX,
                ImageFormat::Png,
                include_bytes!("../../assets/brands/upstox.png"),
            ),
            Self::X => cached(
                &X,
                ImageFormat::Svg,
                include_bytes!("../../assets/brands/x.svg"),
            ),
        }
    }
}

static AGENTMAIL: OnceLock<Arc<Image>> = OnceLock::new();
static COLAB: OnceLock<Arc<Image>> = OnceLock::new();
static EXA: OnceLock<Arc<Image>> = OnceLock::new();
static GITHUB: OnceLock<Arc<Image>> = OnceLock::new();
static GMAIL: OnceLock<Arc<Image>> = OnceLock::new();
static CALENDAR: OnceLock<Arc<Image>> = OnceLock::new();
static DRIVE: OnceLock<Arc<Image>> = OnceLock::new();
static GROWW: OnceLock<Arc<Image>> = OnceLock::new();
static UPSTOX: OnceLock<Arc<Image>> = OnceLock::new();
static X: OnceLock<Arc<Image>> = OnceLock::new();

fn cached(slot: &OnceLock<Arc<Image>>, format: ImageFormat, bytes: &'static [u8]) -> Arc<Image> {
    Arc::clone(slot.get_or_init(|| Arc::new(Image::from_bytes(format, bytes.to_vec()))))
}

/// Resolves an app/MCP connection name or tool label to its embedded brand mark.
pub fn resolve(key: &str) -> Option<Brand> {
    let lower = key.to_ascii_lowercase();
    if lower.contains("agentmail") || lower.contains("agent mail") || lower.contains("agent_mail") {
        return Some(Brand::AgentMail);
    }
    if lower.contains("gmail") {
        return Some(Brand::Gmail);
    }
    if lower.contains("calendar") || has_word(&lower, "cal") {
        return Some(Brand::GoogleCalendar);
    }
    if lower.contains("drive") || lower.contains("gdrive") {
        return Some(Brand::GoogleDrive);
    }
    if lower.contains("colab") {
        return Some(Brand::Colab);
    }
    if lower.contains("upstox") || lower.contains("upstock") {
        return Some(Brand::Upstox);
    }
    if lower.contains("groww") {
        return Some(Brand::Groww);
    }
    if has_word(&lower, "exa") {
        return Some(Brand::Exa);
    }
    if lower.contains("github") {
        return Some(Brand::GitHub);
    }
    if lower.contains("twitter") || has_word(&lower, "x") {
        return Some(Brand::X);
    }
    None
}

/// Renders a crisp rounded brand tile (for Home Connected Apps, Apps sheet,
/// and OAuth setup pop-up).
pub fn tile(brand: Brand, size: f32, palette: Palette) -> Div {
    let radius = (size * 0.24).clamp(4.5, 11.);
    if brand.full_bleed() {
        return div()
            .size(u(size))
            .flex_none()
            .rounded(u(radius))
            .overflow_hidden()
            .border_1()
            .border_color(glass::rim(palette))
            .child(img(brand.image()).size_full().object_fit(ObjectFit::Cover));
    }
    let backing = if glass::is_dark(palette) {
        rgba(0xffffff14)
    } else {
        rgba(0xffffffff)
    };
    let pad = (size * 0.14).max(2.);
    div()
        .size(u(size))
        .flex_none()
        .rounded(u(radius))
        .overflow_hidden()
        .bg(backing)
        .border_1()
        .border_color(glass::rim(palette))
        .p(u(pad))
        .flex()
        .items_center()
        .justify_center()
        .child(
            img(brand.image())
                .size_full()
                .object_fit(ObjectFit::Contain),
        )
}

/// Renders a tiny crisp brand icon inline inside chat tool steps (no heavy
/// outer frame).
pub fn inline(brand: Brand, size: f32) -> Div {
    let radius = if brand.full_bleed() {
        (size * 0.24).max(3.5)
    } else {
        0.
    };
    div()
        .size(u(size))
        .flex_none()
        .rounded(u(radius))
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .child(
            img(brand.image())
                .size_full()
                .object_fit(if brand.full_bleed() {
                    ObjectFit::Cover
                } else {
                    ObjectFit::Contain
                }),
        )
}

fn has_word(haystack: &str, needle: &str) -> bool {
    haystack
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| part == needle)
}
