//! Validated quiet-hours value types and policy decisions for [`super`].

use std::fmt;

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, MapAccess, Visitor},
};

pub(super) const HOURS_PER_DAY: usize = 24;
pub(super) const HOURS_PER_DAY_U8: u8 = 24;

/// Fallback quiet window for steady heartbeat scheduling before enough owner
/// history accumulates (`22:00-08:00`, preserving the `08:00-22:00` waking day).
pub(crate) const DEFAULT_HEARTBEAT_QUIET: HourWindow = HourWindow {
    start_hour: 22,
    end_hour: 8,
};

/// A validated half-open local hour window `[start_hour, end_hour)` modulo 24.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HourWindow {
    start_hour: u8,
    end_hour: u8,
}

impl HourWindow {
    /// Builds a validated window with distinct hours in `0..24`.
    pub(crate) const fn try_new(start_hour: u8, end_hour: u8) -> Result<Self, &'static str> {
        if start_hour >= HOURS_PER_DAY_U8 || end_hour >= HOURS_PER_DAY_U8 {
            return Err("quiet_hours start_hour and end_hour must be integers from 0 to 23");
        }
        if start_hour == end_hour {
            return Err("quiet_hours start_hour and end_hour must differ");
        }
        Ok(Self {
            start_hour,
            end_hour,
        })
    }

    pub(crate) const fn start_hour(self) -> u8 {
        self.start_hour
    }

    pub(crate) const fn end_hour(self) -> u8 {
        self.end_hour
    }

    /// Whether `hour` (`0..24`) falls inside `[start_hour, end_hour)`, handling
    /// midnight wrap-around (`start_hour > end_hour`).
    pub(crate) const fn contains(self, hour: u8) -> bool {
        if self.start_hour < self.end_hour {
            hour >= self.start_hour && hour < self.end_hour
        } else {
            hour >= self.start_hour || hour < self.end_hour
        }
    }

    /// Length in hours of the complementary waking period `[end_hour, start_hour)`.
    pub(crate) const fn waking_span(self) -> u8 {
        (self.start_hour + HOURS_PER_DAY_U8 - self.end_hour) % HOURS_PER_DAY_U8
    }

    /// Sorted, deduplicated waking hours starting at `end_hour` and advancing
    /// by `step_hours` while strictly inside the waking span.
    pub(crate) fn waking_hours_with_step(self, step_hours: u8) -> Vec<u8> {
        if step_hours == 0 {
            return Vec::new();
        }
        if step_hours >= HOURS_PER_DAY_U8 {
            return vec![self.end_hour];
        }
        let span = self.waking_span();
        let mut hours = Vec::new();
        let mut offset = 0_u8;
        while offset < span {
            hours.push((self.end_hour + offset) % HOURS_PER_DAY_U8);
            offset = offset.saturating_add(step_hours);
        }
        hours.sort_unstable();
        hours.dedup();
        hours
    }

    pub(crate) fn format_range(self) -> String {
        format!("{:02}:00-{:02}:00", self.start_hour, self.end_hour)
    }
}

/// Configured quiet-hours policy in `renoa.owner` settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum QuietPolicy {
    #[default]
    Auto,
    Off,
    Fixed(HourWindow),
}

#[derive(Serialize)]
struct WireHourWindow {
    start_hour: u8,
    end_hour: u8,
}

impl Serialize for QuietPolicy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Auto => serializer.serialize_str("auto"),
            Self::Off => serializer.serialize_str("off"),
            Self::Fixed(window) => WireHourWindow {
                start_hour: window.start_hour(),
                end_hour: window.end_hour(),
            }
            .serialize(serializer),
        }
    }
}

const POLICY_EXPECTATION: &str =
    "\"auto\", \"off\", or {\"start_hour\": 0..23, \"end_hour\": 0..23}";

struct QuietPolicyVisitor;

impl<'de> Visitor<'de> for QuietPolicyVisitor {
    type Value = QuietPolicy;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(POLICY_EXPECTATION)
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        match value {
            "auto" => Ok(QuietPolicy::Auto),
            "off" => Ok(QuietPolicy::Off),
            _ => Err(E::custom(format!(
                "quiet_hours must be {POLICY_EXPECTATION}"
            ))),
        }
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut start_hour: Option<u8> = None;
        let mut end_hour: Option<u8> = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "start_hour" => {
                    if start_hour.replace(map.next_value()?).is_some() {
                        return Err(de::Error::duplicate_field("start_hour"));
                    }
                }
                "end_hour" => {
                    if end_hour.replace(map.next_value()?).is_some() {
                        return Err(de::Error::duplicate_field("end_hour"));
                    }
                }
                unknown => {
                    return Err(de::Error::unknown_field(
                        unknown,
                        &["start_hour", "end_hour"],
                    ));
                }
            }
        }
        let start = start_hour.ok_or_else(|| de::Error::missing_field("start_hour"))?;
        let end = end_hour.ok_or_else(|| de::Error::missing_field("end_hour"))?;
        HourWindow::try_new(start, end)
            .map(QuietPolicy::Fixed)
            .map_err(de::Error::custom)
    }
}

impl<'de> Deserialize<'de> for QuietPolicy {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(QuietPolicyVisitor)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowSource {
    Configured,
    Learned,
    DefaultFallback,
}

impl WindowSource {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Configured => "configured",
            Self::Learned => "learned",
            Self::DefaultFallback => "default fallback",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AwakeReason {
    PolicyOff,
    InsufficientHistory,
    OutsideQuietWindow,
    RecentActivity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QuietDecision {
    Awake {
        reason: AwakeReason,
        window: Option<(HourWindow, WindowSource)>,
    },
    Quiet {
        window: HourWindow,
        source: WindowSource,
    },
}

impl QuietDecision {
    pub(crate) const fn is_quiet(self) -> bool {
        matches!(self, Self::Quiet { .. })
    }
}
