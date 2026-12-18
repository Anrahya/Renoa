//! Automatic domain, activity, and time-of-day wardrobe + personality quips
//! for Living Renoa (pure functions with injected local hour for determinism).

use super::motion::{ActiveToolProp, PresenceInput};
use crate::face::stage::StageClip;

pub(super) const POKE_QUIPS: [&str; 6] = [
    "Hey! Watch the hairpin.",
    "Need something, boss?",
    "Ooh, ticklish~",
    "Poke me again and I'll fold your tabs.",
    "Ready when you are.",
    "Okay okay, I'm walking!",
];

pub(super) const DONE_QUIPS: [&str; 3] = ["← Check this out!", "← All sorted~", "← Right here."];

/// Automatic wardrobe driven by active MCP/tool domain, live activity, and
/// the injected local hour (zero manual outfit controls).
pub(super) fn auto_outfit_id(
    input: &PresenceInput,
    active_mcp: Option<&ActiveToolProp>,
    clip: StageClip,
) -> &'static str {
    if matches!(
        clip,
        StageClip::Walk | StageClip::WalkLeft | StageClip::Twirl
    ) {
        return "pink";
    }
    if matches!(clip, StageClip::Poof | StageClip::Wash | StageClip::Talk) {
        return "yellow";
    }
    if matches!(clip, StageClip::Poke) {
        return "red";
    }
    if let Some(tool) = input.active_tool.as_ref().or(active_mcp) {
        let lower = tool.key.to_ascii_lowercase();
        if lower.contains("exa")
            || lower.contains("browse")
            || lower.contains("github")
            || lower.contains("colab")
            || lower.contains("search")
            || lower.contains("code")
            || lower.contains("terminal")
        {
            return "blue";
        }
        if lower.contains("upstox")
            || lower.contains("groww")
            || lower.contains("market")
            || lower.contains("stock")
            || lower.contains("wallet")
        {
            return "yellow";
        }
        return "red";
    }
    if input.working {
        return "red";
    }
    outfit_for_hour(input.hour)
}

pub(super) const fn outfit_for_hour(hour: u32) -> &'static str {
    match hour {
        6..=11 => "yellow",
        12..=17 => "pink",
        18..=21 => "red",
        _ => "blue",
    }
}
