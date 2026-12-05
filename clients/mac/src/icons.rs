//! Embedded Lucide SVG icons and signature MCP/service visual badges.

use std::borrow::Cow;

use gpui_kit::{
    AssetSource, Div, Hsla, IntoElement, ParentElement as _, Result, SharedString, Styled as _,
    assets::{Assets, IconName, icon_assets},
    component::Icon,
    div, linear_color_stop, linear_gradient,
    prelude::FluentBuilder as _,
    rgb,
};

use crate::{
    glass,
    theme::{Palette, u},
};

icon_assets!(
    Extra,
    [
        House,
        Globe,
        Brain,
        Mail,
        TrendingUp,
        Github,
        MessageSquare,
        Database,
        Terminal,
        FileText,
        Clock,
        PlugZap,
        ShieldCheck,
        Lock,
        ExternalLink,
        Sparkles,
        Bell,
        Wallet,
    ]
);

pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match Extra.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut listed = Extra.list(path)?;
        listed.extend(Assets.list(path)?);
        Ok(listed)
    }
}

/// Renders one embedded Lucide SVG icon at `size` points in `color`.
pub fn svg(name: IconName, size: f32, color: Hsla) -> impl IntoElement {
    Icon::default()
        .path(name.path())
        .size(u(size))
        .text_color(color)
}

/// Icon + signature pigment for an MCP connection, app, or tool.
#[derive(Clone, Copy)]
pub struct ServiceVisual {
    pub icon: IconName,
    pub tint: Hsla,
}

/// Resolves a recognizable Lucide icon and harmonious tint for any app, MCP
/// connection, or tool identifier.
pub fn service_visual(key: &str, palette: Palette) -> ServiceVisual {
    let lower = key.to_ascii_lowercase();
    let dark = glass::is_dark(palette);
    let emerald: Hsla = if dark {
        rgb(0x4fd1a5).into()
    } else {
        rgb(0x1f8a65).into()
    };
    let violet: Hsla = if dark {
        rgb(0xb497eb).into()
    } else {
        rgb(0x6e4db8).into()
    };

    if contains_any(
        &lower,
        &[
            "browse",
            "exa",
            "web",
            "search",
            "fetch",
            "tavily",
            "perplexity",
        ],
    ) {
        return ServiceVisual {
            icon: IconName::Globe,
            tint: palette.cobalt,
        };
    }
    if contains_any(
        &lower,
        &[
            "groww",
            "kite",
            "zerodha",
            "stock",
            "trade",
            "demat",
            "ipo",
            "market",
            "finance",
            "portfolio",
        ],
    ) {
        return ServiceVisual {
            icon: IconName::TrendingUp,
            tint: emerald,
        };
    }
    if contains_any(
        &lower,
        &["wallet", "bank", "stripe", "razorpay", "pay", "billing"],
    ) {
        return ServiceVisual {
            icon: IconName::Wallet,
            tint: emerald,
        };
    }
    if contains_any(&lower, &["memory", "mnem", "recall"]) {
        return ServiceVisual {
            icon: IconName::Brain,
            tint: violet,
        };
    }
    if contains_any(&lower, &["gmail", "mail", "email", "inbox", "outlook"]) {
        return ServiceVisual {
            icon: IconName::Mail,
            tint: palette.clay,
        };
    }
    if contains_any(&lower, &["github", "git", "repo"]) {
        return ServiceVisual {
            icon: IconName::Github,
            tint: palette.text,
        };
    }
    if contains_any(&lower, &["calendar", "cal", "schedule", "meet"]) {
        return ServiceVisual {
            icon: IconName::Calendar,
            tint: palette.cobalt,
        };
    }
    if contains_any(
        &lower,
        &[
            "slack", "discord", "telegram", "whatsapp", "message", "chat",
        ],
    ) {
        return ServiceVisual {
            icon: IconName::MessageSquare,
            tint: palette.cobalt,
        };
    }
    if contains_any(
        &lower,
        &["postgres", "sql", "sqlite", "supabase", "database", "db"],
    ) {
        return ServiceVisual {
            icon: IconName::Database,
            tint: palette.ochre,
        };
    }
    if contains_any(
        &lower,
        &[
            "bash",
            "shell",
            "command",
            "code_mode",
            "script",
            "terminal",
        ],
    ) {
        return ServiceVisual {
            icon: IconName::Terminal,
            tint: palette.secondary,
        };
    }
    if contains_any(
        &lower,
        &[
            "file", "read_", "edit_", "write_", "share_", "drive", "docs", "notion", "obsidian",
            "document",
        ],
    ) {
        return ServiceVisual {
            icon: IconName::FileText,
            tint: palette.ochre,
        };
    }
    if contains_any(
        &lower,
        &[
            "follow",
            "routine",
            "cron",
            "timer",
            "alarm",
            "clock",
            "automation",
        ],
    ) {
        return ServiceVisual {
            icon: IconName::Clock,
            tint: palette.ochre,
        };
    }
    if contains_any(&lower, &["notify", "alert", "bell", "remind"]) {
        return ServiceVisual {
            icon: IconName::Bell,
            tint: palette.clay,
        };
    }
    if contains_any(&lower, &["ask_", "today", "sparkle"]) {
        return ServiceVisual {
            icon: IconName::Sparkles,
            tint: palette.attention,
        };
    }

    let accents = [palette.cobalt, palette.clay, emerald, violet, palette.ochre];
    let hash = lower.bytes().fold(2_166_136_261_u32, |acc, b| {
        (acc ^ u32::from(b)).wrapping_mul(16_777_619)
    });
    ServiceVisual {
        icon: IconName::PlugZap,
        tint: accents[(hash as usize) % accents.len()],
    }
}

/// Luminous Liquid-Glass squircle badge with a crisp Lucide vector icon, used
/// in the OAuth pop-up and Apps sheet.
pub fn service_badge(key: &str, size: f32, palette: Palette) -> Div {
    let visual = service_visual(key, palette);
    let radius = (size * 0.28).max(7.);
    div()
        .size(u(size))
        .flex_none()
        .relative()
        .overflow_hidden()
        .rounded(u(radius))
        .bg(linear_gradient(
            180.,
            linear_color_stop(visual.tint.opacity(0.24), 0.),
            linear_color_stop(visual.tint.opacity(0.10), 1.),
        ))
        .border_1()
        .border_color(visual.tint.opacity(0.36))
        .flex()
        .items_center()
        .justify_center()
        .child(glass::top_specular(radius * 0.6, palette))
        .child(svg(visual.icon, size * 0.52, visual.tint))
}

/// Compact 20px circular frosted glass medallion for the visual provenance strip.
pub fn tool_medallion(key: &str, failed: bool, overlap: bool, palette: Palette) -> Div {
    let visual = service_visual(key, palette);
    let tint = if failed { palette.danger } else { visual.tint };
    div()
        .size(u(20.))
        .flex_none()
        .relative()
        .when(overlap, |pill| pill.ml(u(-5.)))
        .rounded_full()
        .bg(palette.background)
        .p(u(1.))
        .child(
            div()
                .size_full()
                .rounded_full()
                .bg(tint.opacity(0.18))
                .border_1()
                .border_color(tint.opacity(0.42))
                .flex()
                .items_center()
                .justify_center()
                .child(svg(visual.icon, 10.5, tint)),
        )
        .when(failed, |badge| {
            badge.child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .size(u(6.))
                    .rounded_full()
                    .bg(palette.danger)
                    .border_1()
                    .border_color(palette.background),
            )
        })
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

#[cfg(test)]
mod tests {
    use gpui_kit::{AssetSource as _, assets::IconName};

    use super::Icons;

    /// Every icon the app draws, so a missing one fails here rather than
    /// showing blank.
    #[test]
    fn each_icon_the_app_shows_is_embedded() {
        for icon in [
            IconName::House,
            IconName::Calendar,
            IconName::BookOpen,
            IconName::LayoutDashboard,
            IconName::Settings,
            IconName::Search,
            IconName::Close,
            IconName::Sun,
            IconName::Moon,
            IconName::PanelLeft,
            IconName::PanelLeftOpen,
            IconName::Globe,
            IconName::Brain,
            IconName::Mail,
            IconName::TrendingUp,
            IconName::Github,
            IconName::MessageSquare,
            IconName::Database,
            IconName::Terminal,
            IconName::FileText,
            IconName::Clock,
            IconName::PlugZap,
            IconName::ShieldCheck,
            IconName::Lock,
            IconName::ExternalLink,
            IconName::Sparkles,
            IconName::Bell,
            IconName::Wallet,
        ] {
            let path = icon.path();
            assert!(
                Icons.load(&path).ok().flatten().is_some(),
                "{path} is embedded"
            );
        }
    }
}
