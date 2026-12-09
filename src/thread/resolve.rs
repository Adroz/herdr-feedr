//! The state resolver (SPEC §10.1, §10.3): a pure function from a thread
//! and what is known around it to the state the view shows, why, and any
//! stale flags.
//!
//! Rules run in order from [`RULES`]. A rule may settle the state (and stop
//! the rules after it), force it, or add stale flags; stale flags never
//! change the state. Each later feature adds its rule fn and one line in
//! [`RULES`], and its fields to [`Context`].

use super::{ClaimedState, Thread, Time};
use serde::Serialize;

/// What the resolver knows besides the thread. Facts and live sessions
/// join this as their features land.
pub struct Context {
    #[allow(dead_code)] // read by the stale rules (SPEC §10.3-4)
    pub now: Time,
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
const RULES: &[Rule] = &[final_states];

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
