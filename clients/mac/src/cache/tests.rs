use std::{collections::HashMap, fs};

use renoa_rcp_wire::{DeviceId, TaskId};
use uuid::Uuid;

use super::{ChatCache, RosterSnapshot, TranscriptSnapshot, owner_tag};
use crate::chat::{Line, Speaker};

fn temp_cache_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("renoa-cache-test-{name}-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn round_trips_roster_and_transcript_and_enforces_owner_and_forget() {
    let dir = temp_cache_dir("roundtrip");
    let owner = owner_tag("https://renoa.live", DeviceId::from_uuid(Uuid::new_v4()));
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    let cache = ChatCache::at_dir(dir.clone(), owner);

    cache.save_transcript(
        task_id,
        TranscriptSnapshot {
            through: 42,
            lines: vec![Line {
                speaker: Speaker::Agent,
                text: "Cached reply".to_owned(),
                failed: false,
                at_ms: Some(1_700_000_000_000),
                attachments: Vec::new(),
                trace: Vec::new(),
                library_updates: Vec::new(),
            }],
            working: true,
            active_command: None,
            latest_command: None,
            terminated: Vec::new(),
            request_lines: Vec::new(),
            pending_sends: Vec::new(),
            active_traces: Vec::new(),
        },
    );
    cache.flush();

    let loaded = cache
        .load_transcript(task_id)
        .expect("cached transcript must load");
    assert_eq!(loaded.through, 42);
    assert!(loaded.working);
    assert_eq!(loaded.lines.len(), 1);
    assert_eq!(loaded.lines[0].text, "Cached reply");

    // Different owner at the same directory cannot read another owner's cache.
    let other = ChatCache::at_dir(dir.clone(), "different-owner".to_owned());
    assert!(other.load_transcript(task_id).is_none());

    // Oversized write (>16 MiB) must not clobber the last readable snapshot.
    cache.save_transcript(
        task_id,
        TranscriptSnapshot {
            through: 50,
            lines: vec![Line {
                speaker: Speaker::Agent,
                text: "x".repeat(17 * 1024 * 1024),
                failed: false,
                at_ms: None,
                attachments: Vec::new(),
                trace: Vec::new(),
                library_updates: Vec::new(),
            }],
            working: false,
            active_command: None,
            latest_command: None,
            terminated: Vec::new(),
            request_lines: Vec::new(),
            pending_sends: Vec::new(),
            active_traces: Vec::new(),
        },
    );
    cache.flush();
    assert_eq!(
        cache.load_transcript(task_id).map(|t| t.through),
        Some(42),
        "oversized snapshot must preserve the last readable cache file"
    );

    // Corrupt JSON is ignored cleanly.
    let file = dir.join("tasks").join(format!("{task_id}.json"));
    fs::write(&file, b"{not valid json").expect("corrupt cache file");
    assert!(cache.load_transcript(task_id).is_none());

    // Forgetting a single task deletes only that task.
    cache.forget_task(task_id);
    cache.flush();
    assert!(!file.exists());

    // Empty roster is ignored; forget_all wipes the directory.
    cache.save_roster(RosterSnapshot {
        agents: Vec::new(),
        main: None,
        purposes: HashMap::new(),
        looks: HashMap::new(),
    });
    cache.flush();
    assert!(cache.load_roster().is_none());

    cache.forget_all();
    assert!(!dir.exists());

    // Writes queued after forget_all() (sign-out) must never resurrect deleted cache files.
    cache.save_transcript(
        task_id,
        TranscriptSnapshot {
            through: 99,
            lines: Vec::new(),
            working: false,
            active_command: None,
            latest_command: None,
            terminated: Vec::new(),
            request_lines: Vec::new(),
            pending_sends: Vec::new(),
            active_traces: Vec::new(),
        },
    );
    cache.flush();
    assert!(!dir.exists());
}

#[cfg(unix)]
#[test]
fn refuses_symlinks_and_sets_private_permissions() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    let dir = temp_cache_dir("perms");
    let owner = "owner-perms".to_owned();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    let cache = ChatCache::at_dir(dir.clone(), owner);
    cache.save_transcript(
        task_id,
        TranscriptSnapshot {
            through: 7,
            lines: Vec::new(),
            working: false,
            active_command: None,
            latest_command: None,
            terminated: Vec::new(),
            request_lines: Vec::new(),
            pending_sends: Vec::new(),
            active_traces: Vec::new(),
        },
    );
    cache.flush();

    let dir_mode = fs::symlink_metadata(&dir)
        .expect("stat root dir")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700);
    let tasks_mode = fs::symlink_metadata(dir.join("tasks"))
        .expect("stat tasks dir")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(tasks_mode, 0o700);

    let file = dir.join("tasks").join(format!("{task_id}.json"));
    let mode = fs::symlink_metadata(&file)
        .expect("stat cache file")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);

    // Replacing with a symlink must be refused on read.
    let outside = temp_cache_dir("outside").join("secret.json");
    fs::write(&outside, fs::read(&file).expect("read cached")).expect("write outside");
    fs::remove_file(&file).expect("remove regular file");
    symlink(&outside, &file).expect("create symlink");
    assert!(cache.load_transcript(task_id).is_none());

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(outside.parent().expect("parent"));
}
