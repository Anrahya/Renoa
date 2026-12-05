//! Device-local, owner-scoped disk cache for the desktop app's roster and
//! projected chat transcripts + RCP cursors.
//!
//! The Host/coordinator remains the sole source of truth: every file here is a
//! disposable projection stored with owner-only (`0700`/`0600`) permissions,
//! written atomically on a dedicated background thread, verified against the
//! active `(origin, device_id)` owner, and wiped completely on sign-out.

use std::{
    collections::HashMap,
    fmt::Write as _,
    fs::{self, DirBuilder, OpenOptions},
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use renoa_protocol::CommandId;
use renoa_rcp_wire::{DeviceId, TargetSummary, TaskId};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    chat::{Line, WorkStep},
    face::Look,
};

const CACHE_VERSION: u32 = 2;
const MAX_CACHE_FILE_BYTES: u64 = 16 * 1024 * 1024;
const COALESCE_DELAY: Duration = Duration::from_millis(350);

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Cached agent roster and metadata shown before the first live roster check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RosterSnapshot {
    pub(crate) agents: Vec<TargetSummary>,
    pub(crate) main: Option<Uuid>,
    pub(crate) purposes: HashMap<TaskId, String>,
    pub(crate) looks: HashMap<TaskId, Look>,
}

/// Cached durable projection of one chat task plus its last applied sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TranscriptSnapshot {
    pub(crate) through: u64,
    pub(crate) lines: Vec<Line>,
    #[serde(default)]
    pub(crate) working: bool,
    pub(crate) active_command: Option<CommandId>,
    pub(crate) latest_command: Option<CommandId>,
    pub(crate) terminated: Vec<CommandId>,
    pub(crate) request_lines: Vec<(CommandId, usize)>,
    pub(crate) pending_sends: Vec<(CommandId, String, String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) active_traces: Vec<(CommandId, Vec<WorkStep>)>,
}

#[derive(Serialize, Deserialize)]
struct RosterFile {
    version: u32,
    owner: String,
    roster: RosterSnapshot,
}

#[derive(Serialize, Deserialize)]
struct TranscriptFile {
    version: u32,
    owner: String,
    task_id: TaskId,
    transcript: TranscriptSnapshot,
}

enum CacheOp {
    SaveRoster(RosterSnapshot),
    SaveTranscript(TaskId, TranscriptSnapshot),
    ForgetTask(TaskId),
    ForgetAll(mpsc::SyncSender<()>),
    Flush(mpsc::SyncSender<()>),
}

struct WriterHandle {
    tx: Option<mpsc::Sender<CacheOp>>,
    join: Option<JoinHandle<()>>,
}

impl Drop for WriterHandle {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Handle to one account's private local cache directory.
#[derive(Clone)]
pub(crate) struct ChatCache {
    root: PathBuf,
    owner: String,
    writer: Arc<Mutex<WriterHandle>>,
}

impl ChatCache {
    /// Opens the OS cache directory scoped to `(origin, device_id)`.
    /// Disabled under `#[cfg(test)]` unless explicitly opened via [`Self::at_dir`].
    pub(crate) fn open(origin: &str, device_id: DeviceId) -> Option<Self> {
        if cfg!(test) {
            return None;
        }
        let base = cache_root()?;
        let owner = owner_tag(origin, device_id);
        let root = base.join("v1").join(&owner);
        Some(Self::at_dir(root, owner))
    }

    /// Opens a cache at an explicit directory (used by [`Self::open`] and tests).
    pub(crate) fn at_dir(root: PathBuf, owner: String) -> Self {
        let (tx, rx) = mpsc::channel();
        let worker_root = root.clone();
        let worker_owner = owner.clone();
        let join = thread::Builder::new()
            .name("renoa-cache".to_owned())
            .spawn(move || writer_loop(&worker_root, &worker_owner, rx))
            .ok();
        Self {
            root,
            owner,
            writer: Arc::new(Mutex::new(WriterHandle { tx: Some(tx), join })),
        }
    }

    /// Loads the cached roster for this owner, or `None` if absent, invalid, or unsafe.
    pub(crate) fn load_roster(&self) -> Option<RosterSnapshot> {
        let bytes = read_private_file(&self.root.join("roster.json"))?;
        let parsed: RosterFile = serde_json::from_slice(&bytes).ok()?;
        (parsed.version == CACHE_VERSION
            && parsed.owner == self.owner
            && !parsed.roster.agents.is_empty())
        .then_some(parsed.roster)
    }

    /// Loads one chat's cached transcript + cursor, or `None` if absent/invalid.
    pub(crate) fn load_transcript(&self, task_id: TaskId) -> Option<TranscriptSnapshot> {
        let path = task_path(&self.root, task_id);
        let bytes = read_private_file(&path)?;
        let parsed: TranscriptFile = serde_json::from_slice(&bytes).ok()?;
        (parsed.version == CACHE_VERSION && parsed.owner == self.owner && parsed.task_id == task_id)
            .then_some(parsed.transcript)
    }

    /// Schedules an atomic roster save on the background writer thread.
    pub(crate) fn save_roster(&self, snapshot: RosterSnapshot) {
        if snapshot.agents.is_empty() {
            return;
        }
        self.send(CacheOp::SaveRoster(snapshot));
    }

    /// Schedules a coalesced atomic transcript save on the background writer thread.
    pub(crate) fn save_transcript(&self, task_id: TaskId, snapshot: TranscriptSnapshot) {
        self.send(CacheOp::SaveTranscript(task_id, snapshot));
    }

    /// Deletes one task's cached snapshot (e.g. after coordinator rejects a stale cursor).
    pub(crate) fn forget_task(&self, task_id: TaskId) {
        self.send(CacheOp::ForgetTask(task_id));
    }

    /// Wipes every cached file for this account (e.g. on sign-out), waits for completion,
    /// and terminates the background writer thread immediately.
    pub(crate) fn forget_all(&self) {
        let (tx, rx) = mpsc::sync_channel(1);
        self.send(CacheOp::ForgetAll(tx));
        let _ = rx.recv();
        if let Ok(mut guard) = self.writer.lock() {
            guard.tx.take();
            if let Some(join) = guard.join.take() {
                let _ = join.join();
            }
        }
    }

    /// Waits until all queued cache operations have been written to disk.
    pub(crate) fn flush(&self) {
        let (tx, rx) = mpsc::sync_channel(1);
        self.send(CacheOp::Flush(tx));
        let _ = rx.recv();
    }

    fn send(&self, op: CacheOp) {
        if let Ok(guard) = self.writer.lock()
            && let Some(tx) = &guard.tx
        {
            let _ = tx.send(op);
        }
    }
}

fn writer_loop(root: &Path, owner: &str, rx: mpsc::Receiver<CacheOp>) {
    let mut dirty_roster: Option<RosterSnapshot> = None;
    let mut dirty_tasks: HashMap<TaskId, TranscriptSnapshot> = HashMap::new();

    loop {
        let has_dirty = dirty_roster.is_some() || !dirty_tasks.is_empty();
        let next = if has_dirty {
            match rx.recv_timeout(COALESCE_DELAY) {
                Ok(op) => Some(op),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    flush_dirty(root, owner, &mut dirty_roster, &mut dirty_tasks);
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => None,
            }
        } else {
            rx.recv().ok()
        };

        let Some(op) = next else {
            flush_dirty(root, owner, &mut dirty_roster, &mut dirty_tasks);
            return;
        };

        match op {
            CacheOp::SaveRoster(snapshot) => {
                dirty_roster = Some(snapshot);
            }
            CacheOp::SaveTranscript(task_id, snapshot) => {
                dirty_tasks.insert(task_id, snapshot);
            }
            CacheOp::ForgetTask(task_id) => {
                dirty_tasks.remove(&task_id);
                remove_private_task_file(root, task_id);
            }
            CacheOp::ForgetAll(ack) => {
                remove_cache_dir(root);
                let _ = ack.send(());
                return;
            }
            CacheOp::Flush(ack) => {
                flush_dirty(root, owner, &mut dirty_roster, &mut dirty_tasks);
                let _ = ack.send(());
            }
        }
    }
}

fn flush_dirty(
    root: &Path,
    owner: &str,
    dirty_roster: &mut Option<RosterSnapshot>,
    dirty_tasks: &mut HashMap<TaskId, TranscriptSnapshot>,
) {
    if let Some(roster) = dirty_roster.take() {
        let file = RosterFile {
            version: CACHE_VERSION,
            owner: owner.to_owned(),
            roster,
        };
        if let Ok(bytes) = serde_json::to_vec(&file) {
            let _ = write_private_file(root, &root.join("roster.json"), &bytes);
        }
    }
    for (task_id, transcript) in dirty_tasks.drain() {
        let file = TranscriptFile {
            version: CACHE_VERSION,
            owner: owner.to_owned(),
            task_id,
            transcript,
        };
        if let Ok(bytes) = serde_json::to_vec(&file) {
            let _ = write_private_file(root, &task_path(root, task_id), &bytes);
        }
    }
}

fn owner_tag(origin: &str, device_id: DeviceId) -> String {
    let mut input = origin.trim_end_matches('/').as_bytes().to_vec();
    input.push(0);
    input.extend_from_slice(device_id.to_string().as_bytes());
    let sum = digest(&SHA256, &input);
    let mut hex = String::with_capacity(sum.as_ref().len() * 2);
    for byte in sum.as_ref() {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn task_path(root: &Path, task_id: TaskId) -> PathBuf {
    root.join("tasks").join(format!("{task_id}.json"))
}

#[cfg(target_os = "macos")]
fn cache_root() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Caches/live.renoa.mac"))
}

#[cfg(not(target_os = "macos"))]
fn cache_root() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
    Some(base.join("live.renoa.mac"))
}

fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "cache directory is not a regular directory",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        return Ok(());
    }
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn read_private_file(path: &Path) -> Option<Vec<u8>> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_CACHE_FILE_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.take(MAX_CACHE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_CACHE_FILE_BYTES).then_some(bytes)
}

fn is_regular_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
}

fn remove_private_task_file(root: &Path, task_id: TaskId) {
    let tasks_dir = root.join("tasks");
    if is_regular_dir(root) && is_regular_dir(&tasks_dir) {
        let _ = fs::remove_file(tasks_dir.join(format!("{task_id}.json")));
    }
}

fn write_private_file(root: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if bytes.len() as u64 > MAX_CACHE_FILE_BYTES {
        return Ok(());
    }
    ensure_private_dir(root)?;
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing parent directory")
    })?;
    ensure_private_dir(parent)?;
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing to overwrite symlink in cache",
        ));
    }
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp.{}.{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("cache"),
        std::process::id(),
        seq
    );
    let tmp_path = parent.join(tmp_name);
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let write_res = (|| -> std::io::Result<()> {
        let mut file = opts.open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

fn remove_cache_dir(root: &Path) {
    if let Ok(meta) = fs::symlink_metadata(root)
        && !meta.file_type().is_symlink()
        && meta.is_dir()
    {
        let _ = fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod tests;
