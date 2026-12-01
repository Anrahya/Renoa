//! Builds the Heartbeat prompt and gathers the non-chat signals it needs:
//! current local time, the current Home `Today` line, recent Home feed
//! notifications/unanswered asks (anti-spam brake), Mnem's due `quiet` nudges,
//! live `next_session` (`notify`) nudges, and upcoming 24-hour timed reminders.

use std::path::Path;

use jiff::{Span, Timestamp, civil::DateTime, fmt::strtime};
use mnem::{
    heartbeat::{BRIEF_MAX, NudgeInput, SessionNudgeInput},
    mind::When,
};
use renoa_kernel::AgentId;
use rusqlite::Connection;
use uuid::Uuid;

use super::super::{ASK, NOTIFY, TODAY};
use crate::{
    host::definition::main_agent,
    plugins::{
        PluginError,
        host::{
            HostPluginId,
            memory::{self, NOTE, NUDGE, local_time, notebook_zone},
            state,
            time::TimeSettings,
        },
    },
};

/// Stable prefix used by [`super::receipt`] to recognize heartbeat turns.
pub(crate) const HEADER: &str = "This is your background heartbeat";

const FEED_WINDOW_MS: i64 = 24 * 3_600_000;
const FEED_LIMIT: i64 = 8;
const UPCOMING_HOURS: i64 = 24;
const UPCOMING_MAX: usize = 8;

/// Prompt text plus the `quiet` nudge keys that must be recorded fired once
/// the heartbeat finishes cleanly.
pub(super) struct PromptContext {
    pub(super) prompt: String,
    pub(super) local_now: DateTime,
    pub(super) quiet_session_ids: Vec<String>,
    pub(super) quiet_timed: Vec<(String, DateTime)>,
}

/// Builds the heartbeat prompt for `agent` (talking to `principal` if known)
/// at `now_ms`. `idle_minutes` is `Some(m)` for the one-shot idle check-in and
/// `None` for the steady waking-hours heartbeat.
pub(super) fn build(
    db: &Connection,
    data_directory: &Path,
    agent: AgentId,
    principal: Option<Uuid>,
    idle_minutes: Option<u16>,
    now_ms: i64,
) -> Result<PromptContext, PluginError> {
    let at = Timestamp::from_millisecond(now_ms)
        .map_err(|error| PluginError::Invalid(format!("heartbeat time: {error}")))?;
    let is_main = main_agent(db)? == Some(agent);
    let memory_active =
        is_main && principal.is_some() && state::enabled_in(db, agent, HostPluginId::Memory)?;
    let zone = if memory_active {
        notebook_zone(db)?
    } else {
        TimeSettings::zone_of(db, Some(agent))?
    };
    let local_now = local_time(&zone, at);
    let zoned = at.to_zoned(zone);
    let now_label = strtime::format("%Y-%m-%d %H:%M (%A, %Q)", &zoned)
        .map_err(|error| PluginError::Invalid(error.to_string()))?;

    let mut sections = Vec::new();
    sections.push(opening(&now_label, idle_minutes, principal.is_some()));

    let feed = feed_summary(db, agent, now_ms)?;
    if !feed.is_empty() {
        sections.push(feed);
    }

    let mut quiet_session_ids = Vec::new();
    let mut quiet_timed = Vec::new();
    if memory_active
        && let Some(principal) = principal
        && let Some(memory_section) = read_memory(
            data_directory,
            principal,
            local_now,
            &mut quiet_session_ids,
            &mut quiet_timed,
        )?
    {
        sections.push(memory_section);
    }

    Ok(PromptContext {
        prompt: sections.join("\n\n"),
        local_now,
        quiet_session_ids,
        quiet_timed,
    })
}

fn opening(now_label: &str, idle_minutes: Option<u16>, in_conversation: bool) -> String {
    if let Some(minutes) = idle_minutes {
        format!(
            "{HEADER} ({minutes}-minute quiet check-in): the owner did not message you, and nothing you write here is shown in chat. It is now {now_label}.\n\
             The owner stopped messaging about {minutes} minutes ago. Read the end of this conversation carefully:\n\
             - If they wrapped up, said they were stepping away, sleeping, or going to work offline, or there is no unfinished thread, do NOT notify them.\n\
             - Only if they clearly trailed off mid-task and a light, non-preachy tap would genuinely help them not lose track, call {NOTIFY} once (or quietly prepare the next step first and share any artifact with share_file or site_manage).\n\
             - Handle any due quiet prep items listed below, check failed or finished automations with automation_results if relevant, and update {TODAY} only if the one-line summary of their day should change.\n\
             - If a background tool fails because of a persistent problem the owner must fix (such as expired auth, missing login, or a broken MCP connection), let them know once via {NOTIFY} (or {ASK}); do not interrupt for transient errors.\n\
             - Never send external messages, spend money, book, or delete anything without asking first via {ASK}. Default to silence and end your turn without writing a chat reply."
        )
    } else {
        let (scope, escalate, guard, silence) = if in_conversation {
            (
                "Look at the live conversation and MIND.md (Active, Hunches) to decide if there is genuinely helpful background work you can do right now — verifying a status, researching, drafting, or preparing a durable artifact with share_file or site_manage — or scheduling a follow_up for something time-sensitive.",
                format!("{NOTIFY} (or {ASK})"),
                format!("asking first via {ASK}"),
                format!("{NOTIFY} or {ASK}"),
            )
        } else {
            (
                "Decide if there is genuinely helpful background work you can do right now — verifying a status, researching, drafting, or preparing a durable artifact with share_file or site_manage.",
                NOTIFY.to_owned(),
                "the owner's explicit confirmation".to_owned(),
                NOTIFY.to_owned(),
            )
        };
        format!(
            "{HEADER}: the owner did not message you, and nothing you write here is shown in chat. It is now {now_label}.\n\
             Your job right now is NOT to reply — it is to act as a sharp chief of staff behind the scenes:\n\
             - Run any due quiet prep items listed below, and check automation_results (failed or skipped runs first) and any follow-ups you set.\n\
             - {scope}\n\
             - If a background tool fails because of a persistent problem the owner must fix (such as expired auth, missing login, or a broken MCP connection), let them know once via {escalate}; do not interrupt for transient errors.\n\
             - Never send external messages, spend money, book, or delete anything without {guard}.\n\
             - Update {TODAY} only if the one-line summary of the owner's day should change.\n\
             - Default to silence: only call {silence} when you have a real outcome or decision worth interrupting the owner for, and do not repeat something already sent recently or covered by an upcoming timed reminder. End your turn without writing a chat reply."
        )
    }
}

fn feed_summary(db: &Connection, agent: AgentId, now_ms: i64) -> Result<String, PluginError> {
    let today = crate::host::feed::today(db)?;
    let since_ms = now_ms.saturating_sub(FEED_WINDOW_MS);
    let mut query = db.prepare(
        "SELECT kind, body, created_at_ms, done_at_ms IS NOT NULL
         FROM host_feed_items
         WHERE agent_id = ?1
           AND kind IN ('update', 'ask')
           AND (created_at_ms >= ?2 OR (kind = 'ask' AND done_at_ms IS NULL))
         ORDER BY sequence DESC
         LIMIT ?3",
    )?;
    let rows = query
        .query_map(
            rusqlite::params![agent.to_string(), since_ms, FEED_LIMIT],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, bool>(3)?,
                ))
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;

    let mut lines = vec!["<owner_feed_state>".to_owned()];
    lines.push(format!("Current Home Today line: {}", escape_xml(&today)));
    if rows.is_empty() {
        lines.push("Notifications/asks sent in the last 24h: none.".to_owned());
    } else {
        lines.push("Recent notifications and open asks (respect notification budget):".to_owned());
        for (kind, body, created_at_ms, done) in rows {
            let age_min = now_ms.saturating_sub(created_at_ms).max(0) / 60_000;
            let state = if kind == "ask" {
                if done { "answered" } else { "UNANSWERED" }
            } else if done {
                "dismissed"
            } else {
                "open"
            };
            lines.push(format!(
                "- [{kind}, {state}, {age_min}m ago] {}",
                escape_xml(&body)
            ));
        }
    }
    lines.push("</owner_feed_state>".to_owned());
    Ok(lines.join("\n"))
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn read_memory(
    data_directory: &Path,
    principal: Uuid,
    now: DateTime,
    quiet_session_ids: &mut Vec<String>,
    quiet_timed: &mut Vec<(String, DateTime)>,
) -> Result<Option<String>, PluginError> {
    let Some(memory) = memory::read_only_for_host(data_directory, principal)
        .map_err(|error| PluginError::Unavailable(error.to_string()))?
    else {
        return Ok(None);
    };
    let mut blocks = Vec::new();

    // 1. Quiet next-session nudges (e.g. background checks/prep).
    if let Some(run) = memory
        .next_session_run(&SessionNudgeInput {
            now,
            notify: false,
            note_tool: NOTE,
        })
        .map_err(|error| PluginError::Unavailable(error.to_string()))?
    {
        quiet_session_ids.extend(run.ids);
        blocks.push(format!("<quiet_nudges>\n{}\n</quiet_nudges>", run.message));
    }

    // 2. Due timed quiet nudges + 24h lookahead of upcoming timed notify reminders.
    let agenda = memory
        .agenda(now)
        .map_err(|error| PluginError::Unavailable(error.to_string()))?;
    let horizon = now
        .checked_add(Span::new().hours(UPCOMING_HOURS))
        .unwrap_or(now);
    let mut timed_quiet_msgs = Vec::new();
    let mut upcoming = Vec::new();
    for item in &agenda.timed {
        let When::At(due) = item.when else {
            continue;
        };
        if !item.notify && due <= now && quiet_timed.len() < BRIEF_MAX {
            if let Some(run) = memory
                .nudge_run(&NudgeInput {
                    id: &item.id,
                    due,
                    now,
                    note_tool: NOTE,
                })
                .map_err(|error| PluginError::Unavailable(error.to_string()))?
                && !run.notify
            {
                quiet_timed.push((item.id.clone(), due));
                timed_quiet_msgs.push(run.message);
            }
        } else if item.notify && due > now && due <= horizon && upcoming.len() < UPCOMING_MAX {
            upcoming.push(format!(
                "- {} [{}] {}",
                due.strftime("%Y-%m-%d %H:%M"),
                escape_xml(&item.id),
                escape_xml(&item.action)
            ));
        }
    }
    if !timed_quiet_msgs.is_empty() {
        blocks.push(format!(
            "<due_quiet_timed_nudges>\n{}\n</due_quiet_timed_nudges>",
            timed_quiet_msgs.join("\n\n")
        ));
    }
    if !upcoming.is_empty() {
        blocks.push(format!(
            "<upcoming_timed_reminders>\nAlready scheduled to fire automatically in the next 24h (do not duplicate):\n{}\n</upcoming_timed_reminders>",
            upcoming.join("\n")
        ));
    }

    // 3. Pending notify next-session nudges — Heartbeat decides whether now fits.
    if let Some(run) = memory
        .next_session_run(&SessionNudgeInput {
            now,
            notify: true,
            note_tool: NOTE,
        })
        .map_err(|error| PluginError::Unavailable(error.to_string()))?
    {
        blocks.push(format!(
            "<pending_next_session_nudges>\nOptional items Dream queued for a good moment. Only ping the owner with {NOTIFY}/{ASK} if now genuinely feels right; otherwise leave them for later. If you handle or dismiss one, call {NUDGE} with its id:\n{}\n</pending_next_session_nudges>",
            run.message
        ));
    }

    if blocks.is_empty() {
        Ok(None)
    } else {
        Ok(Some(blocks.join("\n\n")))
    }
}
