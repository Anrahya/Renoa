//! Embedded Lucide SVG icons and signature MCP/service visual badges.

use std::borrow::Cow;

use gpui_kit::{
    AssetSource, Div, Hsla, IntoElement, ParentElement as _, Result, SharedString, Styled as _,
    assets::{Assets, IconName, icon_assets},
    component::Icon,
    div, rgb,
};

use crate::{
    glass,
    theme::{Palette, u},
};

pub mod brands;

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
        PanelRight,
        PanelRightOpen,
        Library,
        Pin,
        PinOff,
        Archive,
        ArchiveRestore,
        Trash,
        Plus,
        ArrowRight,
        ChevronRight,
        ChevronDown,
        RefreshCw,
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
    if contains_any(&lower, &["library", "board"]) {
        return ServiceVisual {
            icon: IconName::Library,
            tint: palette.cobalt,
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
            icon: IconName::Sparkles,
            tint: palette.secondary,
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

/// Clean app/service badge: uses the authentic embedded brand logo when known
/// (Google Drive, Calendar, Gmail, Colab, AgentMail, Exa, Upstox, Groww, X,
/// GitHub), falling back to a minimal neutral Lucide glyph tile.
pub fn service_badge(key: &str, size: f32, palette: Palette) -> Div {
    if let Some(brand) = brands::resolve(key) {
        return brands::tile(brand, size, palette);
    }
    let visual = service_visual(key, palette);
    let radius = (size * 0.24).clamp(5., 11.);
    div()
        .size(u(size))
        .flex_none()
        .rounded(u(radius))
        .bg(visual.tint.opacity(0.12))
        .border_1()
        .border_color(visual.tint.opacity(0.24))
        .flex()
        .items_center()
        .justify_center()
        .child(svg(visual.icon, size * 0.54, visual.tint))
}

/// Clean inline 15px service/tool icon for chat work steps: renders the real
/// brand mark directly, or a quiet monochrome glyph so generic built-in tools
/// never clutter the thread with loud multi-colored wireframe icons.
pub fn step_icon(key: &str, failed: bool, size: f32, palette: Palette) -> Div {
    if !failed && let Some(brand) = brands::resolve(key) {
        return brands::inline(brand, size);
    }
    let visual = service_visual(key, palette);
    let tint = if failed {
        palette.danger
    } else {
        palette.secondary.opacity(0.85)
    };
    div()
        .size(u(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(svg(visual.icon, size * 0.86, tint))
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
            IconName::PanelRight,
            IconName::PanelRightOpen,
            IconName::Library,
            IconName::Pin,
            IconName::PinOff,
            IconName::Archive,
            IconName::ArchiveRestore,
            IconName::Trash,
            IconName::Plus,
            IconName::ArrowRight,
            IconName::ChevronRight,
            IconName::ChevronDown,
            IconName::RefreshCw,
        ] {
            let path = icon.path();
            assert!(
                Icons.load(&path).ok().flatten().is_some(),
                "{path} is embedded"
            );
        }
    }

    #[test]
    fn resolves_real_brand_marks_for_connected_services() {
        use super::brands::{Brand, resolve};

        assert_eq!(resolve("renoa-drive"), Some(Brand::GoogleDrive));
        assert_eq!(resolve("renoa-calendar"), Some(Brand::GoogleCalendar));
        assert_eq!(resolve("google-gmail"), Some(Brand::Gmail));
        assert_eq!(resolve("agentmail"), Some(Brand::AgentMail));
        assert_eq!(resolve("exa-mcp"), Some(Brand::Exa));
        assert_eq!(resolve("upstox-mcp"), Some(Brand::Upstox));
        assert_eq!(resolve("groww-mcp"), Some(Brand::Groww));
        assert_eq!(resolve("colab"), Some(Brand::Colab));
        assert_eq!(resolve("X"), Some(Brand::X));
        assert_eq!(resolve("github"), Some(Brand::GitHub));
        // Ensure every brand asset decodes into an embedded GPUI Image.
        for brand in [
            Brand::AgentMail,
            Brand::Colab,
            Brand::Exa,
            Brand::GitHub,
            Brand::Gmail,
            Brand::GoogleCalendar,
            Brand::GoogleDrive,
            Brand::Groww,
            Brand::Upstox,
            Brand::X,
        ] {
            assert!(!brand.image().bytes().is_empty());
        }
    }
}
