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

#[cfg(test)]
mod tests {
    use super::*;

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
}
