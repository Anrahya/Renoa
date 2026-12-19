use super::{
    AutomationError, AutomationSchedule, AutomationSpec,
    check::{MAX_CHECK_SCRIPT_BYTES, MAX_COOLDOWN_SECONDS},
    cron::{Cron, MIN_CHECK_GAP_MINUTES, MIN_GAP_MINUTES},
};
use jiff::{Timestamp, tz::TimeZone};

/// Shortest allowed cadence for checked interval schedules.
pub(super) const MIN_INTERVAL_SECONDS: u32 = 5;
/// Longest allowed cadence for checked interval schedules.
pub(super) const MAX_INTERVAL_SECONDS: u32 = 3_600;

impl AutomationSpec {
    pub(super) const fn min_cron_gap_minutes(&self) -> u32 {
        if self.check.is_some() {
            MIN_CHECK_GAP_MINUTES
        } else {
            MIN_GAP_MINUTES
        }
    }

    pub(super) fn validate(&self, now_ms: i64) -> Result<(), AutomationError> {
        if self.name.trim().is_empty()
            || self.name.len() > 512
            || self.prompt.trim().is_empty()
            || self.prompt.len() > 32768
        {
            return Err(AutomationError::Invalid(
                "name and standing task must be nonempty and bounded".to_owned(),
            ));
        }
        if let Some(check) = &self.check {
            if check.script.trim().is_empty() || check.script.len() > MAX_CHECK_SCRIPT_BYTES {
                return Err(AutomationError::Invalid(format!(
                    "check script must be nonempty and at most {MAX_CHECK_SCRIPT_BYTES} bytes"
                )));
            }
            if check.cooldown_seconds > MAX_COOLDOWN_SECONDS {
                return Err(AutomationError::Invalid(format!(
                    "check cooldown_seconds must be at most {MAX_COOLDOWN_SECONDS}"
                )));
            }
        }
        if matches!(self.schedule, AutomationSchedule::Interval { .. }) && self.check.is_none() {
            return Err(AutomationError::Invalid(
                "interval schedules require a check script so they run at 0 tokens between wakes"
                    .to_owned(),
            ));
        }
        self.schedule
            .next_after_with_min_gap(now_ms, self.min_cron_gap_minutes())?;
        Ok(())
    }
}

impl AutomationSchedule {
    pub(super) fn first_due_with_min_gap(
        &self,
        now_ms: i64,
        enabled: bool,
        min_gap_minutes: u32,
    ) -> Result<i64, AutomationError> {
        let due = self.next_after_with_min_gap(now_ms, min_gap_minutes)?;
        if enabled && matches!(self, Self::Once { .. }) && due <= now_ms {
            return Err(AutomationError::Invalid(
                "one-time schedules must be in the future when armed".to_owned(),
            ));
        }
        if enabled && let Some(until_ms) = self.until_ms()? {
            if until_ms <= now_ms {
                return Err(AutomationError::Invalid(
                    "interval until timestamp must be in the future when armed".to_owned(),
                ));
            }
            if due >= until_ms {
                return Err(AutomationError::Invalid(
                    "interval until timestamp must be strictly more than one interval in the future when armed"
                        .to_owned(),
                ));
            }
        }
        Ok(due)
    }

    /// Optional auto-disarm cutoff in Unix milliseconds for `Interval` schedules.
    pub(super) fn until_ms(&self) -> Result<Option<i64>, AutomationError> {
        let Self::Interval {
            until: Some(until), ..
        } = self
        else {
            return Ok(None);
        };
        parse_timestamp_ms(until, "interval until timestamp").map(Some)
    }

    /// How late a run due at `due_ms` may start before it is skipped: half the
    /// gap to the schedule's next run, so a late run never lands nearer the
    /// next occurrence than its own. A one-time run always runs, however late;
    /// interval schedules are always check-gated and never admitted through the
    /// ordinary schedule path.
    pub(super) fn skip_after_ms(&self, due_ms: i64) -> Result<Option<i64>, AutomationError> {
        match self {
            Self::Once { .. } | Self::Interval { .. } => Ok(None),
            Self::Cron { .. } => Ok(Some((self.next_after(due_ms)? - due_ms) / 2)),
        }
    }

    /// A run's due time as its context line shows it: the local hour and
    /// minute with the zone's abbreviation for cron, UTC seconds for interval.
    /// A one-time run's time is in its own task, so it has none.
    pub(super) fn due_label(&self, due_ms: i64) -> Result<Option<String>, AutomationError> {
        match self {
            Self::Once { .. } => Ok(None),
            Self::Cron { timezone, .. } => Ok(Some(
                Timestamp::from_millisecond(due_ms)?
                    .to_zoned(zone(timezone)?)
                    .strftime("%H:%M %Z")
                    .to_string(),
            )),
            Self::Interval { .. } => Ok(Some(
                Timestamp::from_millisecond(due_ms)?
                    .to_zoned(TimeZone::UTC)
                    .strftime("%H:%M:%S UTC")
                    .to_string(),
            )),
        }
    }

    pub(super) fn next_after(&self, now_ms: i64) -> Result<i64, AutomationError> {
        self.next_after_with_min_gap(now_ms, MIN_GAP_MINUTES)
    }

    pub(super) fn next_after_with_min_gap(
        &self,
        now_ms: i64,
        min_gap_minutes: u32,
    ) -> Result<i64, AutomationError> {
        if now_ms < 0 {
            return Err(AutomationError::Invalid(
                "time must follow the Unix epoch".to_owned(),
            ));
        }
        match self {
            Self::Once { at } => parse_timestamp_ms(at, "one-time timestamp"),
            Self::Cron {
                expression,
                timezone,
            } => Ok(Cron::parse_with_min_gap(expression, min_gap_minutes)?
                .next_after(&zone(timezone)?, Timestamp::from_millisecond(now_ms)?)?
                .as_millisecond()),
            Self::Interval {
                every_seconds,
                until,
            } => {
                if !(MIN_INTERVAL_SECONDS..=MAX_INTERVAL_SECONDS).contains(every_seconds) {
                    return Err(AutomationError::Invalid(format!(
                        "interval every_seconds must be between {MIN_INTERVAL_SECONDS} and {MAX_INTERVAL_SECONDS}"
                    )));
                }
                if let Some(until) = until {
                    parse_timestamp_ms(until, "interval until timestamp")?;
                }
                let step_ms = i64::from(*every_seconds) * 1_000;
                now_ms.checked_add(step_ms).ok_or_else(|| {
                    AutomationError::Invalid("interval timestamp overflow".to_owned())
                })
            }
        }
    }
}

fn parse_timestamp_ms(value: &str, label: &str) -> Result<i64, AutomationError> {
    if value.len() > 128 {
        return Err(AutomationError::Invalid(format!("{label} is too long")));
    }
    let due = value.parse::<Timestamp>()?.as_millisecond();
    if due < 0 {
        return Err(AutomationError::Invalid(format!(
            "{label} must follow the Unix epoch"
        )));
    }
    Ok(due)
}

fn zone(name: &str) -> Result<TimeZone, AutomationError> {
    TimeZone::get(name).map_err(|_| {
        AutomationError::Invalid(format!(
            "timezone \"{name}\" is not an IANA timezone name; use one like \"Asia/Kolkata\" or \"America/New_York\""
        ))
    })
}
