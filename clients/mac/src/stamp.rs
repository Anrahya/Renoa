//! When lines were said, as the chats show it: a time between lines far
//! apart, and beside each agent the time of its chat's last timed line.

use chrono::{DateTime, Datelike as _, NaiveTime, TimeZone, Timelike as _};

/// One minute, one hour, and twenty-four hours in milliseconds.
const MINUTE_MS: i64 = 60 * 1000;
/// Lines at least this far apart get a time between them.
const GAP_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * GAP_MS;

/// How many days back a day goes by its name rather than its date.
const NAMED_DAYS: i64 = 6;

/// Whether a time goes between a line said at `before` and one said at
/// `at`: at the first line with a time, and wherever an hour or a midnight
/// passed between them.
pub fn separates<Tz: TimeZone>(before: Option<i64>, at: Option<i64>, zone: &Tz) -> bool {
    let Some(at) = at else {
        return false;
    };
    let Some(before) = before else {
        return true;
    };
    at - before >= GAP_MS || day(before, zone) != day(at, zone)
}

/// The time between lines: "Today 6:12 PM", "Yesterday 9:03 AM",
/// "Monday 6:12 PM", "3 Nov 6:12 PM" or, another year, "3 Nov 2025 6:12 PM".
pub fn long<Tz: TimeZone>(at_ms: i64, now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let Some(at) = local(at_ms, now) else {
        return String::new();
    };
    let clock = at.format("%-I:%M %p");
    match days_ago(&at, now) {
        0 => format!("Today {clock}"),
        1 => format!("Yesterday {clock}"),
        2..=NAMED_DAYS => format!("{} {clock}", at.format("%A")),
        _ if at.year() == now.year() => format!("{} {clock}", at.format("%-d %b")),
        _ => format!("{} {clock}", at.format("%-d %b %Y")),
    }
}

/// The time beside an agent: "6:12 PM", "Yesterday", "Monday", "3 Nov" or,
/// another year, "3 Nov 2025".
pub fn short<Tz: TimeZone>(at_ms: i64, now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let Some(at) = local(at_ms, now) else {
        return String::new();
    };
    match days_ago(&at, now) {
        0 => at.format("%-I:%M %p").to_string(),
        1 => "Yesterday".to_owned(),
        2..=NAMED_DAYS => at.format("%A").to_string(),
        _ if at.year() == now.year() => at.format("%-d %b").to_string(),
        _ => at.format("%-d %b %Y").to_string(),
    }
}

/// A time still to come: "Today 7:30 AM", "Tomorrow 6 PM",
/// "Thursday 6 PM", "14 Nov 9 AM" or, another year, "3 Jan 2027 9 AM". It
/// is for times ahead: one already past reads as today, whatever its day.
pub fn ahead<Tz: TimeZone>(at_ms: i64, now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let Some(at) = local(at_ms, now) else {
        return String::new();
    };
    let clock = clock(at.time());
    match (at.date_naive() - now.date_naive()).num_days().max(0) {
        0 => format!("Today {clock}"),
        1 => format!("Tomorrow {clock}"),
        2..=NAMED_DAYS => format!("{} {clock}", at.format("%A")),
        _ if at.year() == now.year() => format!("{} {clock}", at.format("%-d %b")),
        _ => format!("{} {clock}", at.format("%-d %b %Y")),
    }
}

/// Relative elapsed time shown after an agent's reply: "Just now",
/// "1 min ago" / "12 mins ago", "1 hr ago" / "5 hrs ago", or after 24 hours
/// the date ("3 Nov", or "3 Nov 2025" in another year).
pub fn ago<Tz: TimeZone>(at_ms: i64, now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let Some(at) = local(at_ms, now) else {
        return String::new();
    };
    let elapsed_ms = (now.timestamp_millis() - at_ms).max(0);
    if elapsed_ms < MINUTE_MS {
        "Just now".to_owned()
    } else if elapsed_ms < GAP_MS {
        let mins = elapsed_ms / MINUTE_MS;
        if mins == 1 {
            "1 min ago".to_owned()
        } else {
            format!("{mins} mins ago")
        }
    } else if elapsed_ms < DAY_MS {
        let hours = elapsed_ms / GAP_MS;
        if hours == 1 {
            "1 hr ago".to_owned()
        } else {
            format!("{hours} hrs ago")
        }
    } else if at.year() == now.year() {
        at.format("%-d %b").to_string()
    } else {
        at.format("%-d %b %Y").to_string()
    }
}

/// A day as the app writes it in a sentence: "3 November" or, another
/// year, "24 December 2025".
pub fn date<Tz: TimeZone>(at_ms: i64, now: &DateTime<Tz>) -> Option<String>
where
    Tz::Offset: std::fmt::Display,
{
    let at = local(at_ms, now)?;
    Some(if at.year() == now.year() {
        at.format("%-d %B").to_string()
    } else {
        at.format("%-d %B %Y").to_string()
    })
}

/// A time of day as the app writes it: "6:30 PM", or "7 PM" on the hour.
pub fn clock(time: NaiveTime) -> String {
    if time.minute() == 0 {
        time.format("%-I %p").to_string()
    } else {
        time.format("%-I:%M %p").to_string()
    }
}

fn local<Tz: TimeZone>(at_ms: i64, now: &DateTime<Tz>) -> Option<DateTime<Tz>> {
    now.timezone().timestamp_millis_opt(at_ms).single()
}

/// How many midnights passed between `at` and `now`; a time ahead of `now`,
/// from a clock running fast, is today.
fn days_ago<Tz: TimeZone>(at: &DateTime<Tz>, now: &DateTime<Tz>) -> i64 {
    (now.date_naive() - at.date_naive()).num_days().max(0)
}

fn day<Tz: TimeZone>(at_ms: i64, zone: &Tz) -> Option<chrono::NaiveDate> {
    zone.timestamp_millis_opt(at_ms)
        .single()
        .map(|at| at.date_naive())
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, TimeZone as _};

    use super::{ago, ahead, long, separates, short};

    const MINUTE_MS: i64 = 60_000;

    fn zone() -> FixedOffset {
        FixedOffset::east_opt(5 * 3600 + 1800).expect("India's offset")
    }

    /// Unix milliseconds of the given local time in `zone()`.
    fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> i64 {
        zone()
            .with_ymd_and_hms(year, month, day, hour, minute, 0)
            .single()
            .expect("a real time")
            .timestamp_millis()
    }

    #[test]
    fn a_time_goes_before_the_first_line_and_after_an_hour_or_a_midnight() {
        let zone = zone();
        let evening = at(2026, 11, 9, 18, 12);
        assert!(separates(None, Some(evening), &zone));
        assert!(!separates(None, None, &zone), "a line with no time yet");
        assert!(!separates(
            Some(evening),
            Some(evening + 59 * MINUTE_MS),
            &zone
        ));
        assert!(separates(
            Some(evening),
            Some(evening + 60 * MINUTE_MS),
            &zone
        ));
        let late = at(2026, 11, 9, 23, 50);
        assert!(separates(Some(late), Some(late + 20 * MINUTE_MS), &zone));
    }

    #[test]
    fn a_time_names_the_day_as_near_as_it_is() {
        let now = zone()
            .with_ymd_and_hms(2026, 11, 9, 20, 0, 0)
            .single()
            .expect("now");
        let said = |at: i64| (long(at, &now), short(at, &now));
        let pair = |long: &str, short: &str| (long.to_owned(), short.to_owned());
        assert_eq!(
            said(at(2026, 11, 9, 18, 12)),
            pair("Today 6:12 PM", "6:12 PM")
        );
        assert_eq!(
            said(at(2026, 11, 8, 9, 3)),
            pair("Yesterday 9:03 AM", "Yesterday")
        );
        assert_eq!(
            said(at(2026, 11, 3, 18, 12)),
            pair("Tuesday 6:12 PM", "Tuesday")
        );
        assert_eq!(
            said(at(2026, 11, 2, 18, 12)),
            pair("2 Nov 6:12 PM", "2 Nov")
        );
        assert_eq!(
            said(at(2025, 11, 3, 18, 12)),
            pair("3 Nov 2025 6:12 PM", "3 Nov 2025")
        );
        let ahead = at(2026, 11, 9, 20, 5);
        assert_eq!(
            said(ahead),
            pair("Today 8:05 PM", "8:05 PM"),
            "a fast clock is today"
        );
    }

    #[test]
    fn a_time_to_come_names_its_day_as_near_as_it_is() {
        let now = zone()
            .with_ymd_and_hms(2026, 11, 9, 20, 0, 0)
            .single()
            .expect("now");
        for (when, said) in [
            (at(2026, 11, 9, 21, 30), "Today 9:30 PM"),
            (at(2026, 11, 10, 7, 30), "Tomorrow 7:30 AM"),
            (at(2026, 11, 12, 18, 0), "Thursday 6 PM"),
            (at(2026, 11, 15, 18, 0), "Sunday 6 PM"),
            (at(2026, 11, 16, 9, 0), "16 Nov 9 AM"),
            (at(2027, 1, 3, 9, 0), "3 Jan 2027 9 AM"),
            (at(2026, 11, 9, 19, 59), "Today 7:59 PM"),
            (at(2026, 11, 8, 23, 0), "Today 11 PM"),
        ] {
            assert_eq!(ahead(when, &now), said);
        }
    }

    #[test]
    fn a_day_in_a_sentence_names_the_year_only_when_another() {
        let now = chrono::Utc.with_ymd_and_hms(2026, 11, 9, 12, 0, 0).unwrap();
        let at = |year, month, day| {
            chrono::Utc
                .with_ymd_and_hms(year, month, day, 8, 0, 0)
                .unwrap()
                .timestamp_millis()
        };
        assert_eq!(
            super::date(at(2026, 11, 3), &now).as_deref(),
            Some("3 November")
        );
        assert_eq!(
            super::date(at(2025, 12, 24), &now).as_deref(),
            Some("24 December 2025")
        );
    }

    #[test]
    fn relative_reply_stamp_counts_minutes_hours_and_falls_back_to_date_after_24h() {
        let now = zone()
            .with_ymd_and_hms(2026, 11, 9, 20, 0, 0)
            .single()
            .expect("now");
        let now_ms = now.timestamp_millis();
        for (at_ms, expected) in [
            (now_ms + 30_000, "Just now"),
            (now_ms - 59_999, "Just now"),
            (now_ms - 60_000, "1 min ago"),
            (now_ms - 14 * MINUTE_MS, "14 mins ago"),
            (now_ms - 59 * MINUTE_MS, "59 mins ago"),
            (now_ms - 60 * MINUTE_MS, "1 hr ago"),
            (now_ms - 23 * 60 * MINUTE_MS, "23 hrs ago"),
            (now_ms - 24 * 60 * MINUTE_MS, "8 Nov"),
            (at(2025, 12, 24, 10, 0), "24 Dec 2025"),
        ] {
            assert_eq!(ago(at_ms, &now), expected);
        }
    }
}
