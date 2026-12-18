//! Per-Host shared app concurrency locks, active proxy stream tracking, and
//! debounced non-blocking `last_active_ms` persistence.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex as StdMutex},
    time::Duration,
};

use tokio::sync::Mutex as AsyncMutex;

use super::{launch::now_ms, store::update_last_active};

const MAX_ACTIVITY_DEBOUNCE: Duration = Duration::from_secs(30);

/// Keeps an app marked busy while an HTTP response or WebSocket stream is open
/// so idle sweeping and capacity eviction do not interrupt active transfers.
///
/// Dropping the guard updates in-memory activity immediately and schedules at
/// most one coalesced background SQLite flush per debounce window, never
/// running blocking SQLite I/O on the dropping thread.
#[derive(Debug)]
pub struct AppStreamGuard {
    name: String,
    database: PathBuf,
    debounce_ms: i64,
    shared: Arc<SharedAppState>,
}

impl Drop for AppStreamGuard {
    fn drop(&mut self) {
        {
            let mut guard = self
                .shared
                .active_streams
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(count) = guard.get_mut(&self.name) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    guard.remove(&self.name);
                }
            }
        }
        if let Ok(now) = now_ms() {
            self.shared
                .record_activity(&self.database, &self.name, now, self.debounce_ms);
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct AppActivity {
    /// Logical running-lifecycle generation; incremented by `clear_activity` so
    /// a flush started before stop/remove never stamps `flushed_ms` onto a
    /// subsequent lifecycle.
    generation: u64,
    /// Latest in-memory activity timestamp for the current running lifecycle.
    seen_ms: Option<i64>,
    /// Latest timestamp persisted to SQLite for the current running lifecycle.
    flushed_ms: Option<i64>,
    /// Monotonic token of the single allowed in-flight `spawn_blocking` flush
    /// for this app, preserved across `clear_activity` until that task exits.
    in_flight_token: Option<u64>,
}

#[derive(Debug, Default)]
struct ActivityTable {
    next_token: u64,
    apps: HashMap<String, AppActivity>,
}

#[derive(Debug, Default)]
pub(super) struct SharedAppState {
    locks: StdMutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    active_streams: StdMutex<HashMap<String, usize>>,
    activity: StdMutex<ActivityTable>,
}

/// Per-app locks, open-stream counts, and debounced activity timestamps for
/// each Host database. The agent tool, the control API, and the gateway each
/// hold their own `Apps`; sharing this state makes them serialize on one app
/// and observe each other's streams and recent activity.
static SHARED_STATE: LazyLock<StdMutex<HashMap<PathBuf, Arc<SharedAppState>>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

pub(super) fn shared_for_database(database: &Path) -> Arc<SharedAppState> {
    let key = std::fs::canonicalize(database).unwrap_or_else(|_| database.to_path_buf());
    Arc::clone(
        SHARED_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(key)
            .or_default(),
    )
}

pub(super) fn debounce_window_ms(idle_timeout: Duration) -> i64 {
    let window = (idle_timeout / 4).min(MAX_ACTIVITY_DEBOUNCE);
    i64::try_from(window.as_millis()).unwrap_or(i64::MAX)
}

impl SharedAppState {
    pub(super) fn acquire_stream(
        self: &Arc<Self>,
        database: PathBuf,
        name: &str,
        debounce_ms: i64,
    ) -> AppStreamGuard {
        {
            let mut guard = self
                .active_streams
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = guard.entry(name.to_owned()).or_insert(0);
            *entry = entry.saturating_add(1);
        }
        AppStreamGuard {
            name: name.to_owned(),
            database,
            debounce_ms,
            shared: Arc::clone(self),
        }
    }

    pub(super) fn active_stream_count(&self, name: &str) -> usize {
        self.active_streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(name)
            .copied()
            .unwrap_or(0)
    }

    pub(super) fn lock_for(&self, name: &str) -> Arc<AsyncMutex<()>> {
        let mut map = self
            .locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.retain(|k, v| k == name || Arc::strong_count(v) > 1);
        Arc::clone(
            map.entry(name.to_owned())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    pub(super) fn last_seen_ms(&self, name: &str) -> Option<i64> {
        self.activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .apps
            .get(name)
            .and_then(|entry| entry.seen_ms)
    }

    pub(super) fn mark_persisted(&self, name: &str, now: i64) {
        let mut table = self
            .activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = table.apps.entry(name.to_owned()).or_default();
        entry.seen_ms = Some(entry.seen_ms.map_or(now, |prev| prev.max(now)));
        entry.flushed_ms = Some(entry.flushed_ms.map_or(now, |prev| prev.max(now)));
    }

    pub(super) fn clear_activity(&self, name: &str) {
        let mut table = self
            .activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = table.apps.get_mut(name) else {
            return;
        };
        if entry.in_flight_token.is_none() {
            table.apps.remove(name);
            return;
        }
        // Keep `in_flight_token` until the running flush task exits so a quick
        // restart cannot launch a second concurrent flush for the same app.
        entry.generation = entry.generation.wrapping_add(1);
        entry.seen_ms = None;
        entry.flushed_ms = None;
    }

    /// Records `now` in memory and, when `debounce_ms` has elapsed since the
    /// last flushed timestamp and no flush for `name` is already in flight,
    /// schedules one background `spawn_blocking` SQLite write.
    pub(super) fn record_activity(
        self: &Arc<Self>,
        database: &Path,
        name: &str,
        now: i64,
        debounce_ms: i64,
    ) {
        let flush = {
            let mut table = self
                .activity
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let next_token = table.next_token.wrapping_add(1);
            let entry = table.apps.entry(name.to_owned()).or_default();
            let seen = entry.seen_ms.map_or(now, |prev| prev.max(now));
            entry.seen_ms = Some(seen);
            let elapsed_due = entry
                .flushed_ms
                .is_none_or(|flushed| seen.saturating_sub(flushed) >= debounce_ms);
            if entry.in_flight_token.is_none()
                && elapsed_due
                && let Ok(handle) = tokio::runtime::Handle::try_current()
            {
                let generation = entry.generation;
                entry.in_flight_token = Some(next_token);
                table.next_token = next_token;
                Some((handle, seen, next_token, generation))
            } else {
                None
            }
        };
        let Some((handle, target_ms, token, generation)) = flush else {
            return;
        };
        let db = database.to_path_buf();
        let app_name = name.to_owned();
        // Construct the reset guard before spawning so `in_flight_token` clears
        // even if runtime shutdown drops the closure before it runs.
        let mut guard = FlushReset {
            shared: Arc::clone(self),
            name: app_name.clone(),
            token,
            generation,
            flushed_ms: None,
        };
        // Bounded to at most one in-flight flush task per app by `in_flight_token`.
        drop(handle.spawn_blocking(move || {
            if update_last_active(&db, &app_name, target_ms).is_ok() {
                guard.mark_flushed(target_ms);
            }
        }));
    }

    #[cfg(test)]
    pub(super) fn flush_in_flight(&self, name: &str) -> bool {
        self.activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .apps
            .get(name)
            .is_some_and(|entry| entry.in_flight_token.is_some())
    }
}

struct FlushReset {
    shared: Arc<SharedAppState>,
    name: String,
    token: u64,
    generation: u64,
    flushed_ms: Option<i64>,
}

impl FlushReset {
    const fn mark_flushed(&mut self, target_ms: i64) {
        self.flushed_ms = Some(target_ms);
    }
}

impl Drop for FlushReset {
    fn drop(&mut self) {
        let mut table = self
            .shared
            .activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let remove = if let Some(entry) = table.apps.get_mut(&self.name)
            && entry.in_flight_token == Some(self.token)
        {
            entry.in_flight_token = None;
            if entry.generation == self.generation
                && let Some(flushed) = self.flushed_ms
            {
                entry.flushed_ms = Some(entry.flushed_ms.map_or(flushed, |prev| prev.max(flushed)));
            }
            entry.seen_ms.is_none()
        } else {
            false
        };
        if remove {
            table.apps.remove(&self.name);
        }
    }
}
