//! Helpers the thread modules' unit tests share.

use super::Time;
use crate::tui::socket::{AgentInfo, AgentStatus};
use serde_json::Value;

/// An RFC 3339 time.
pub fn t(s: &str) -> Time {
    chrono::DateTime::parse_from_rfc3339(s).unwrap()
}

/// `hh:mm` on 2026-01-15, UTC.
pub fn at(hhmm: &str) -> Time {
    t(&format!("2026-01-15T{hhmm}:00+00:00"))
}

/// The fixed time the puller's source tests pull at.
pub fn now() -> Time {
    t("2026-12-09T10:00:00+11:00")
}

/// A JSON response from `src/thread/puller/fixtures`.
pub fn fixture(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/thread/puller/fixtures")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// A `claude` agent herdr has in `pane`, running `session`.
pub fn claude_agent(pane: &str, session: &str, status: AgentStatus) -> AgentInfo {
    AgentInfo {
        pane_id: pane.into(),
        kind: "claude".into(),
        session_id: session.into(),
        status,
    }
}
