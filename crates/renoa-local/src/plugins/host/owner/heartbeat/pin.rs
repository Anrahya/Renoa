//! Durable per-run freeze file for an in-flight receipted heartbeat.
//!
//! Written atomically before the kernel admits `run_id` into its target
//! session, and removed once the run settles. This guarantees that both crash
//! recovery (`close_stale`) and scheduler retries replay or cancel the exact
//! `(session_id, principal, prompt)` that was admitted, avoiding
//! `CommandConflict`, `RuntimeMismatch`, and orphaned unfinished operations.

use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};

use jiff::civil::DateTime;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::plugins::PluginError;

const DIR: &str = "heartbeat-inflight";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct FrozenHeartbeat {
    pub(super) run_id: Uuid,
    pub(super) session_id: Uuid,
    pub(super) workspace: PathBuf,
    pub(super) principal: Option<Uuid>,
    pub(super) prompt: String,
    pub(super) local_now: String,
    pub(super) quiet_session_ids: Vec<String>,
    pub(super) quiet_timed: Vec<(String, String)>,
    #[serde(default)]
    pub(super) now_ms: i64,
    #[serde(default)]
    pub(super) expired_session_ids: Vec<String>,
    #[serde(default)]
    pub(super) observed_session_ids: Vec<String>,
    #[serde(default)]
    pub(super) selected_session_ids: Vec<String>,
    /// Set once `close_stale` has settled this pin in the kernel, so later
    /// owner turns do not re-replay it while waiting for the scheduler to
    /// finalize the automation run.
    #[serde(default)]
    pub(super) closed: bool,
}

impl FrozenHeartbeat {
    pub(super) fn parsed_local_now(&self) -> Result<DateTime, PluginError> {
        self.local_now
            .parse::<DateTime>()
            .map_err(|error| PluginError::Invalid(format!("frozen heartbeat time: {error}")))
    }

    pub(super) fn parsed_quiet_timed(&self) -> Result<Vec<(String, DateTime)>, PluginError> {
        self.quiet_timed
            .iter()
            .map(|(id, due)| {
                let due = due.parse::<DateTime>().map_err(|error| {
                    PluginError::Invalid(format!("frozen quiet nudge time: {error}"))
                })?;
                Ok((id.clone(), due))
            })
            .collect()
    }
}

fn dir(data_directory: &Path) -> PathBuf {
    data_directory.join("state").join(DIR)
}

fn path_for(data_directory: &Path, run_id: Uuid) -> PathBuf {
    dir(data_directory).join(format!("{run_id}.json"))
}

/// Atomically writes `pin` before kernel admission, syncing both the file and
/// its containing directories so power loss cannot strand an admitted command.
pub(super) fn freeze(data_directory: &Path, pin: &FrozenHeartbeat) -> Result<(), PluginError> {
    let directory = dir(data_directory);
    let created = !directory.exists();
    fs::create_dir_all(&directory).map_err(|source| PluginError::Io {
        action: "create",
        path: directory.clone(),
        source,
    })?;
    let target = path_for(data_directory, pin.run_id);
    let staged = directory.join(format!("{}.json.staged", pin.run_id));
    let bytes = serde_json::to_vec(pin)
        .map_err(|error| PluginError::Invalid(format!("encode heartbeat pin: {error}")))?;
    let mut file = fs::File::create(&staged).map_err(|source| PluginError::Io {
        action: "create",
        path: staged.clone(),
        source,
    })?;
    file.write_all(&bytes).map_err(|source| PluginError::Io {
        action: "write",
        path: staged.clone(),
        source,
    })?;
    file.sync_all().map_err(|source| PluginError::Io {
        action: "sync",
        path: staged.clone(),
        source,
    })?;
    fs::rename(&staged, &target).map_err(|source| PluginError::Io {
        action: "rename",
        path: target,
        source,
    })?;
    sync_dir(&directory)?;
    if created && let Some(parent) = directory.parent() {
        sync_dir(parent)?;
    }
    Ok(())
}

fn sync_dir(path: &Path) -> Result<(), PluginError> {
    let handle = fs::File::open(path).map_err(|source| PluginError::Io {
        action: "open",
        path: path.to_path_buf(),
        source,
    })?;
    handle.sync_all().map_err(|source| PluginError::Io {
        action: "sync",
        path: path.to_path_buf(),
        source,
    })
}

/// Reads the frozen heartbeat pin for `run_id`, if one exists.
pub(super) fn load(
    data_directory: &Path,
    run_id: Uuid,
) -> Result<Option<FrozenHeartbeat>, PluginError> {
    let path = path_for(data_directory, run_id);
    match fs::read(&path) {
        Ok(bytes) => {
            let pin = serde_json::from_slice(&bytes)
                .map_err(|error| PluginError::Invalid(format!("corrupt heartbeat pin: {error}")))?;
            Ok(Some(pin))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(PluginError::Io {
            action: "read",
            path,
            source,
        }),
    }
}

/// Lists all frozen in-flight heartbeats targeting `session_id`.
pub(super) fn for_session(
    data_directory: &Path,
    session_id: Uuid,
) -> Result<Vec<FrozenHeartbeat>, PluginError> {
    let directory = dir(data_directory);
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(PluginError::Io {
                action: "read",
                path: directory,
                source,
            });
        }
    };
    let mut matched = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| PluginError::Io {
            action: "read",
            path: directory.clone(),
            source,
        })?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if let Ok(pin) = serde_json::from_slice::<FrozenHeartbeat>(&bytes)
            && pin.session_id == session_id
        {
            matched.push(pin);
        }
    }
    Ok(matched)
}

/// Removes the frozen pin for `run_id` once the scheduler has committed its
/// outcome; idempotent if absent.
pub(crate) fn remove(data_directory: &Path, run_id: Uuid) {
    let path = path_for(data_directory, run_id);
    if let Err(error) = fs::remove_file(&path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        renoa_telemetry::event(
            "renoa.host",
            "warn",
            "heartbeat_pin_unremoved",
            &serde_json::json!({ "run_id": run_id, "error": error.to_string() }),
        );
    }
}
