//! The CLI's wall clock. Every timestamp the thread verbs write comes from
//! [`now`], so tests fix time with `FEEDR_NOW` instead of racing the real one.

use super::Time;
use anyhow::{anyhow, Result};

/// Fixes the CLI's clock, as an RFC 3339 time (`2026-12-09T10:00:00+11:00`).
/// For tests and scripted replays; not shown in help.
pub const NOW_ENV: &str = "FEEDR_NOW";

/// The time to stamp: `FEEDR_NOW` when set, else the local time to the
/// second. A `FEEDR_NOW` that doesn't parse is an error, not a silent
/// fallback to the real clock.
pub fn now() -> Result<Time> {
    match std::env::var(NOW_ENV).ok().filter(|v| !v.is_empty()) {
        Some(raw) => parse(&raw),
        None => Ok(chrono::Local::now().fixed_offset().with_nanosecond_zero()),
    }
}

fn parse(raw: &str) -> Result<Time> {
    chrono::DateTime::parse_from_rfc3339(raw.trim())
        .map_err(|e| anyhow!("{NOW_ENV} must be an RFC 3339 time, got \"{raw}\": {e}"))
}

trait NanosecondZero {
    fn with_nanosecond_zero(self) -> Self;
}

impl NanosecondZero for Time {
    fn with_nanosecond_zero(self) -> Self {
        use chrono::Timelike;
        self.with_nanosecond(0).unwrap_or(self)
    }
}

/// How long ago `then` was, as feedr shows ages (SPEC §10.2): `now`,
/// `5m`, `2h`, `3d`, `2w`, in the largest whole unit.
pub fn age(now: Time, then: Time) -> String {
    span(now - then)
}

/// A duration in the same units as [`age`].
pub fn span(d: chrono::Duration) -> String {
    let mins = d.num_minutes().max(0);
    match mins {
        0 => "now".into(),
        1..=59 => format!("{mins}m"),
        60..=1439 => format!("{}h", mins / 60),
        1440..=20159 => format!("{}d", mins / 1440),
        _ => format!("{}w", mins / 10080),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Time {
        chrono::DateTime::parse_from_rfc3339(s).unwrap()
    }

    #[test]
    fn an_rfc3339_time_parses_with_its_offset() {
        let t = parse("2026-12-09T10:00:00+11:00").unwrap();
        assert_eq!(t.to_rfc3339(), "2026-12-09T10:00:00+11:00");
    }

    #[test]
    fn a_bad_time_names_the_variable() {
        let e = parse("yesterday").unwrap_err().to_string();
        assert!(e.contains("FEEDR_NOW"), "{e}");
    }

    #[test]
    fn ages_read_in_the_largest_whole_unit() {
        let now = t("2026-01-15T09:00:00+00:00");
        for (then, want) in [
            ("2026-01-15T08:59:30+00:00", "now"),
            ("2026-01-15T08:55:00+00:00", "5m"),
            ("2026-01-15T07:00:00+00:00", "2h"),
            ("2026-01-12T09:00:00+00:00", "3d"),
            ("2025-12-25T09:00:00+00:00", "3w"),
            ("2026-01-15T10:00:00+00:00", "now"),
        ] {
            assert_eq!(age(now, t(then)), want, "{then}");
        }
    }
}
