//! Builds the Heartbeat prompt and gathers the non-chat signals it needs:
//! current local time, the current Home `Today` line, owner quiet hours,
//! recent Home feed notifications/unanswered asks (anti-spam brake), the
//! bounded `<active_watches>` digest, Mnem's due `quiet` nudges, budgeted
//! `next_session` (`notify`) nudges, and upcoming 24-hour timed reminders.

use std::path::Path;

use jiff::{Span, Timestamp, civil::DateTime, fmt::strtime, tz::TimeZone};
use mnem::{
    heartbeat::{BRIEF_MAX, NudgeInput, SessionNudgeInput},
    mind::When,
};
use renoa_kernel::AgentId;
use rusqlite::Connection;
use uuid::Uuid;

use super::super::{ASK, NOTIFY, TODAY};
use crate::{
    host::{
        automations::digest::{self, escape_xml},
        definition::main_agent,
        owner_rhythm,
    },
    plugins::{
        PluginError,
        host::{
            HostPluginId,
            memory::{self, NOTE, NUDGE, local_time, notebook_zone, nudge_budget},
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

#[derive(Default)]
struct CollectedNudges {
    quiet_session_ids: Vec<String>,
    quiet_timed: Vec<(String, DateTime)>,
    expired_session_ids: Vec<String>,
    observed_session_ids: Vec<String>,
    selected_session_ids: Vec<String>,
}

/// Prompt text plus the `quiet` and budgeted `next_session` nudge keys that
/// must be recorded once the heartbeat finishes cleanly.
pub(super) struct PromptContext {
    pub(super) prompt: String,
    pub(super) local_now: DateTime,
    pub(super) quiet_session_ids: Vec<String>,
    pub(super) quiet_timed: Vec<(String, DateTime)>,
    pub(super) expired_session_ids: Vec<String>,
    pub(super) observed_session_ids: Vec<String>,
    pub(super) selected_session_ids: Vec<String>,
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
    let zoned = at.to_zoned(zone.clone());
    let now_label = strtime::format("%Y-%m-%d %H:%M (%A, %Q)", &zoned)
        .map_err(|error| PluginError::Invalid(error.to_string()))?;

    let mut sections = Vec::new();
    sections.push(opening(&now_label, idle_minutes, principal.is_some()));

    let feed = feed_summary(db, agent, now_ms)?;
    if !feed.is_empty() {
        sections.push(feed);
    }

    if let Some(watches) = watch_section(db, agent, &zone, now_ms)? {
        sections.push(watches);
    }

    let mut collected = CollectedNudges::default();
    if memory_active
        && let Some(principal) = principal
        && let Some(memory_section) = read_memory(
            db,
            data_directory,
            principal,
            local_now,
            now_ms,
            &mut collected,
        )?
    {
        sections.push(memory_section);
    }

    Ok(PromptContext {
        prompt: sections.join("\n\n"),
        local_now,
        quiet_session_ids: collected.quiet_session_ids,
        quiet_timed: collected.quiet_timed,
        expired_session_ids: collected.expired_session_ids,
        observed_session_ids: collected.observed_session_ids,
        selected_session_ids: collected.selected_session_ids,
    })
}

#[cfg(test)]
pub(crate) fn prompt_for_test(
    db: &Connection,
    data_directory: &Path,
    agent: AgentId,
    principal: Option<Uuid>,
    idle_minutes: Option<u16>,
    now_ms: i64,
) -> Result<String, PluginError> {
    build(db, data_directory, agent, principal, idle_minutes, now_ms).map(|ctx| ctx.prompt)
}

fn watch_section(
    db: &Connection,
    agent: AgentId,
    zone: &TimeZone,
    now_ms: i64,
) -> Result<Option<String>, PluginError> {
    let digest = digest::for_agent(db, agent, now_ms)
        .map_err(|error| PluginError::Unavailable(error.to_string()))?;
    Ok(digest.render_xml(zone, now_ms))
}

fn opening(now_label: &str, idle_minutes: Option<u16>, in_conversation: bool) -> String {
    if let Some(minutes) = idle_minutes {
        format!(
            "{HEADER} ({minutes}-minute quiet check-in): the owner did not message you, and nothing you write here is shown in chat. It is now {now_label}.\n\
             The owner stopped messaging about {minutes} minutes ago. Read the end of this conversation carefully:\n\
             - If they wrapped up, said they were stepping away, sleeping, or going to work offline, or there is no unfinished thread, do NOT notify them.\n\
             - Only if they clearly trailed off mid-task and a light, non-preachy tap would genuinely help them not lose track, call {NOTIFY} once (or quietly prepare the next step first and share any artifact with share_file or site_manage).\n\
             - Handle any due quiet prep items listed below, inspect `<active_watches>` (paused/failing checks, pending handoffs, and upcoming follow-ups — do not duplicate existing ones), and update {TODAY} only if the one-line summary of their day should change.\n\
             - For recurring price, deadline, email, or status monitoring, create a 0-token Code Mode checked watch via `automation_manage` (`check` script) instead of polling manually.\n\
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
             - Run any due quiet prep items listed below, inspect `<active_watches>` (paused/failing checks, pending handoffs, and upcoming follow-ups — do not duplicate existing ones), and check automation_results only if you need full output.\n\
             - For recurring price, deadline, email, or status monitoring, create a 0-token Code Mode checked watch via `automation_manage` (`check` script) instead of polling manually.\n\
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
    lines.push(format!(
        "Owner quiet hours: {}",
        escape_xml(&owner_rhythm::describe_for_prompt(db, agent, now_ms))
    ));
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

fn read_memory(
    db: &Connection,
    data_directory: &Path,
    principal: Uuid,
    now: DateTime,
    now_ms: i64,
    collected: &mut CollectedNudges,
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
        collected.quiet_session_ids.extend(run.ids);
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
        if !item.notify && due <= now && collected.quiet_timed.len() < BRIEF_MAX {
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
                collected.quiet_timed.push((item.id.clone(), due));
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

    // 3. Budgeted pending notify next-session nudges — Heartbeat decides whether now fits.
    if let Some(pending) =
        render_pending_nudges(db, principal, &agenda.next_session, now, now_ms, collected)?
    {
        blocks.push(pending);
    }

    if blocks.is_empty() {
        Ok(None)
    } else {
        Ok(Some(blocks.join("\n\n")))
    }
}

fn render_pending_nudges(
    db: &Connection,
    principal: Uuid,
    next_session: &[mnem::mind::Nudge],
    now: DateTime,
    now_ms: i64,
    collected: &mut CollectedNudges,
) -> Result<Option<String>, PluginError> {
    let local_day = now.date().to_string();
    let max_budget = usize::try_from(nudge_budget::DAILY_BUDGET).unwrap_or(usize::MAX);
    let plan = nudge_budget::plan(db, principal, next_session, &local_day, now_ms, max_budget)?;
    collected
        .expired_session_ids
        .extend(plan.expired.into_iter().map(|(id, _)| id));
    collected.observed_session_ids.extend(plan.observed);
    let mut rendered = Vec::new();
    for id in &plan.selected {
        if let Some(item) = next_session.iter().find(|n| &n.id == id) {
            collected.selected_session_ids.push(id.clone());
            rendered.push(format!(
                "- [{}] {} (why: {})",
                escape_xml(&item.id),
                escape_xml(&item.action),
                escape_xml(&item.why)
            ));
        }
    }
    if rendered.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!(
        "<pending_next_session_nudges>\nOptional items Dream queued for a good moment. Only ping the owner with {NOTIFY}/{ASK} if now genuinely feels right; otherwise leave them for later. If you handle or dismiss one, call {NUDGE} with its id:\n{}\n</pending_next_session_nudges>",
        rendered.join("\n")
    )))
}

/// Picks which selected `next_session` nudges a finished heartbeat explicitly
/// handled or dismissed via `memory_nudge`. Unrelated `notify_owner` calls and
/// silent no-op heartbeats return empty so they never spend daily budget or
/// push another nudge toward `IgnoredTooOften` expiry.
pub(crate) fn surfaced_from_turn(
    messages: &[renoa_agent::Message],
    selected_ids: &[String],
) -> Vec<String> {
    if selected_ids.is_empty() {
        return Vec::new();
    }
    let mut handled = Vec::new();
    for message in messages {
        let renoa_agent::Message::Tool { result } = message else {
            continue;
        };
        if result.is_error {
            continue;
        }
        let Some(details) = result.details.as_ref() else {
            continue;
        };
        if details.get("kind").and_then(serde_json::Value::as_str)
            == Some(crate::plugins::host::memory::NUDGE_DETAIL_KIND)
            && let Some(id) = details.get("id").and_then(serde_json::Value::as_str)
            && selected_ids.iter().any(|selected| selected == id)
            && !handled.iter().any(|seen: &String| seen == id)
        {
            handled.push(id.to_owned());
        }
    }
    handled
}

/// Persists quiet, expired, acted-on, and observed nudge outcomes after a
/// clean heartbeat turn completes with zero tool failures.
pub(super) fn settle_nudges(
    database: &Path,
    data_directory: &Path,
    principal: Uuid,
    pin: &super::pin::FrozenHeartbeat,
    surfaced_ids: &[String],
) -> Result<(), PluginError> {
    let local_now = pin.parsed_local_now()?;
    let timed = pin.parsed_quiet_timed()?;
    let mut fired_ids = pin.quiet_session_ids.clone();
    fired_ids.extend(pin.expired_session_ids.iter().cloned());
    if (!fired_ids.is_empty() || !timed.is_empty())
        && let Some(memory) = memory::for_jobs(data_directory, principal)
            .map_err(|error| PluginError::Unavailable(error.to_string()))?
    {
        for id in &fired_ids {
            memory
                .record_fired(id, None, local_now)
                .map_err(|error| PluginError::Unavailable(error.to_string()))?;
        }
        for (id, due) in &timed {
            memory
                .record_fired(id, Some(*due), local_now)
                .map_err(|error| PluginError::Unavailable(error.to_string()))?;
        }
    }
    if pin.now_ms != 0 {
        let db = crate::host::catalog::open_verified(database)?;
        let local_day = local_now.date().to_string();
        let run_cmd = renoa_kernel::CommandId::from_uuid(pin.run_id);
        for id in surfaced_ids {
            nudge_budget::record_surfaced(&db, principal, id, &local_day, run_cmd, pin.now_ms)?;
        }
        nudge_budget::observe_and_prune(
            &db,
            principal,
            &pin.observed_session_ids,
            &pin.observed_session_ids,
            &local_day,
            pin.now_ms,
        )?;
    }
    Ok(())
}
