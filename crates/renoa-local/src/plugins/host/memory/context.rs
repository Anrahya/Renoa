//! What `renoa.memory` adds to the two context points, and the zone the
//! notebook keeps time in.
//!
//! The notebook is the person's, so its wall time is theirs: the Host's main
//! agent's `renoa.time` zone, or the Host zone while there is no main agent.
//! Every agent writes `[at …]` and `[on …]` in that zone, and one whose own
//! clock shows another zone, or none, is told the notebook's with each message.

use std::path::Path;

use jiff::{Timestamp, fmt::strtime, tz::TimeZone};
use mnem::heartbeat::SessionNudgeInput;
use renoa_agent_loop::ContextContribution;
use renoa_kernel::{AgentId, CommandId};
use rusqlite::OptionalExtension;
use uuid::Uuid;

use super::{NOTE, NUDGE, PLUGIN_ID, local_time, mind, read_only};
use crate::{
    host::definition::main_agent,
    plugins::{
        PluginError,
        host::{HostPluginId, session_context::Contribution, state, time::TimeSettings},
    },
    session::LocalSession,
};

/// The line the `MIND.md` block opens with.
const MIND_HEADING: &str = "MIND.md: what the shared notebook of the person you are talking to adds up to. Use memory_recall for the notes behind it.";
/// What the main agent, the only one shown the Nudges, is told about them.
const NUDGES_HEADING: &str = "Timed nudges are handed to you when due; next-session nudges are surfaced on fresh returns and heartbeats. Bring a next-session nudge up only when it fits, and mark it handled or dismissed with memory_nudge.";

/// Quiet gap in a long-running conversation that counts as a fresh return for
/// surfacing pending `next_session` nudges.
pub(crate) const SESSION_GAP_MS: i64 = 3 * 3_600_000;

/// Maximum byte budget for a single `TurnContext` contribution.
const CONTEXT_ENTRY_MAX: usize = 256;

/// The largest block this plugin adds, as the prompt carries it: the headings,
/// then a view of `MIND.md` escaped. Mnem refuses a file over
/// `mind::FILE_MAX`; the half again on top is room for the view without
/// Nudges, which re-renders the file, and for ordinary escaping. A file that
/// escapes past it, such as one full of `&`, is left out and reported: the
/// block goes out with every turn, so it stays small.
pub(crate) const SESSION_BLOCK_MAX: usize = MIND_HEADING.len()
    + 1
    + NUDGES_HEADING.len()
    + 1
    + mnem::mind::FILE_MAX
    + mnem::mind::FILE_MAX / 2;

/// The zone the notebook keeps wall time in: the Host's main agent's
/// `renoa.time` zone, or the Host zone while there is no main agent.
pub(crate) fn notebook_zone(db: &rusqlite::Connection) -> Result<TimeZone, PluginError> {
    TimeSettings::zone_of(db, main_agent(db)?)
}

/// The `message_context` entry naming the notebook's zone and the time there,
/// for a message to `agent` from a person admitted at `observed_at_ms`. It is
/// left out when `renoa.time` already shows `agent` that zone, since then the
/// agent's own clock is the notebook's.
pub(crate) fn message_entry(
    db: &rusqlite::Connection,
    agent: AgentId,
    observed_at_ms: i64,
) -> Result<Option<ContextContribution>, PluginError> {
    if !state::enabled_in(db, agent, HostPluginId::Memory)? {
        return Ok(None);
    }
    let invalid = |error: jiff::Error| PluginError::Invalid(error.to_string());
    let now = Timestamp::from_millisecond(observed_at_ms).map_err(invalid)?;
    let zone = notebook_zone(db)?;
    if state::enabled_in(db, agent, HostPluginId::Time)?
        && same_wall_time(&TimeSettings::zone_of(db, Some(agent))?, &zone, now)
    {
        return Ok(None);
    }
    let there = now.to_zoned(zone);
    let text = format!(
        "Memory times are in {}; it is now {} there.",
        strtime::format("%Q", &there).map_err(invalid)?,
        strtime::format("%Y-%m-%d %H:%M", &there).map_err(invalid)?
    );
    ContextContribution::plugin(PLUGIN_ID, text)
        .map(Some)
        .map_err(|error| PluginError::Invalid(error.to_string()))
}

/// The `message_context` hint surfacing live `next_session` (`notify`) nudges
/// for the main agent on a fresh human return (first message of a conversation,
/// or after [`SESSION_GAP_MS`] since the owner's previous human message).
/// Scheduled reminder and automation turns are excluded both as targets and
/// from resetting the human-activity gap.
#[expect(
    clippy::too_many_arguments,
    reason = "needs command id and kernel session to exclude scheduled reminders/automations and measure human gaps"
)]
pub(crate) fn next_session_entry(
    db: &rusqlite::Connection,
    data_directory: &Path,
    agent: AgentId,
    kernel: &LocalSession,
    command: CommandId,
    principal: Uuid,
    observed_at_ms: i64,
    previous_ms: Option<i64>,
) -> Result<Option<ContextContribution>, PluginError> {
    if !state::enabled_in(db, agent, HostPluginId::Memory)? || main_agent(db)? != Some(agent) {
        return Ok(None);
    }
    if is_automation_run(db, command)? {
        return Ok(None);
    }
    if let Some(previous) = previous_ms
        && observed_at_ms.saturating_sub(previous) < SESSION_GAP_MS
    {
        // Only walk back when the newest operation is within the gap: an
        // intervening scheduled reminder, automation, or peer-agent message
        // must not reset the owner's own silence gap.
        let last_human_ms = last_human_observed_ms(db, kernel)?;
        if let Some(human_ms) = last_human_ms
            && observed_at_ms.saturating_sub(human_ms) < SESSION_GAP_MS
        {
            return Ok(None);
        }
    }
    let Some(memory) = read_only(data_directory, principal)
        .map_err(|error| PluginError::Unavailable(error.to_string()))?
    else {
        return Ok(None);
    };
    let at = Timestamp::from_millisecond(observed_at_ms)
        .map_err(|error| PluginError::Invalid(error.to_string()))?;
    let now = local_time(&notebook_zone(db)?, at);
    let Some(run) = memory
        .next_session_run(&SessionNudgeInput {
            now,
            notify: true,
            note_tool: NOTE,
        })
        .map_err(|error| PluginError::Unavailable(error.to_string()))?
    else {
        return Ok(None);
    };
    if run.ids.is_empty() {
        return Ok(None);
    }
    let text = format_next_session_hint(&run.ids);
    ContextContribution::plugin(NUDGE_CONTEXT_SOURCE, text)
        .map(Some)
        .map_err(|error| PluginError::Invalid(error.to_string()))
}

fn last_human_observed_ms(
    db: &rusqlite::Connection,
    kernel: &LocalSession,
) -> Result<Option<i64>, PluginError> {
    let counted: Option<Option<String>> = db
        .query_row(
            "SELECT counted_command FROM host_memory_conversations WHERE session_id = ?1",
            [kernel.session_id().to_string()],
            |row| row.get(0),
        )
        .optional()?;
    match counted {
        // No conversation row yet means no direct human turn has been recorded
        // in this session (e.g. only peer-agent messages or reminders so far).
        None => Ok(None),
        Some(Some(raw)) => {
            if let Ok(uuid) = raw.parse::<Uuid>() {
                let id = CommandId::from_uuid(uuid);
                if !is_automation_run(db, id)? {
                    return kernel
                        .previous_observed_matching(|candidate| {
                            Ok::<_, PluginError>(candidate == id)
                        })
                        .map_err(|error| PluginError::Unavailable(error.to_string()))?;
                }
            }
            kernel
                .previous_observed_matching(|id| Ok::<_, PluginError>(!is_automation_run(db, id)?))
                .map_err(|error| PluginError::Unavailable(error.to_string()))?
        }
        Some(None) => kernel
            .previous_observed_matching(|id| Ok::<_, PluginError>(!is_automation_run(db, id)?))
            .map_err(|error| PluginError::Unavailable(error.to_string()))?,
    }
}

fn is_automation_run(db: &rusqlite::Connection, command: CommandId) -> Result<bool, PluginError> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_automation_runs WHERE id = ?1)",
        [command.to_string()],
        |row| row.get(0),
    )?)
}

/// Distinct plugin-namespaced source for `next_session` hints so they never
/// collide with `renoa.memory`'s clock-zone entry when `renoa.time` is off.
const NUDGE_CONTEXT_SOURCE: &str = "renoa.memory.nudges";

/// Builds a bounded (<= 256 byte) `TurnContext` hint listing live
/// `next_session` nudge ids.
fn format_next_session_hint(ids: &[String]) -> String {
    const PREFIX: &str = "Next-session nudges ready in MIND.md: ";
    let suffix = format!(
        ". Mention one only if it fits; skip if the user is busy. Mark done or dismissed with {NUDGE}."
    );
    let budget = CONTEXT_ENTRY_MAX.saturating_sub(PREFIX.len() + suffix.len());
    let mut listed = String::new();
    for (index, id) in ids.iter().enumerate() {
        let separator = if index == 0 { "" } else { ", " };
        let remaining = ids.len() - index - 1;
        let more = if remaining > 0 { ", ..." } else { "" };
        if listed.len() + separator.len() + id.len() + more.len() <= budget {
            listed.push_str(separator);
            listed.push_str(id);
        } else {
            if listed.is_empty() {
                let end = id.floor_char_boundary(budget.saturating_sub(3));
                listed.push_str(&id[..end]);
                listed.push_str("...");
            } else {
                listed.push_str(", ...");
            }
            break;
        }
    }
    format!("{PREFIX}{listed}{suffix}")
}

/// Whether two zones show the same wall time at `at`: the same IANA zone, or,
/// for a zone without a name, the same offset.
fn same_wall_time(left: &TimeZone, right: &TimeZone, at: Timestamp) -> bool {
    match (left.iana_name(), right.iana_name()) {
        (Some(left), Some(right)) => left == right,
        _ => left.to_offset(at) == right.to_offset(at),
    }
}

/// The `session_context` block for `agent` talking to `principal`: their
/// `MIND.md`, whole for the Host's main agent, and without its Nudges for
/// every other agent, since only the main agent acts on them. Each view
/// carries its own Mnem revision, so a nudge-only change leaves every other
/// agent's prompt as it was.
pub(crate) fn session_block(
    db: &rusqlite::Connection,
    data_directory: &Path,
    agent: AgentId,
    principal: Uuid,
) -> Result<Option<Contribution>, String> {
    let Some(mind) = mind(data_directory, principal)? else {
        return Ok(None);
    };
    if main_agent(db).map_err(|error| error.to_string())? == Some(agent) {
        return Ok(Some(Contribution {
            revision: mind.revision,
            text: format!("{MIND_HEADING} {NUDGES_HEADING}\n{}", mind.text),
        }));
    }
    let shared = mind.without_nudges();
    Ok(Some(Contribution {
        revision: shared.revision,
        text: format!("{MIND_HEADING}\n{}", shared.text),
    }))
}

#[cfg(test)]
mod tests {
    use jiff::{Timestamp, tz::TimeZone};

    use super::{CONTEXT_ENTRY_MAX, format_next_session_hint, same_wall_time};

    #[test]
    fn next_session_hint_stays_within_turn_context_cap() {
        let short = format_next_session_hint(&["illume-demo".to_owned(), "adb-evening".to_owned()]);
        assert!(short.len() <= CONTEXT_ENTRY_MAX, "{short}");
        assert!(short.contains("illume-demo") && short.contains("adb-evening"));
        assert!(short.contains("memory_nudge"));

        let many: Vec<String> = (0..30).map(|i| format!("nudge-item-{i:02}")).collect();
        let capped = format_next_session_hint(&many);
        assert!(capped.len() <= CONTEXT_ENTRY_MAX, "len={}", capped.len());
        assert!(capped.contains("..."), "{capped}");
    }

    #[test]
    fn a_zone_without_a_name_shows_the_same_wall_time_by_offset() {
        let zone = |name: &str| TimeZone::get(name).expect("zone");
        let fixed = |minutes: i32| {
            let offset = jiff::tz::Offset::from_seconds(minutes * 60).expect("offset");
            let zone = TimeZone::fixed(offset);
            assert_eq!(zone.iana_name(), None, "{offset} is unnamed");
            zone
        };
        let winter: Timestamp = "2026-01-15T12:00:00Z".parse().expect("winter");
        let summer: Timestamp = "2026-07-15T12:00:00Z".parse().expect("summer");
        for (left, right, at, same) in [
            (zone("Asia/Kolkata"), fixed(330), winter, true),
            (fixed(330), zone("Asia/Kolkata"), winter, true),
            (fixed(330), fixed(330), winter, true),
            (fixed(330), fixed(345), winter, false),
            (zone("Asia/Kathmandu"), fixed(330), winter, false),
            (zone("America/New_York"), fixed(-300), winter, true),
            (zone("America/New_York"), fixed(-300), summer, false),
            // Named zones agree by name, not by today's offset.
            (
                zone("America/New_York"),
                zone("America/Toronto"),
                winter,
                false,
            ),
            (zone("Asia/Kolkata"), zone("Asia/Kolkata"), winter, true),
        ] {
            assert_eq!(
                same_wall_time(&left, &right, at),
                same,
                "{:?} and {:?} at {at}",
                left.iana_name(),
                right.iana_name()
            );
        }
    }
}
