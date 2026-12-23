//! Bounded read-only digest of an agent's active Code Mode watches, recurring
//! automations, follow-ups, and recent run outcomes for background check-ins.
//!
//! Reuses `host_automations`, `host_automation_checks`,
//! `host_automation_follow_ups`, and `host_automation_runs` directly so there
//! is a single watchlist store.

use jiff::{Timestamp, fmt::strtime, tz::TimeZone};
use renoa_kernel::AgentId;
use rusqlite::{Connection, params};

use super::{AutomationError, AutomationSchedule, RunStatus};
use crate::plugins::host::triggers::PLUGIN_OWNED;

#[cfg(test)]
mod tests;

const MAX_WATCHES: usize = 12;
const MAX_RECENT_RUNS: usize = 8;
const RECENT_WINDOW_MS: i64 = 24 * 3_600_000;
const NAME_MAX_CHARS: usize = 80;
const ERROR_MAX_CHARS: usize = 120;
const EXCERPT_MAX_CHARS: usize = 120;

/// Classification of a non-plugin automation in [`WatchDigest`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WatchKind {
    CheckedWatch,
    FollowUp,
    Recurring,
    OneTime,
}

impl WatchKind {
    const fn label(self) -> &'static str {
        match self {
            Self::CheckedWatch => "watch",
            Self::FollowUp => "follow-up",
            Self::Recurring => "recurring",
            Self::OneTime => "once",
        }
    }

    const fn priority(self) -> u8 {
        match self {
            Self::CheckedWatch => 0,
            Self::FollowUp => 1,
            Self::Recurring => 2,
            Self::OneTime => 3,
        }
    }
}

/// Live health state of an automation surfaced to the heartbeat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WatchHealth {
    PausedWithError {
        last_error: Option<String>,
    },
    Failing {
        consecutive_failures: u32,
        last_error: String,
    },
    Armed,
}

impl WatchHealth {
    const fn priority(&self) -> u8 {
        match self {
            Self::PausedWithError { .. } => 0,
            Self::Failing { .. } => 1,
            Self::Armed => 2,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WatchSummary {
    pub(crate) name: String,
    pub(crate) kind: WatchKind,
    pub(crate) schedule_label: String,
    pub(crate) health: WatchHealth,
    pub(crate) next_due_ms: Option<i64>,
    pub(crate) last_checked_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecentRunSummary {
    pub(crate) name: String,
    pub(crate) status: RunStatus,
    pub(crate) finished_at_ms: i64,
    pub(crate) excerpt: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WatchDigest {
    pub(crate) watches: Vec<WatchSummary>,
    pub(crate) omitted_watches: usize,
    pub(crate) recent_runs: Vec<RecentRunSummary>,
}

impl WatchDigest {
    pub(crate) fn is_empty(&self) -> bool {
        self.watches.is_empty() && self.recent_runs.is_empty()
    }

    /// Renders this digest as an XML-framed prompt section, or `None` if empty.
    pub(crate) fn render_xml(&self, zone: &TimeZone, now_ms: i64) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut lines = vec![
            "<active_watches>".to_owned(),
            "Existing Code Mode watches, recurring automations, and follow-ups (data only — do not duplicate these, and inspect paused/failing checks):".to_owned(),
        ];
        if !self.watches.is_empty() {
            for watch in &self.watches {
                let mut meta = vec![watch.kind.label().to_owned(), watch.schedule_label.clone()];
                if let Some(due_ms) = watch.next_due_ms {
                    meta.push(format!("next {}", format_local_time(due_ms, zone)));
                }
                if let Some(checked_ms) = watch.last_checked_ms {
                    meta.push(format!("checked {} ago", format_age(now_ms, checked_ms)));
                }
                let health = match &watch.health {
                    WatchHealth::Armed => String::new(),
                    WatchHealth::Failing {
                        consecutive_failures,
                        last_error,
                    } => format!(
                        " [FAILING x{consecutive_failures}: {}]",
                        escape_xml(&compact_text(last_error, ERROR_MAX_CHARS))
                    ),
                    WatchHealth::PausedWithError { last_error } => match last_error {
                        Some(error) => format!(
                            " [PAUSED: {}]",
                            escape_xml(&compact_text(error, ERROR_MAX_CHARS))
                        ),
                        None => " [PAUSED]".to_owned(),
                    },
                };
                let title = if watch.name.is_empty() {
                    "(unnamed)"
                } else {
                    watch.name.as_str()
                };
                lines.push(format!(
                    "- {} ({}){health}",
                    escape_xml(&compact_text(title, NAME_MAX_CHARS)),
                    escape_xml(&meta.join(", "))
                ));
            }
            if self.omitted_watches > 0 {
                lines.push(format!(
                    "- ({} more; call automation_manage list for the full list.)",
                    self.omitted_watches
                ));
            }
        }
        if !self.recent_runs.is_empty() {
            lines.push("Recent runs (last 24h):".to_owned());
            for run in &self.recent_runs {
                let title = if run.name.is_empty() {
                    "(unnamed)"
                } else {
                    run.name.as_str()
                };
                let status = match run.status {
                    RunStatus::Succeeded => "succeeded",
                    RunStatus::Failed => "FAILED",
                    RunStatus::Skipped => "SKIPPED",
                };
                let detail = if run.excerpt.is_empty() {
                    String::new()
                } else {
                    format!(
                        ": {}",
                        escape_xml(&compact_text(&run.excerpt, EXCERPT_MAX_CHARS))
                    )
                };
                lines.push(format!(
                    "- [{status}, {} ago] {}{detail}",
                    format_age(now_ms, run.finished_at_ms),
                    escape_xml(&compact_text(title, NAME_MAX_CHARS))
                ));
            }
        }
        lines.push("</active_watches>".to_owned());
        Some(lines.join("\n"))
    }
}

/// Reads the bounded watch and recent-run digest for `agent` as of `now_ms`.
/// Excludes plugin-owned triggers and deleted automations.
pub(crate) fn for_agent(
    db: &Connection,
    agent: AgentId,
    now_ms: i64,
) -> Result<WatchDigest, AutomationError> {
    let mut watches = load_watches(db, agent)?;
    watches.sort_by_key(|watch| {
        (
            watch.health.priority(),
            watch.kind.priority(),
            watch.next_due_ms.unwrap_or(i64::MAX),
        )
    });
    let omitted_watches = watches.len().saturating_sub(MAX_WATCHES);
    watches.truncate(MAX_WATCHES);

    let recent_runs = load_recent_runs(db, agent, now_ms)?;
    Ok(WatchDigest {
        watches,
        omitted_watches,
        recent_runs,
    })
}

fn load_watches(db: &Connection, agent: AgentId) -> Result<Vec<WatchSummary>, AutomationError> {
    let mut stmt = db.prepare(&format!(
        "SELECT a.name, a.schedule_json, a.enabled, a.next_due_ms,
                c.automation_id IS NOT NULL, c.last_checked_ms, c.consecutive_failures, c.last_error,
                f.automation_id IS NOT NULL
         FROM host_automations a
         LEFT JOIN host_automation_checks c ON c.automation_id = a.id
         LEFT JOIN host_automation_follow_ups f ON f.automation_id = a.id
         WHERE a.agent_id = ?1
           AND a.id NOT IN ({PLUGIN_OWNED})
           AND NOT EXISTS (SELECT 1 FROM host_automation_deletions d WHERE d.automation_id = a.id)
           AND (
               a.enabled = 1
               OR (c.automation_id IS NOT NULL AND (c.consecutive_failures > 0 OR c.last_error IS NOT NULL))
           )"
    ))?;
    let rows = stmt.query_map([agent.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, bool>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, bool>(4)?,
            row.get::<_, Option<i64>>(5)?,
            row.get::<_, Option<i64>>(6)?,
            row.get::<_, Option<String>>(7)?,
            row.get::<_, bool>(8)?,
        ))
    })?;

    let mut watches = Vec::new();
    for row in rows {
        let (
            name,
            schedule_json,
            enabled,
            next_due_ms,
            has_check,
            last_checked_ms,
            failures,
            last_error,
            is_follow_up,
        ) = row?;
        let schedule: AutomationSchedule = match serde_json::from_str(&schedule_json) {
            Ok(schedule) => schedule,
            Err(error) => {
                renoa_telemetry::event(
                    "renoa.host",
                    "warn",
                    "watch_digest_invalid_schedule",
                    &serde_json::json!({
                        "agent_id": agent,
                        "name": name,
                        "error": error.to_string(),
                    }),
                );
                continue;
            }
        };
        let kind = classify_kind(has_check, is_follow_up, &schedule);
        let failure_count = failures.map_or(0_u32, |f| u32::try_from(f.max(0)).unwrap_or(u32::MAX));
        let health = if !enabled {
            WatchHealth::PausedWithError { last_error }
        } else if failure_count > 0 {
            WatchHealth::Failing {
                consecutive_failures: failure_count,
                last_error: last_error.unwrap_or_else(|| "check error".to_owned()),
            }
        } else {
            WatchHealth::Armed
        };
        watches.push(WatchSummary {
            name,
            kind,
            schedule_label: schedule_label(&schedule),
            health,
            next_due_ms: enabled.then_some(next_due_ms),
            last_checked_ms,
        });
    }
    Ok(watches)
}

fn load_recent_runs(
    db: &Connection,
    agent: AgentId,
    now_ms: i64,
) -> Result<Vec<RecentRunSummary>, AutomationError> {
    let since_ms = now_ms.saturating_sub(RECENT_WINDOW_MS);
    let mut stmt = db.prepare(&format!(
        "SELECT a.name, r.status, r.finished_at_ms, r.output
         FROM host_automation_runs r
         JOIN host_automations a ON a.id = r.automation_id
         WHERE r.agent_id = ?1
           AND r.output IS NOT NULL
           AND r.status IS NOT NULL
           AND r.finished_at_ms >= ?2
           AND r.automation_id NOT IN ({PLUGIN_OWNED})
           AND NOT EXISTS (SELECT 1 FROM host_automation_deletions d WHERE d.automation_id = r.automation_id)
         ORDER BY
           CASE r.status WHEN 'failed' THEN 0 WHEN 'skipped' THEN 1 ELSE 2 END,
           r.finished_at_ms DESC,
           r.sequence DESC
         LIMIT ?3"
    ))?;
    let max_runs = i64::try_from(MAX_RECENT_RUNS).unwrap_or(i64::MAX);
    let rows = stmt.query_map(params![agent.to_string(), since_ms, max_runs], |row| {
        Ok(RecentRunSummary {
            name: row.get(0)?,
            status: row.get(1)?,
            finished_at_ms: row.get(2)?,
            excerpt: row.get(3)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn classify_kind(has_check: bool, is_follow_up: bool, schedule: &AutomationSchedule) -> WatchKind {
    if has_check {
        WatchKind::CheckedWatch
    } else if is_follow_up {
        WatchKind::FollowUp
    } else {
        match schedule {
            AutomationSchedule::Once { .. } => WatchKind::OneTime,
            AutomationSchedule::Cron { .. } | AutomationSchedule::Interval { .. } => {
                WatchKind::Recurring
            }
        }
    }
}

fn schedule_label(schedule: &AutomationSchedule) -> String {
    match schedule {
        AutomationSchedule::Once { .. } => "once".to_owned(),
        AutomationSchedule::Cron {
            expression,
            timezone,
        } => format!("cron `{expression}` {timezone}"),
        AutomationSchedule::Interval {
            every_seconds,
            until,
        } => match until {
            Some(_) => format!("every {every_seconds}s (bounded)"),
            None => format!("every {every_seconds}s"),
        },
    }
}

fn format_local_time(at_ms: i64, zone: &TimeZone) -> String {
    Timestamp::from_millisecond(at_ms)
        .ok()
        .and_then(|ts| strtime::format("%Y-%m-%d %H:%M", &ts.to_zoned(zone.clone())).ok())
        .unwrap_or_else(|| "unknown time".to_owned())
}

fn format_age(now_ms: i64, at_ms: i64) -> String {
    let elapsed_s = now_ms.saturating_sub(at_ms).max(0) / 1_000;
    if elapsed_s < 60 {
        format!("{elapsed_s}s")
    } else if elapsed_s < 3_600 {
        format!("{}m", elapsed_s / 60)
    } else {
        format!("{}h", elapsed_s / 3_600)
    }
}

fn compact_text(text: &str, max_chars: usize) -> String {
    let single = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = single.chars();
    let kept: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let mut cut: String = kept.chars().take(max_chars.saturating_sub(1)).collect();
        cut.truncate(cut.trim_end().len());
        cut.push('…');
        cut
    } else {
        kept
    }
}

pub(crate) fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
