//! Local Full-Body Living Stage Pack loader for Renoa's transparent animated
//! WebP outfits (`~/.config/live.renoa.mac/avatars/stage/<outfit>/` on Linux,
//! `~/Library/Application Support/live.renoa.mac/avatars/stage/<outfit>/` on
//! macOS) and bounded GPU texture caching.

mod fx;
mod mcp_box;
mod view;
pub use fx::StageFx;
pub use mcp_box::mcp_box_prop;
pub use view::stage_figure;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use gpui_kit::{Hsla, rgb};
use serde::Deserialize;

use super::{pack::avatars_root, rig::Mood};

const EXTENSIONS: [&str; 4] = ["webp", "png", "jpg", "jpeg"];

/// Named animation clips an outfit folder may provide.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StageClip {
    Idle,
    Lean,
    Poke,
    Think,
    Talk,
    Twirl,
    Walk,
    WalkLeft,
    Poof,
    Wash,
}

impl StageClip {
    pub const fn stem(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Lean => "lean",
            Self::Poke => "poke",
            Self::Think => "think",
            Self::Talk => "talk",
            Self::Twirl => "twirl",
            Self::Walk => "walk",
            Self::WalkLeft => "walk_left",
            Self::Poof => "poof",
            Self::Wash => "wash",
        }
    }

    pub const fn for_mood(mood: Mood) -> Self {
        match mood {
            Mood::Resting => Self::Idle,
            Mood::Listening => Self::Lean,
            Mood::Working => Self::Think,
            Mood::Talking => Self::Talk,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct OutfitMeta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    accent: Option<String>,
    #[serde(default)]
    order: Option<u32>,
}

/// One discovered full-body outfit with its required `idle` clip and optional
/// interactive reaction clips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageOutfit {
    pub id: String,
    pub name: String,
    pub accent_rgb: u32,
    pub order: u32,
    pub idle: PathBuf,
    pub lean: Option<PathBuf>,
    pub poke: Option<PathBuf>,
    pub think: Option<PathBuf>,
    pub talk: Option<PathBuf>,
    pub twirl: Option<PathBuf>,
    pub walk: Option<PathBuf>,
    pub walk_left: Option<PathBuf>,
    pub poof: Option<PathBuf>,
    pub wash: Option<PathBuf>,
}

impl StageOutfit {
    pub fn load_from(dir: &Path) -> Option<Self> {
        let id = dir.file_name()?.to_str()?.trim().to_owned();
        if id.is_empty() || id.starts_with('.') {
            return None;
        }
        let idle = find_clip(dir, StageClip::Idle)?;
        let meta = fs::read_to_string(dir.join("outfit.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<OutfitMeta>(&raw).ok())
            .unwrap_or_default();
        let name = meta
            .name
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| title_case(&id));
        let accent_rgb = meta
            .accent
            .as_deref()
            .and_then(parse_hex_rgb)
            .unwrap_or(0xe6785e);
        Some(Self {
            id,
            name,
            accent_rgb,
            order: meta.order.unwrap_or(u32::MAX),
            idle,
            lean: find_clip(dir, StageClip::Lean),
            poke: find_clip(dir, StageClip::Poke),
            think: find_clip(dir, StageClip::Think),
            talk: find_clip(dir, StageClip::Talk),
            twirl: find_clip(dir, StageClip::Twirl),
            walk: find_clip(dir, StageClip::Walk),
            walk_left: find_clip(dir, StageClip::WalkLeft),
            poof: find_clip(dir, StageClip::Poof),
            wash: find_clip(dir, StageClip::Wash),
        })
    }

    /// Returns the exact native clip path if this outfit actually owns `clip`.
    pub fn exact_clip(&self, clip: StageClip) -> Option<&PathBuf> {
        match clip {
            StageClip::Idle => Some(&self.idle),
            StageClip::Lean => self.lean.as_ref(),
            StageClip::Poke => self.poke.as_ref(),
            StageClip::Think => self.think.as_ref(),
            StageClip::Talk => self.talk.as_ref(),
            StageClip::Twirl => self.twirl.as_ref(),
            StageClip::Walk => self.walk.as_ref(),
            StageClip::WalkLeft => self.walk_left.as_ref().or(self.walk.as_ref()),
            StageClip::Poof => self.poof.as_ref(),
            StageClip::Wash => self.wash.as_ref(),
        }
    }

    pub fn accent(&self) -> Hsla {
        rgb(self.accent_rgb).into()
    }

    pub fn clip_path(&self, clip: StageClip) -> &PathBuf {
        match clip {
            StageClip::Idle => &self.idle,
            StageClip::Lean => self.lean.as_ref().unwrap_or(&self.idle),
            StageClip::Poke => self
                .poke
                .as_ref()
                .or(self.twirl.as_ref())
                .or(self.poof.as_ref())
                .or(self.lean.as_ref())
                .unwrap_or(&self.idle),
            StageClip::Think => self
                .think
                .as_ref()
                .or(self.wash.as_ref())
                .or(self.lean.as_ref())
                .unwrap_or(&self.idle),
            StageClip::Talk => self
                .talk
                .as_ref()
                .or(self.lean.as_ref())
                .unwrap_or(&self.idle),
            StageClip::Twirl => self
                .twirl
                .as_ref()
                .or(self.poof.as_ref())
                .or(self.poke.as_ref())
                .or(self.lean.as_ref())
                .unwrap_or(&self.idle),
            StageClip::Walk => self
                .walk
                .as_ref()
                .or(self.twirl.as_ref())
                .unwrap_or(&self.idle),
            StageClip::WalkLeft => self
                .walk_left
                .as_ref()
                .or(self.walk.as_ref())
                .or(self.twirl.as_ref())
                .unwrap_or(&self.idle),
            StageClip::Poof => self
                .poof
                .as_ref()
                .or(self.twirl.as_ref())
                .or(self.poke.as_ref())
                .or(self.lean.as_ref())
                .unwrap_or(&self.idle),
            StageClip::Wash => self
                .wash
                .as_ref()
                .or(self.think.as_ref())
                .or(self.lean.as_ref())
                .unwrap_or(&self.idle),
        }
    }

    pub fn poke_reaction(&self, combo: usize) -> StageClip {
        if combo.is_multiple_of(3) {
            if self.poof.is_some() {
                return StageClip::Poof;
            }
            if self.twirl.is_some() {
                return StageClip::Twirl;
            }
        }
        if combo.is_multiple_of(2) {
            if self.twirl.is_some() {
                return StageClip::Twirl;
            }
            if self.lean.is_some() {
                return StageClip::Lean;
            }
        }
        if self.poke.is_some() {
            StageClip::Poke
        } else if self.twirl.is_some() {
            StageClip::Twirl
        } else if self.poof.is_some() {
            StageClip::Poof
        } else {
            StageClip::Lean
        }
    }

    pub fn celebrate_clip(&self) -> StageClip {
        if self.twirl.is_some() {
            StageClip::Twirl
        } else if self.poof.is_some() {
            StageClip::Poof
        } else if self.poke.is_some() {
            StageClip::Poke
        } else {
            StageClip::Lean
        }
    }
}

/// Discovered non-empty collection of full-body outfits installed locally for Renoa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagePack {
    /// Non-empty invariant enforced by [`StagePack::load_from`].
    outfits: Vec<StageOutfit>,
}

impl StagePack {
    pub fn load_from(dir: &Path) -> Option<Self> {
        let entries = fs::read_dir(dir).ok()?;
        let mut outfits = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && let Some(outfit) = StageOutfit::load_from(&path)
            {
                outfits.push(outfit);
            }
        }
        if outfits.is_empty() {
            return None;
        }
        outfits.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
        Some(Self { outfits })
    }

    pub fn outfit_or_default(&self, id: Option<&str>) -> &StageOutfit {
        id.and_then(|wanted| self.outfits.iter().find(|o| o.id == wanted))
            .unwrap_or(&self.outfits[0])
    }

    /// Resolves `(outfit, clip_path)` for `(preferred_outfit, clip)`: uses the
    /// preferred outfit if it natively owns `clip`, otherwise borrows the outfit
    /// that owns that real animation clip (e.g., `walk`, `talk`, `think`, `poke`,
    /// `twirl`, `poof`) so Renoa NEVER slides statically without real motion.
    pub fn resolve_clip<'a>(
        &'a self,
        preferred_id: &str,
        clip: StageClip,
    ) -> (&'a StageOutfit, &'a PathBuf) {
        let preferred = self.outfit_or_default(Some(preferred_id));
        if let Some(path) = preferred.exact_clip(clip) {
            return (preferred, path);
        }
        for candidate in &self.outfits {
            if let Some(path) = candidate.exact_clip(clip) {
                return (candidate, path);
            }
        }
        (preferred, preferred.clip_path(clip))
    }
}

pub fn stage_pack() -> Option<Arc<StagePack>> {
    if cfg!(test) {
        return None;
    }
    static CACHED: OnceLock<Option<Arc<StagePack>>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let dir = avatars_root()?.join("stage");
            StagePack::load_from(&dir).map(Arc::new)
        })
        .clone()
}

fn find_clip(dir: &Path, clip: StageClip) -> Option<PathBuf> {
    EXTENSIONS
        .iter()
        .map(|ext| dir.join(format!("{}.{ext}", clip.stem())))
        .find(|path| path.is_file())
}

fn parse_hex_rgb(raw: &str) -> Option<u32> {
    let hex = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    (hex.len() == 6).then(|| u32::from_str_radix(hex, 16).ok())?
}

fn title_case(raw: &str) -> String {
    let mut chars = raw.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{StageClip, StagePack, parse_hex_rgb};

    #[test]
    fn stage_pack_discovers_sorted_outfits_and_resolves_fallbacks() {
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let root = std::env::temp_dir().join(format!("renoa-stage-test-{}", uuid::Uuid::new_v4()));
        let _cleanup = Cleanup(root.clone());
        let red = root.join("red");
        let pink = root.join("pink");
        fs::create_dir_all(&red).expect("create red outfit dir");
        fs::create_dir_all(&pink).expect("create pink outfit dir");

        fs::write(
            red.join("outfit.json"),
            r##"{"name":"Crimson","accent":"#e65058","order":0}"##,
        )
        .expect("write outfit metadata");
        fs::write(red.join("idle.webp"), b"red-idle").expect("write red idle");
        fs::write(red.join("lean.webp"), b"red-lean").expect("write red lean");
        fs::write(red.join("poke.webp"), b"red-poke").expect("write red poke");

        fs::write(pink.join("idle.webp"), b"pink-idle").expect("write pink idle");
        fs::write(pink.join("twirl.webp"), b"pink-twirl").expect("write pink twirl");
        fs::write(pink.join("walk.webp"), b"pink-walk").expect("write pink walk");

        let pack = StagePack::load_from(&root).expect("stage pack loads");
        assert_eq!(pack.outfits.len(), 2);
        assert_eq!(pack.outfits[0].id, "red");
        assert_eq!(pack.outfits[0].poke_reaction(1), StageClip::Poke);
        assert_eq!(
            pack.outfits[0].clip_path(StageClip::Talk),
            &red.join("lean.webp")
        );
        assert_eq!(pack.outfits[1].poke_reaction(1), StageClip::Twirl);
        assert_eq!(
            pack.outfits[1].clip_path(StageClip::Walk),
            &pink.join("walk.webp")
        );
        assert_eq!(parse_hex_rgb("#e65058"), Some(0xe65058));
        assert_eq!(parse_hex_rgb("bad"), None);
    }
}
