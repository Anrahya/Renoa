//! `renoa.memory`: one Mnem notebook per person, shared by every agent that
//! talks to them.
//!
//! The notebook of a principal lives at `<data directory>/users/<principal
//! id>/mnem/`, beside their `USER.md`. Agents write and read it through the
//! `memory_note`, `memory_recall`, `memory_zoom` and `memory_nudge` tools, and the person's
//! `MIND.md` enters the system prompt through the session-context point. A
//! turn with no person, a guest's or an unidentified speaker's, gets neither.
//!
//! Mnem is synchronous and takes file locks, so every call here blocks and
//! runs off the async executor. It never reads the clock: the Host passes the
//! wall time in the notebook's zone, which [`context`] owns with what the
//! plugin adds to the two context points.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use jiff::{Timestamp, civil::DateTime, tz::TimeZone};
use mnem::memory::{AUTHOR_MAX, Entry, Memory, MemoryError, MindView, NoteOutcome, NoteView};
use mnem::span::Span;
use renoa_agent::ToolError;
use renoa_kernel::AgentId;
use uuid::Uuid;

use crate::documents::{existing_person_directory, prepare_person_directory, profile_error};

mod context;
#[cfg(test)]
pub(crate) mod fixtures;
pub(crate) mod jobs;
pub(crate) mod nightly;
pub(crate) mod note_pass;
pub(crate) mod nudge_budget;
pub(crate) mod pass;
pub(crate) mod reminders;
pub(crate) mod sessions;
mod tools;

pub(crate) use context::{
    SESSION_BLOCK_MAX, message_entry, next_session_entry, notebook_zone, session_block,
};
pub(crate) use tools::{MemoryTurn, NUDGE_DETAIL_KIND, bindings};

pub(crate) const PLUGIN_ID: &str = "renoa.memory";
pub(crate) const DESCRIPTION: &str = "Keep notes about the person you are talking to in a notebook every agent that talks to them shares, read them back, and see what they add up to (MIND.md) in the system prompt.";
pub(crate) const NOTE: &str = "memory_note";
pub(crate) const RECALL: &str = "memory_recall";
pub(crate) const ZOOM: &str = "memory_zoom";
pub(crate) const NUDGE: &str = "memory_nudge";

const NOTEBOOK_DIRECTORY: &str = "mnem";
const FALLBACK_AUTHOR_PREFIX: &str = "agent-";

/// The `[by <author>]` name an agent's notes carry: its name without brackets
/// or control characters, trimmed, and cut on a character boundary to Mnem's
/// limit; an agent whose name leaves nothing signs with a short form of its id.
pub(crate) fn author(name: &str, agent: AgentId) -> String {
    let kept: String = name
        .chars()
        .filter(|character| !matches!(character, '[' | ']') && !character.is_control())
        .collect();
    let mut author = kept.trim();
    if author.len() > AUTHOR_MAX {
        author = author[..author.floor_char_boundary(AUTHOR_MAX)].trim_end();
    }
    if author.is_empty() {
        let id = agent.to_string();
        let short: String = id.chars().filter(char::is_ascii_hexdigit).take(8).collect();
        return format!("{FALLBACK_AUTHOR_PREFIX}{short}");
    }
    author.to_owned()
}

/// The local wall time Mnem dates a note with: `at` in `zone`.
pub(crate) fn local_time(zone: &TimeZone, at: Timestamp) -> DateTime {
    at.to_zoned(zone.clone()).datetime()
}

/// Writes one note in the notebook of `principal`, creating the notebook with
/// its first note. Mnem checks a first note before it creates anything, but
/// the person's private directory must exist first, so one this call creates
/// is withdrawn when the note is refused.
fn note(
    data_directory: &Path,
    principal: Uuid,
    author: &str,
    text: &str,
    now: DateTime,
) -> Result<NoteOutcome, ToolError> {
    let prepared = prepare_person_directory(data_directory, principal)
        .map_err(|error| profile_error(&error))?;
    let person = prepared.directory();
    notebook_in(person)?;
    #[cfg(test)]
    tests::BEFORE_WRITE.with_borrow_mut(|hook| hook.take().map(|hook| hook()));
    let written = Memory::create_with_note(&person.join(NOTEBOOK_DIRECTORY), author, text, now);
    let (_, outcome) = match written {
        Ok(written) => written,
        Err(error) => {
            prepared.withdraw();
            return Err(tool_error(error, true));
        }
    };
    #[cfg(test)]
    tests::AFTER_WRITE.with_borrow_mut(|hook| hook.take().map(|hook| hook()));
    // The notebook, the person's directory and `users/` may be new entries,
    // from this note or from an earlier one whose syncs never finished, so
    // every note makes all three durable before it is acknowledged.
    for directory in person.ancestors().take(3) {
        sync_directory(directory)?;
    }
    // Restrict again: another call's refused first note may have withdrawn the
    // directory while Mnem re-created it with default modes for this one.
    prepare_person_directory(data_directory, principal).map_err(|error| {
        kept_note_error("this person's directory could not be kept private", error)
    })?;
    Ok(outcome)
}

/// A failure after Mnem kept the note: retrying it could write it twice.
fn kept_note_error(what: &str, error: impl std::fmt::Display) -> ToolError {
    ToolError::io(
        format!("the note was written, but {what} ({error}); recall it before noting it again"),
        true,
    )
}

/// The latest `limit` notes matching `pattern`; none when the person has no
/// notebook, which is not created.
fn recall(
    data_directory: &Path,
    principal: Uuid,
    pattern: &str,
    limit: usize,
) -> Result<Vec<NoteView>, ToolError> {
    let Some(memory) = read_only(data_directory, principal)? else {
        return Ok(Vec::new());
    };
    memory
        .recall(pattern, limit)
        .map_err(|error| tool_error(error, false))
}

/// The halves of `block`; none when the person has no notebook, which is not
/// created.
fn zoom(data_directory: &Path, principal: Uuid, block: Span) -> Result<Vec<Entry>, ToolError> {
    let Some(memory) = read_only(data_directory, principal)? else {
        return Ok(Vec::new());
    };
    memory.zoom(block).map_err(|error| tool_error(error, false))
}

/// Records a live `next_session` nudge `id` as handled/dismissed in the
/// person's notebook at `now`, returning `true` when freshly recorded and
/// `false` on an idempotent replay of an already-recorded untimed nudge.
/// Refuses unknown or timed reminder ids so `memory_nudge` can never pollute
/// `fired.log` or silently cancel timed `[at ...]` reminders.
fn dismiss_nudge(
    data_directory: &Path,
    principal: Uuid,
    id: &str,
    now: DateTime,
) -> Result<bool, ToolError> {
    let Some(memory) = for_jobs(data_directory, principal)? else {
        return Err(ToolError::invalid_input(format!(
            "no live next-session nudge has id `{id}` (this person has no notebook yet)"
        )));
    };
    let live = memory
        .agenda(now)
        .map_err(|error| tool_error(error, false))?
        .next_session
        .iter()
        .any(|item| item.id == id);
    if live {
        memory
            .record_fired(id, None, now)
            .map_err(|error| tool_error(error, false))?;
        return Ok(true);
    }
    let already = mnem::fired::read(memory.dir())
        .map_err(|error| ToolError::io(format!("could not read fired ledger: {error}"), false))?
        .iter()
        .any(|entry| entry.id == id && entry.due.is_none());
    if already {
        return Ok(false);
    }
    Err(ToolError::invalid_input(format!(
        "no live next-session nudge has id `{id}`; pass an exact next-session nudge id from MIND.md"
    )))
}

/// The person's `MIND.md`, when they have a notebook and Mnem's Dream wrote
/// one. Nothing is created. Mnem refuses a file over `mnem::mind::FILE_MAX`
/// without reading it whole.
pub(crate) fn mind(data_directory: &Path, principal: Uuid) -> Result<Option<MindView>, String> {
    let Some(memory) = read_only(data_directory, principal).map_err(|error| error.to_string())?
    else {
        return Ok(None);
    };
    memory.mind().map_err(|error| error.to_string())
}

/// The newest `limit` notes in the person's notebook, oldest first, and how
/// many it holds; none when they have no notebook, which is not created.
pub(crate) fn newest(
    data_directory: &Path,
    principal: Uuid,
    limit: usize,
) -> Result<(Vec<NoteView>, u64), String> {
    let Some(memory) = read_only(data_directory, principal).map_err(|error| error.to_string())?
    else {
        return Ok((Vec::new(), 0));
    };
    // Every note's `#<id> <day> <text>` line has a character for `.` to match.
    let notes = memory
        .recall(".", limit)
        .map_err(|error| error.to_string())?;
    let total = memory.len().map_err(|error| error.to_string())?;
    Ok((notes, total))
}

/// When the reminder `text` asks for is due, `YYYY-MM-DDTHH:MM` in the
/// person's zone, as Mnem reads its `[at …]` tag.
pub(crate) fn due(text: &str) -> Option<String> {
    mnem::tags::parse_lenient(text)
        .reminder
        .map(|reminder| reminder.at.strftime("%Y-%m-%dT%H:%M").to_string())
}

/// `text` without the tags Mnem reads in it, for a person to read; the day a
/// note dates and the time it is due travel beside it. Mnem's own parser
/// decides what a tag is: a bracket it reads nothing from, such as "[on the
/// bus]", stays.
pub(crate) fn readable(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after_open)) = rest.split_once('[') {
        kept.push_str(before);
        match after_open.split_once(']') {
            Some((inside, after_close)) if !inside.contains('[') && is_tag(inside) => {
                rest = after_close;
            }
            _ => {
                kept.push('[');
                rest = after_open;
            }
        }
    }
    kept.push_str(rest);
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_tag(inside: &str) -> bool {
    let tags = mnem::tags::parse_lenient(&format!("[{inside}]"));
    tags.happened.is_some() || !tags.updates.is_empty() || tags.reminder.is_some()
}

/// The person's notebook opened for reading, which creates nothing; `None`
/// when they have none.
fn read_only(data_directory: &Path, principal: Uuid) -> Result<Option<Memory>, ToolError> {
    existing(data_directory, principal, Memory::open_read_only)
}

/// Read-only notebook access for sibling Host plugins (e.g. `renoa.owner`
/// heartbeat). Creates nothing; `None` when the person has no notebook.
pub(crate) fn read_only_for_host(
    data_directory: &Path,
    principal: Uuid,
) -> Result<Option<Memory>, ToolError> {
    read_only(data_directory, principal)
}

/// The person's notebook opened for its compaction and Dream jobs, which
/// creates nothing; `None` when they have none.
pub(crate) fn for_jobs(
    data_directory: &Path,
    principal: Uuid,
) -> Result<Option<Memory>, ToolError> {
    existing(data_directory, principal, Memory::open)
}

fn existing(
    data_directory: &Path,
    principal: Uuid,
    open: fn(&Path) -> Result<Memory, MemoryError>,
) -> Result<Option<Memory>, ToolError> {
    let Some(person) = existing_person_directory(data_directory, principal)
        .map_err(|error| profile_error(&error))?
    else {
        return Ok(None);
    };
    let Some(notebook) = notebook_in(&person)? else {
        return Ok(None);
    };
    match open(&notebook) {
        Ok(memory) => Ok(Some(memory)),
        // A directory without a log is not a notebook yet.
        Err(MemoryError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(tool_error(error, false)),
    }
}

/// The notebook directory in `person`, if it exists. A link or another file
/// in its place is refused, never followed.
fn notebook_in(person: &Path) -> Result<Option<PathBuf>, ToolError> {
    let notebook = person.join(NOTEBOOK_DIRECTORY);
    match fs::symlink_metadata(&notebook) {
        Ok(metadata) if metadata.is_dir() => Ok(Some(notebook)),
        Ok(_) => Err(ToolError::invalid_input(
            "this person's notebook is not a plain directory; the Host owner must repair it",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ToolError::io(
            format!("this person's notebook could not be inspected: {error}"),
            false,
        )),
    }
}

/// Makes the entries in `directory` durable.
fn sync_directory(directory: &Path) -> Result<(), ToolError> {
    #[cfg(test)]
    tests::SYNCED.with_borrow_mut(|synced| synced.push(directory.to_path_buf()));
    let synced = fs::File::open(directory).and_then(|handle| handle.sync_all());
    #[cfg(test)]
    let synced = synced.and_then(|()| tests::sync_fault(directory));
    synced.map_err(|error| kept_note_error("its notebook could not be made durable", error))
}

/// Mnem's error as the agent sees it. Invalid input carries Mnem's own advice
/// on the correct call; storage details stay out of the model's view.
fn tool_error(error: MemoryError, writing: bool) -> ToolError {
    match error {
        MemoryError::Invalid { message } => ToolError::invalid_input(message),
        MemoryError::Conflict { message } => ToolError::conflict(message),
        // Nothing was changed, and the same call can succeed later.
        MemoryError::Busy { message } => ToolError::unavailable(message),
        MemoryError::Corrupt { .. } => ToolError::internal(
            "this person's notebook cannot be read as Mnem wrote it; the Host owner must repair it",
        ),
        MemoryError::Io { source, .. } => ToolError::io(
            format!("this person's notebook could not be read or written: {source}"),
            writing,
        ),
    }
}

#[cfg(test)]
mod tests;
