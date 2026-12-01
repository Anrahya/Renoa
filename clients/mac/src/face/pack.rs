//! Optional local Portrait Pack loader for animated 6-frame character sprites
//! (`idle`, `blink`, `talk_mid`, `talk_open`, `think`, `poke`).
//!
//! Looks under the app's config folder (`~/.config/live.renoa.mac/avatars/primary`
//! on Linux, `~/Library/Application Support/live.renoa.mac/avatars/primary` on
//! macOS). When no pack is present, [`super::Face`] renders the procedural
//! Stylized Bust instead.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use super::rig::{Mood, Pose};

/// Supported image extensions checked in priority order for each frame slot.
const EXTENSIONS: [&str; 4] = ["webp", "png", "jpg", "jpeg"];

/// Which expression/lip-sync frame to display for the current state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    Idle,
    Blink,
    TalkMid,
    TalkOpen,
    Think,
    Poke,
}

/// Discovered local sprite paths for one character. Only `idle` is required;
/// missing optional expression frames fall back cleanly to `idle`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortraitPack {
    pub idle: PathBuf,
    pub blink: Option<PathBuf>,
    pub talk_mid: Option<PathBuf>,
    pub talk_open: Option<PathBuf>,
    pub think: Option<PathBuf>,
    pub poke: Option<PathBuf>,
}

impl PortraitPack {
    /// Loads a portrait pack from `dir`, returning `None` if no `idle.*` exists.
    pub fn load_from(dir: &Path) -> Option<Self> {
        let idle = find_frame(dir, "idle")?;
        Some(Self {
            idle,
            blink: find_frame(dir, "blink"),
            talk_mid: find_frame(dir, "talk_mid"),
            talk_open: find_frame(dir, "talk_open"),
            think: find_frame(dir, "think"),
            poke: find_frame(dir, "poke"),
        })
    }

    /// Chooses the frame path for `(mood, blinking, pose)`, falling back to `idle`.
    pub fn frame_for(&self, mood: Mood, blinking: bool, pose: Pose) -> &PathBuf {
        match select_frame(mood, blinking, pose) {
            FrameKind::Idle => &self.idle,
            FrameKind::Blink => self.blink.as_ref().unwrap_or(&self.idle),
            FrameKind::TalkMid => self.talk_mid.as_ref().unwrap_or(&self.idle),
            FrameKind::TalkOpen => self
                .talk_open
                .as_ref()
                .or(self.talk_mid.as_ref())
                .unwrap_or(&self.idle),
            FrameKind::Think => self.think.as_ref().unwrap_or(&self.idle),
            FrameKind::Poke => self.poke.as_ref().unwrap_or(&self.idle),
        }
    }
}

/// Maps live mood, blink state, and rig pose to a sprite frame slot.
pub fn select_frame(mood: Mood, blinking: bool, pose: Pose) -> FrameKind {
    if pose.poke > 0.12 {
        return FrameKind::Poke;
    }
    if blinking {
        return FrameKind::Blink;
    }
    match mood {
        Mood::Talking => {
            if pose.voice.open > 0.60 {
                FrameKind::TalkOpen
            } else if pose.voice.open > 0.22 {
                FrameKind::TalkMid
            } else {
                FrameKind::Idle
            }
        }
        Mood::Working => FrameKind::Think,
        Mood::Resting | Mood::Listening => FrameKind::Idle,
    }
}

/// Cached local portrait pack for the main agent (`primary`), if installed.
/// Disabled under `#[cfg(test)]` so tests never depend on the host user's files.
pub fn primary_pack() -> Option<Arc<PortraitPack>> {
    if cfg!(test) {
        return None;
    }
    static CACHED: OnceLock<Option<Arc<PortraitPack>>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let dir = avatars_root()?.join("primary");
            PortraitPack::load_from(&dir).map(Arc::new)
        })
        .clone()
}

/// Root folder for local portrait packs (`<app-config>/avatars`).
#[cfg(target_os = "macos")]
pub fn avatars_root() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/live.renoa.mac/avatars"))
}

#[cfg(not(target_os = "macos"))]
pub fn avatars_root() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
    Some(config.join("live.renoa.mac/avatars"))
}

fn find_frame(dir: &Path, stem: &str) -> Option<PathBuf> {
    EXTENSIONS
        .iter()
        .map(|ext| dir.join(format!("{stem}.{ext}")))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{FrameKind, Mood, PortraitPack, Pose, select_frame};
    use crate::face::rig::VoiceSignal;

    #[test]
    fn frame_selection_prioritizes_poke_blink_and_talking_amplitude() {
        let idle = Pose::default();
        assert_eq!(select_frame(Mood::Resting, false, idle), FrameKind::Idle);
        assert_eq!(select_frame(Mood::Working, false, idle), FrameKind::Think);
        assert_eq!(select_frame(Mood::Working, true, idle), FrameKind::Blink);

        let poked = Pose { poke: 0.6, ..idle };
        assert_eq!(select_frame(Mood::Talking, true, poked), FrameKind::Poke);

        let quiet = Pose {
            voice: VoiceSignal {
                open: 0.08,
                width: 1.,
            },
            ..idle
        };
        let mid = Pose {
            voice: VoiceSignal {
                open: 0.40,
                width: 0.85,
            },
            ..idle
        };
        let open = Pose {
            voice: VoiceSignal {
                open: 0.85,
                width: 0.70,
            },
            ..idle
        };
        assert_eq!(select_frame(Mood::Talking, false, quiet), FrameKind::Idle);
        assert_eq!(select_frame(Mood::Talking, false, mid), FrameKind::TalkMid);
        assert_eq!(
            select_frame(Mood::Talking, false, open),
            FrameKind::TalkOpen
        );
    }

    #[test]
    fn pack_loads_available_frames_and_falls_back_cleanly() {
        let dir =
            std::env::temp_dir().join(format!("renoa-portrait-pack-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp pack dir");
        assert!(PortraitPack::load_from(&dir).is_none());

        fs::write(dir.join("idle.jpg"), b"idle").unwrap();
        fs::write(dir.join("blink.jpg"), b"blink").unwrap();
        fs::write(dir.join("talk_mid.jpg"), b"mid").unwrap();

        let pack = PortraitPack::load_from(&dir).expect("pack loads once idle exists");
        assert_eq!(
            pack.frame_for(Mood::Resting, false, Pose::default()),
            &pack.idle
        );
        assert_eq!(
            pack.frame_for(Mood::Resting, true, Pose::default()),
            &dir.join("blink.jpg")
        );
        // Missing `talk_open` falls back to `talk_mid`.
        let open = Pose {
            voice: VoiceSignal {
                open: 0.9,
                width: 0.8,
            },
            ..Pose::default()
        };
        assert_eq!(
            pack.frame_for(Mood::Talking, false, open),
            &dir.join("talk_mid.jpg")
        );
        // Missing `think` falls back to `idle`.
        assert_eq!(
            pack.frame_for(Mood::Working, false, Pose::default()),
            &pack.idle
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
