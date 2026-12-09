//! The state resolver (SPEC §10.1, §10.3): a pure function from a thread
//! and what is known around it to the state the view shows, why, and any
//! stale flags.
//!
//! Rules run in order from [`RULES`]. A rule may settle the state (and stop
//! the rules after it), force it, or add stale flags; stale flags never
//! change the state. Each later feature adds its rule fn and one line in
//! [`RULES`], and its fields to [`Context`].

use super::live::{self, Live};
use super::{ClaimedState, Thread, Time};
use serde::Serialize;

/// What the resolver knows besides the thread. Facts and live sessions
/// join this as their features land.
pub struct Context {
    pub now: Time,
    /// herdr's agents (SPEC §10.4); `None` when herdr didn't answer, and
    /// then no liveness rule applies.
    pub live: Option<Live>,
}

/// Why a state was forced to waiting on me (SPEC §10.3).
#[allow(dead_code)] // each variant lands with its rule
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    CiRed,
    ChangesRequested,
    Conflicted,
    TicketComment,
    GateFailedTwice,
    GateBlocked,
}

/// The five stale rules, numbered as in the spec (SPEC §10.3).
#[allow(dead_code)] // each variant lands with its rule
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StaleRule {
    /// 1: says agent working, no attached session working for 15 min.
    NoLiveSession,
    /// 2: says ready to close, some evidence not finished.
    ReadyButUnfinished,
    /// 3: says waiting on others, nothing changed for 3 working days.
    OthersQuiet,
    /// 4: a report names a PR the evidence doesn't hold.
    UnknownPr,
    /// 5: a passed gate predates the current commit or diff.
    GateOutdated,
}

/// One stale flag, with the few words the view shows for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stale {
    pub rule: StaleRule,
    pub why: String,
}

/// What the view shows for a thread.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub state: ClaimedState,
    pub reasons: Vec<Reason>,
    pub stale: Vec<Stale>,
}

enum Flow {
    Continue,
    Stop,
}

type Rule = fn(&Thread, &Context, &mut Resolved) -> Flow;

/// The rules, in the spec's order.
const RULES: &[Rule] = &[final_states, no_live_session];

pub fn resolve(thread: &Thread, ctx: &Context) -> Resolved {
    // Rule 3: without anything stronger, the newest report's claim stands.
    let claimed = thread
        .claim()
        .map(|c| c.state)
        .unwrap_or(ClaimedState::WaitingOnMe);
    let mut out = Resolved {
        state: claimed,
        reasons: Vec::new(),
        stale: Vec::new(),
    };
    for rule in RULES {
        if let Flow::Stop = rule(thread, ctx, &mut out) {
            break;
        }
    }
    out
}

/// Rule 1: done and parked are final; nothing after this rule applies.
fn final_states(_: &Thread, _: &Context, out: &mut Resolved) -> Flow {
    if out.state.is_final() {
        Flow::Stop
    } else {
        Flow::Continue
    }
}

/// How long a thread may say agent working with no working session.
const NO_LIVE_SESSION_AFTER: chrono::Duration = chrono::Duration::minutes(15);

/// Stale rule 1 (SPEC §10.4): the newest report says agent working, but
/// no attached session has been working in herdr for over 15 minutes.
/// The time counts from the newest of the report and the last time this
/// process saw an attached session working.
fn no_live_session(t: &Thread, ctx: &Context, out: &mut Resolved) -> Flow {
    let Some(live) = &ctx.live else {
        return Flow::Continue;
    };
    let Some(claim) = t.claim().filter(|c| c.state == ClaimedState::AgentWorking) else {
        return Flow::Continue;
    };
    let sessions = live::sessions(t);
    if sessions.iter().any(|s| live.working(s)) {
        return Flow::Continue;
    }
    let since = sessions
        .iter()
        .filter_map(|s| live.last_working(s))
        .fold(claim.at, |a, b| a.max(b));
    let quiet = ctx.now - since;
    if quiet > NO_LIVE_SESSION_AFTER {
        out.stale.push(Stale {
            rule: StaleRule::NoLiveSession,
            why: format!("says working, no live session for {}", span(quiet)),
        });
    }
    Flow::Continue
}

/// A duration in its largest whole unit: `16 min`, `2 h`, `3 d`.
fn span(d: chrono::Duration) -> String {
    match d.num_minutes() {
        m if m < 60 => format!("{m} min"),
        m if m < 24 * 60 => format!("{} h", m / 60),
        m => format!("{} d", m / (24 * 60)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::AgentRef;
    use crate::thread::live::Live;
    use crate::thread::{Author, Entry, Evidence};
    use crate::tui::socket::{AgentInfo, AgentStatus};

    fn at(s: &str) -> Time {
        chrono::DateTime::parse_from_rfc3339(&format!("2026-01-15T{s}:00+00:00")).unwrap()
    }

    fn session() -> AgentRef {
        AgentRef::parse("claude:abc").unwrap()
    }

    /// A thread whose report at `reported` claims `state`, with the
    /// session `claude:abc` attached.
    fn thread(state: ClaimedState, reported: &str) -> Thread {
        let by = Author::Session(session());
        let mut t = Thread::new("add-retry".into(), "Add retry".into(), at("06:00"));
        t.attach(Evidence::Session(session()), at(reported), &by);
        t.push(
            at(reported),
            &by,
            Entry::Report {
                state,
                waiting_on: None,
                progress: None,
                next: None,
                evidence: Vec::new(),
                reason: None,
            },
        );
        t
    }

    fn agent(status: AgentStatus) -> AgentInfo {
        AgentInfo {
            pane_id: "w1:p7".into(),
            kind: "claude".into(),
            session_id: "abc".into(),
            status,
        }
    }

    fn ctx(now: &str, live: Option<Live>) -> Context {
        Context { now: at(now), live }
    }

    fn rules(r: &Resolved) -> Vec<(StaleRule, &str)> {
        r.stale.iter().map(|s| (s.rule, s.why.as_str())).collect()
    }

    #[test]
    fn says_working_with_no_working_session_for_over_15_min_is_stale() {
        let t = thread(ClaimedState::AgentWorking, "07:00");
        let idle = Live::from_agents(&[agent(AgentStatus::Idle)], at("07:00"));
        let r = resolve(&t, &ctx("09:00", Some(idle)));
        assert_eq!(
            r.state,
            ClaimedState::AgentWorking,
            "stale never moves state"
        );
        assert_eq!(
            rules(&r),
            [(
                StaleRule::NoLiveSession,
                "says working, no live session for 2 h"
            )]
        );
    }

    #[test]
    fn a_working_session_keeps_it_fresh() {
        let t = thread(ClaimedState::AgentWorking, "07:00");
        let live = Live::from_agents(&[agent(AgentStatus::Working)], at("09:00"));
        assert!(resolve(&t, &ctx("09:00", Some(live))).stale.is_empty());
    }

    #[test]
    fn the_15_minutes_count_from_when_a_session_was_last_seen_working() {
        let t = thread(ClaimedState::AgentWorking, "07:00");
        let mut live = Live::from_agents(&[agent(AgentStatus::Working)], at("07:00"));
        live.update(&[agent(AgentStatus::Idle)], at("08:50"));
        assert!(resolve(&t, &ctx("09:05", Some(live.clone())))
            .stale
            .is_empty());
        let r = resolve(&t, &ctx("09:06", Some(live)));
        assert_eq!(
            rules(&r),
            [(
                StaleRule::NoLiveSession,
                "says working, no live session for 16 min"
            )]
        );
    }

    #[test]
    fn a_fresh_report_counts_as_working_and_a_gone_session_counts_as_not() {
        let t = thread(ClaimedState::AgentWorking, "08:50");
        let gone = Live::from_agents(&[], at("08:50"));
        assert!(resolve(&t, &ctx("09:00", Some(gone.clone())))
            .stale
            .is_empty());
        assert_eq!(
            rules(&resolve(&t, &ctx("11:00", Some(gone)))),
            [(
                StaleRule::NoLiveSession,
                "says working, no live session for 2 h"
            )]
        );
    }

    #[test]
    fn unknown_liveness_or_another_state_flags_nothing() {
        let t = thread(ClaimedState::AgentWorking, "07:00");
        assert!(resolve(&t, &ctx("09:00", None)).stale.is_empty());
        let t = thread(ClaimedState::WaitingOnMe, "07:00");
        let idle = Live::from_agents(&[agent(AgentStatus::Idle)], at("07:00"));
        assert!(resolve(&t, &ctx("09:00", Some(idle))).stale.is_empty());
    }
}
