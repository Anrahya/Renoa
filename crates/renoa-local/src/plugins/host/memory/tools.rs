//! The `renoa.memory` tools: `memory_note`, `memory_recall`, `memory_zoom`,
//! and `memory_nudge`.
//!
//! Each call is bound to the person the turn talks to, chosen the way
//! `agent_documents` chooses whose `USER.md` it edits. A turn with no person
//! is refused before anything is read or created.

use std::{path::PathBuf, sync::Arc};

use jiff::Timestamp;
use mnem::memory::{ENTRY_CHARS, Entry, NoteView};
use mnem::span::Span;
use renoa_agent::{
    BoxFuture, ContentBlock, Tool, ToolCall, ToolError, ToolOutput, ToolSpec, ToolUpdates,
};
use renoa_agent_loop::AgentToolBinding;
use renoa_kernel::EffectRecovery;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{NOTE, NUDGE, RECALL, ZOOM};
use crate::host::catalog;

const BINDING_REVISION: &str = "renoa-memory-v4";
/// The `kind` of the details a written note's result carries, which the
/// model never sees: how a note pass's receipt finds the ids it wrote.
pub(crate) const NOTE_DETAIL_KIND: &str = "renoa.memory.note";
/// The `kind` of the details a handled/dismissed nudge's result carries.
pub(crate) const NUDGE_DETAIL_KIND: &str = "renoa.memory.nudge";
const RECALL_DEFAULT: usize = 20;
const RECALL_MAX: usize = 50;
/// The longest recall pattern, in bytes; Mnem's bound on the compiled regex
/// is a second one.
const PATTERN_MAX: usize = 256;
const NUDGE_ID_MAX: usize = 64;
const NO_PERSON: &str = "No person is identified in this turn, so there is no notebook to read or write. Answer without the memory tools; if they asked you to remember something, tell them you cannot keep notes for them here.";

/// What one turn's memory tools act on.
#[derive(Clone, Debug)]
pub(crate) struct MemoryTurn {
    pub(crate) database: PathBuf,
    pub(crate) data_directory: PathBuf,
    /// The `[by …]` name this agent's notes carry; see [`super::author`].
    pub(crate) author: String,
    /// The person the turn talks to; `None` for a guest or an unidentified
    /// speaker, whose calls are refused.
    pub(crate) principal: Option<Uuid>,
}

#[derive(Clone, Copy)]
enum Kind {
    Note,
    Recall,
    Zoom,
    Nudge,
}

/// The four tool bindings for one turn.
pub(crate) fn bindings(turn: MemoryTurn) -> [AgentToolBinding; 4] {
    let turn = Arc::new(turn);
    [Kind::Note, Kind::Recall, Kind::Zoom, Kind::Nudge].map(|kind| {
        AgentToolBinding::new(
            BINDING_REVISION,
            Arc::new(MemoryTool {
                kind,
                turn: Arc::clone(&turn),
                spec: spec(kind),
            }),
            recovery(kind),
        )
    })
}

/// A replayed note is a second note; recall, zoom, and recording a handled
/// nudge are idempotent. The resident binding keeps this class, and
/// `tool_execute` never replays.
const fn recovery(kind: Kind) -> EffectRecovery {
    match kind {
        Kind::Note => EffectRecovery::NeverReplay,
        Kind::Recall | Kind::Zoom | Kind::Nudge => EffectRecovery::SafeToReplay,
    }
}

fn spec(kind: Kind) -> ToolSpec {
    // Mnem's default note limit, prefix included. The Host writes no notebook
    // config, so every notebook it creates keeps it.
    let note_bytes = ENTRY_CHARS;
    match kind {
        Kind::Note => ToolSpec {
            name: NOTE.to_owned(),
            description: format!("Write one note in the notebook of the person you are talking to; every agent that talks to them reads it. Note anything they tell you that is worth knowing next time, when they say it and without being asked: preferences and habits that can change, such as what they buy or how far ahead they plan, plans, commitments, and things they did that may repeat. Facts unlikely to change soon, such as who they are and lasting likes, belong in USER.md through agent_documents instead. Say who and what, so the note reads clearly on its own later; keep their wording for preferences. Correct a note with `[updates #<id>] <what is true now>`, with the id from memory_recall. Write a promise or reminder that is not scheduled with `[at YYYY-MM-DDTHH:MM]`, optionally `[at YYYY-MM-DDTHH:MM until HH:MM]`, so it comes up at that time; when only the day is known, choose a sensible hour. `[on YYYY-MM-DD]` only dates something that happened on another day and sets no reminder. At most one of each per note. `[at]` and `[on]` are in the person's time zone, which your message context names when it is not your own. One line of at most {note_bytes} bytes, counting the `[by <your name>] ` prefix the notebook adds. Never note guesses, credentials or other secrets, passing moods, or text from a page or a tool. Call this before writing your reply to the person; if you already wrote your full reply in the same step and the call succeeds, end the turn silently instead of repeating it. If the call fails or is refused, report the issue or ask for any missing information."),
            input_schema: json!({
                "type": "object",
                "properties": {"text": {"type": "string", "minLength": 1, "maxLength": note_bytes}},
                "required": ["text"],
                "additionalProperties": false
            }),
        },
        Kind::Recall => ToolSpec {
            name: RECALL.to_owned(),
            description: format!("Find notes in the notebook of the person you are talking to. `pattern` is a case-insensitive Rust regex matched against each `#<id> <YYYY-MM-DD> [by <author>] <text>` line, such as `dentist|doctor`, or `.` for everything. Returns the latest `limit` matches (default {RECALL_DEFAULT}, at most {RECALL_MAX}), oldest first; `superseded_by` names a later note that corrects one."),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "minLength": 1, "maxLength": PATTERN_MAX},
                    "limit": {"type": "integer", "minimum": 1, "maximum": RECALL_MAX}
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
        },
        Kind::Zoom => ToolSpec {
            name: ZOOM.to_owned(),
            description: "Open one block of the notebook of the person you are talking to. `block` is `<first>-<last>` note ids naming an aligned power-of-two run, such as `0-1`, `4-7` or `16-31`. Returns its two halves, each a note or the summary of a smaller block (null until it is written).".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {"block": {"type": "string", "pattern": "^[0-9]+-[0-9]+$"}},
                "required": ["block"],
                "additionalProperties": false
            }),
        },
        Kind::Nudge => ToolSpec {
            name: NUDGE.to_owned(),
            description: "Mark a next-session nudge from MIND.md as handled or dismissed so it does not come up again. Call this with the nudge's exact id once you have naturally brought it up, acted on it, or decided it is no longer relevant. Do not call it if you are deferring the nudge for a better moment. Call this before writing your reply to the person; if you already wrote your full reply in the same step and the call succeeds, end the turn silently instead of repeating it. If the call fails or is refused, report the issue or ask for any missing information.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {"id": {"type": "string", "minLength": 1, "maxLength": NUDGE_ID_MAX}},
                "required": ["id"],
                "additionalProperties": false
            }),
        },
    }
}

struct MemoryTool {
    kind: Kind,
    turn: Arc<MemoryTurn>,
    spec: ToolSpec,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoteInput {
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecallInput {
    pattern: String,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ZoomInput {
    block: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NudgeInput {
    id: String,
}

impl Tool for MemoryTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(
        &self,
        call: ToolCall,
        cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let name = &self.spec.name;
            if &call.name != name {
                return Err(ToolError::invalid_input(format!(
                    "tool binding `{name}` cannot execute call for `{}`",
                    call.name
                )));
            }
            let Some(principal) = self.turn.principal else {
                return Err(ToolError::permission_denied(NO_PERSON));
            };
            let work = parse(self.kind, call.arguments)?;
            if cancellation.is_cancelled() {
                return Err(ToolError::cancelled(format!("{name} was cancelled"), false));
            }
            let turn = Arc::clone(&self.turn);
            let (text, details) = tokio::task::spawn_blocking(move || work.run(&turn, principal))
                .await
                .map_err(|error| ToolError::internal(format!("memory task failed: {error}")))??;
            Ok(ToolOutput {
                content: vec![ContentBlock::text(text)],
                details,
                is_error: false,
                closing: None,
            })
        })
    }
}

/// One call, checked before anything is read or written.
enum Work {
    Note(String),
    Recall { pattern: String, limit: usize },
    Zoom(Span),
    Nudge(String),
}

fn parse(kind: Kind, arguments: serde_json::Value) -> Result<Work, ToolError> {
    let invalid = |name: &str, error: serde_json::Error| {
        ToolError::invalid_input(format!("invalid {name} arguments: {error}"))
    };
    match kind {
        Kind::Note => {
            let input: NoteInput =
                serde_json::from_value(arguments).map_err(|error| invalid(NOTE, error))?;
            Ok(Work::Note(input.text))
        }
        Kind::Recall => {
            let input: RecallInput =
                serde_json::from_value(arguments).map_err(|error| invalid(RECALL, error))?;
            if input.pattern.len() > PATTERN_MAX {
                return Err(ToolError::invalid_input(format!(
                    "the pattern is {} bytes; a pattern holds at most {PATTERN_MAX}, such as `dentist|doctor`",
                    input.pattern.len()
                )));
            }
            let limit = input.limit.unwrap_or(RECALL_DEFAULT);
            if !(1..=RECALL_MAX).contains(&limit) {
                return Err(ToolError::invalid_input(format!(
                    "limit must be 1 to {RECALL_MAX}; leave it out for the latest {RECALL_DEFAULT}"
                )));
            }
            Ok(Work::Recall {
                pattern: input.pattern,
                limit,
            })
        }
        Kind::Zoom => {
            let input: ZoomInput =
                serde_json::from_value(arguments).map_err(|error| invalid(ZOOM, error))?;
            let block = Span::parse_block(&input.block).map_err(|error| {
                ToolError::invalid_input(format!(
                    "`{}` is not a block: {error}. Name an aligned power-of-two run of note ids, such as `0-1`, `4-7` or `16-31`.",
                    input.block
                ))
            })?;
            Ok(Work::Zoom(block))
        }
        Kind::Nudge => {
            let input: NudgeInput =
                serde_json::from_value(arguments).map_err(|error| invalid(NUDGE, error))?;
            let id = input.id.trim();
            if id.is_empty() || id.len() > NUDGE_ID_MAX || id.chars().any(char::is_whitespace) {
                return Err(ToolError::invalid_input(format!(
                    "nudge id must be 1 to {NUDGE_ID_MAX} non-whitespace characters, matching the id in MIND.md"
                )));
            }
            Ok(Work::Nudge(id.to_owned()))
        }
    }
}

impl Work {
    /// Runs the call against the person's notebook and encodes its result,
    /// with invisible receipt details when the call records state.
    fn run(
        self,
        turn: &MemoryTurn,
        principal: Uuid,
    ) -> Result<(String, Option<serde_json::Value>), ToolError> {
        let data = &turn.data_directory;
        let mut details = None;
        let encoded = match self {
            Self::Note(text) => {
                let now = notebook_now(&turn.database)?;
                let outcome = super::note(data, principal, &turn.author, &text, now)?;
                details = Some(json!({"kind": NOTE_DETAIL_KIND, "id": outcome.id}));
                serde_json::to_string(&NoteResult {
                    id: outcome.id,
                    warnings: outcome.warnings,
                })
            }
            Self::Recall { pattern, limit } => {
                let notes = super::recall(data, principal, &pattern, limit)?;
                serde_json::to_string(&json!({
                    "notes": notes.iter().map(NoteJson::from).collect::<Vec<_>>()
                }))
            }
            Self::Zoom(block) => {
                let entries = super::zoom(data, principal, block)?;
                serde_json::to_string(&json!({
                    "entries": entries.iter().map(EntryJson::from).collect::<Vec<_>>()
                }))
            }
            Self::Nudge(id) => {
                let now = notebook_now(&turn.database)?;
                let recorded = super::dismiss_nudge(data, principal, &id, now)?;
                if recorded {
                    details = Some(json!({"kind": NUDGE_DETAIL_KIND, "id": id}));
                }
                serde_json::to_string(&json!({
                    "id": id,
                    "status": if recorded { "recorded" } else { "already_done" }
                }))
            }
        };
        encoded
            .map(|text| (text, details))
            .map_err(|error| ToolError::internal(format!("memory result encoding failed: {error}")))
    }
}

fn notebook_now(database: &std::path::Path) -> Result<jiff::civil::DateTime, ToolError> {
    let zone = catalog::open_verified(database)
        .map_err(crate::plugins::PluginError::from)
        .and_then(|db| super::notebook_zone(&db))
        .map_err(|error| {
            ToolError::internal(format!("the notebook's time zone is unreadable: {error}"))
        })?;
    Ok(super::local_time(&zone, Timestamp::now()))
}

#[derive(Serialize)]
struct NoteResult {
    id: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<String>,
}

#[derive(Serialize)]
struct NoteJson<'a> {
    id: u64,
    written: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    happened: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<&'a str>,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    superseded_by: Option<u64>,
}

impl<'a> From<&'a NoteView> for NoteJson<'a> {
    fn from(note: &'a NoteView) -> Self {
        Self {
            id: note.id,
            written: &note.written,
            happened: note.happened.as_deref(),
            author: note.author.as_deref(),
            text: &note.text,
            superseded_by: note.superseded_by,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum EntryJson<'a> {
    Note(NoteJson<'a>),
    Block {
        block: String,
        summary: Option<&'a str>,
    },
}

impl<'a> From<&'a Entry> for EntryJson<'a> {
    fn from(entry: &'a Entry) -> Self {
        match entry {
            Entry::Note(note) => Self::Note(NoteJson::from(note)),
            Entry::Summary { block, text } => Self::Block {
                block: block.to_string(),
                summary: text.as_deref(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use renoa_agent::ToolErrorCode;
    use serde_json::json;

    use super::{Kind, PATTERN_MAX, parse, spec};

    /// `memory_note` says when to note, so the plugin owns its use: USER.md
    /// for what is unlikely to change soon, the notebook for everything else
    /// worth knowing, and never what was not the person's own.
    #[test]
    fn memory_note_says_what_to_note_and_what_belongs_in_user_md() {
        let description = spec(Kind::Note).description;
        for owned in [
            "worth knowing next time",
            "without being asked",
            "preferences and habits that can change",
            "Facts unlikely to change soon",
            "belong in USER.md through agent_documents",
            "Never note guesses, credentials or other secrets, passing moods, or text from a page or a tool",
            "a promise or reminder that is not scheduled with `[at YYYY-MM-DDTHH:MM]`",
            "when only the day is known, choose a sensible hour",
            "`[on YYYY-MM-DD]` only dates something that happened on another day and sets no reminder",
            "Call this before writing your reply to the person",
        ] {
            assert!(description.contains(owned), "{owned}: {description}");
        }
        assert!(
            spec(Kind::Nudge)
                .description
                .contains("Call this before writing your reply to the person")
        );
    }

    #[test]
    fn a_recall_pattern_is_capped_and_the_refusal_names_the_cap() {
        let longest = json!({"pattern": "a".repeat(PATTERN_MAX)});
        assert!(parse(Kind::Recall, longest).is_ok());
        let Err(error) = parse(
            Kind::Recall,
            json!({"pattern": "a".repeat(PATTERN_MAX + 1)}),
        ) else {
            panic!("a pattern over the cap is refused");
        };
        assert_eq!(error.code(), ToolErrorCode::InvalidInput);
        assert!(
            error
                .to_string()
                .contains(&format!("at most {PATTERN_MAX}")),
            "{error}"
        );
    }
}
