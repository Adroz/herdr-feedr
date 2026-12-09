//! The state resolver (SPEC §10.1, §10.3): a pure function from a thread
//! and what is known around it to the state the view shows, why, and any
//! stale flags.
//!
//! Rules run in order from [`RULES`]. A rule may settle the state (and stop
//! the rules after it), force it, or add stale flags; stale flags never
//! change the state. Each later feature adds its rule fn and one line in
//! [`RULES`], and its fields to [`Context`].

use super::facts::{self, CiStatus, DeployResult, Fact, FactsCache, PrState, ReviewDecision};
use super::gate;
use super::live::Live;
use super::{ClaimedState, Entry, Evidence, LogEntry, Thread, Time};
use serde::Serialize;

/// What the resolver knows besides the thread.
pub struct Context<'a> {
    pub now: Time,
    /// The puller's facts cache (SPEC §10.3).
    pub facts: &'a FactsCache,
    /// herdr's agents (SPEC §10.4); `None` when herdr didn't answer, and
    /// then no liveness rule applies.
    pub live: Option<Live>,
}

/// How long a waiting-on-others thread may go without change before it is
/// stale (rule 3), in working days.
pub const QUIET_WORKING_DAYS: i64 = 3;

/// Why a state was forced to waiting on me (SPEC §10.3).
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

impl Reason {
    /// The few words the view and errors show for it.
    pub fn text(self) -> &'static str {
        match self {
            Reason::CiRed => "CI red",
            Reason::ChangesRequested => "changes requested",
            Reason::Conflicted => "conflicted",
            Reason::TicketComment => "ticket comment",
            Reason::GateFailedTwice => "gate failed twice",
            Reason::GateBlocked => "gate blocked",
        }
    }
}

/// The five stale rules, numbered as in the spec (SPEC §10.3).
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
    /// Nothing checks the thread's report: it has no PR, ticket or deploy,
    /// or every one is unverified (its source can't pull, SPEC §10.3).
    pub unverified: bool,
}

pub(super) enum Flow {
    Continue,
    Stop,
}

pub(super) type Rule = fn(&Thread, &Context, &mut Resolved) -> Flow;

/// The rules, in the spec's order.
const RULES: &[Rule] = &[
    final_states,
    forced_by_facts,
    gate::forced_by_gate,
    no_live_session,
    ready_but_unfinished,
    others_quiet,
    unknown_pr,
    gate::gate_outdated,
];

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
        unverified: false,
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

/// Rule 2: facts that need me force waiting on me, whatever the report
/// says. Also marks a thread with nothing to check as unverified.
fn forced_by_facts(t: &Thread, ctx: &Context, out: &mut Resolved) -> Flow {
    out.unverified = facts::checkable(t).all(|ev| ctx.facts.unverified(ev).is_some());
    for reason in facts_reasons(t, ctx) {
        if !out.reasons.contains(&reason) {
            out.reasons.push(reason);
        }
    }
    if !out.reasons.is_empty() {
        // Show them in a fixed order, whatever order the evidence is in.
        out.reasons.sort_by_key(|r| *r as u8);
        out.state = ClaimedState::WaitingOnMe;
    }
    Flow::Continue
}

/// The facts that force waiting on me, in the spec's order, without
/// repeats. Only facts on open PRs (and on cards) count.
pub fn facts_reasons(t: &Thread, ctx: &Context) -> Vec<Reason> {
    let mut reasons = Vec::new();
    for ev in facts::checkable(t) {
        let Some(entry) = ctx.facts.get(ev) else {
            continue;
        };
        if matches!(entry.pr_state(), Some(PrState::Merged | PrState::Closed)) {
            continue;
        }
        for f in &entry.facts {
            let reason = match f {
                Fact::Ci {
                    status: CiStatus::Red,
                } => Reason::CiRed,
                Fact::Review {
                    decision: Some(ReviewDecision::ChangesRequested),
                    ..
                } => Reason::ChangesRequested,
                Fact::Merge { conflicted: true } => Reason::Conflicted,
                Fact::CommentForMe { .. } => Reason::TicketComment,
                _ => continue,
            };
            if !reasons.contains(&reason) {
                reasons.push(reason);
            }
        }
    }
    reasons.sort_by_key(|r| *r as u8);
    reasons
}

fn claimed(t: &Thread) -> Option<ClaimedState> {
    t.claim().map(|c| c.state)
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
    let sessions = t.sessions();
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
            why: format!(
                "says working, no live session for {}",
                super::clock::span(quiet)
            ),
        });
    }
    Flow::Continue
}

/// Stale rule 2: the report says ready to close, but a PR is still open,
/// a card is outside a done section, or a deploy failed, is still running
/// or is missing from CI. The why lists each.
fn ready_but_unfinished(t: &Thread, ctx: &Context, out: &mut Resolved) -> Flow {
    if claimed(t) != Some(ClaimedState::ReadyToClose) {
        return Flow::Continue;
    }
    let mut open_prs = Vec::new();
    let mut rest = Vec::new();
    for ev in facts::checkable(t) {
        rest.extend(unfinished_deploy(ev, ctx.facts));
        let Some(entry) = ctx.facts.get(ev) else {
            continue;
        };
        if entry.pr_state() == Some(PrState::Open) {
            if let Evidence::Pr { number, .. } = ev {
                open_prs.push(format!("#{number}"));
            }
        }
        for f in &entry.facts {
            if let Fact::Section { name, done: false } = f {
                rest.push(format!("{ev} in {name}"));
            }
        }
    }
    let mut parts = match open_prs.as_slice() {
        [] => Vec::new(),
        [one] => vec![format!("PR {one} still open")],
        many => vec![format!("{} PRs still open", many.len())],
    };
    parts.extend(rest);
    if !parts.is_empty() {
        out.stale.push(Stale {
            rule: StaleRule::ReadyButUnfinished,
            why: format!("says ready, {}", parts.join(", ")),
        });
    }
    Flow::Continue
}

/// What is unfinished about a deploy the thread holds (SPEC §10.7): it
/// failed, was canceled or is still running, or CI has pulled and doesn't
/// have it. Unverified, or before CI's first pull, says nothing.
fn unfinished_deploy(ev: &Evidence, cache: &FactsCache) -> Option<String> {
    let Evidence::Deploy { pipeline, build } = ev else {
        return None;
    };
    if cache.unverified(ev).is_some() {
        return None;
    }
    let what = match cache.get(ev) {
        None if cache.pulled(ev) => "missing",
        None => return None,
        Some(e) => {
            let result = e.facts.iter().find_map(|f| match f {
                Fact::Deploy { result, .. } => Some(*result),
                _ => None,
            })?;
            match result {
                DeployResult::Passed => return None,
                other => other.as_str(),
            }
        }
    };
    Some(format!("deploy {pipeline}/{build} {what}"))
}

/// Stale rule 3: the report says waiting on others, and nothing has
/// changed (no log entry, no evidence activity) for 3 working days.
fn others_quiet(t: &Thread, ctx: &Context, out: &mut Resolved) -> Flow {
    if claimed(t) != Some(ClaimedState::WaitingOnOthers) {
        return Flow::Continue;
    }
    let log = t.entries().map(|s| s.at);
    let attached = t.evidence.iter().map(|a| a.attached_at);
    let activity = facts::checkable(t).filter_map(|ev| ctx.facts.get(ev)?.updated_at);
    let Some(last) = log.chain(attached).chain(activity).max() else {
        return Flow::Continue;
    };
    let days = working_days_between(last, ctx.now);
    if days >= QUIET_WORKING_DAYS {
        out.stale.push(Stale {
            rule: StaleRule::OthersQuiet,
            why: format!("no change for {days} working days"),
        });
    }
    Flow::Continue
}

/// Whole working days (Monday to Friday, 24 h each) from `from` to `to`,
/// counted in `to`'s offset.
pub fn working_days_between(from: Time, to: Time) -> i64 {
    use chrono::{Datelike, Weekday};
    if to <= from {
        return 0;
    }
    let from = from.with_timezone(to.offset());
    let mut secs = 0i64;
    let mut cur = from;
    while cur < to {
        let next_midnight = (cur.date_naive() + chrono::Duration::days(1))
            .and_hms_opt(0, 0, 0)
            .and_then(|d| d.and_local_timezone(*to.offset()).single())
            .unwrap_or(to);
        let end = next_midnight.min(to);
        if !matches!(cur.weekday(), Weekday::Sat | Weekday::Sun) {
            secs += (end - cur).num_seconds();
        }
        cur = end;
    }
    secs / 86_400
}

/// Stale rule 4: the newest report names a PR the evidence doesn't hold.
fn unknown_pr(t: &Thread, _: &Context, out: &mut Resolved) -> Flow {
    let Some(text) = newest_report_text(t) else {
        return Flow::Continue;
    };
    let held: Vec<(&str, u64)> = t
        .evidence
        .iter()
        .filter_map(|a| match &a.evidence {
            Evidence::Pr { repo, number } => Some((repo.as_str(), *number)),
            _ => None,
        })
        .collect();
    for (repo, n) in pr_mentions(&text) {
        let ok = held
            .iter()
            .any(|(r, m)| *m == n && repo.as_deref().is_none_or(|x| x.eq_ignore_ascii_case(r)));
        if !ok {
            out.stale.push(Stale {
                rule: StaleRule::UnknownPr,
                why: format!("names PR #{n}, not in evidence"),
            });
            break;
        }
    }
    Flow::Continue
}

/// The narrative of the newest report: who it waits on, progress, next.
fn newest_report_text(t: &Thread) -> Option<String> {
    t.log
        .iter()
        .rev()
        .filter_map(LogEntry::known)
        .find_map(|s| match &s.entry {
            Entry::Report {
                waiting_on,
                progress,
                next,
                ..
            } => {
                let parts: Vec<&str> = [waiting_on, progress, next]
                    .into_iter()
                    .filter_map(|x| x.as_deref())
                    .collect();
                Some(parts.join(" "))
            }
            _ => None,
        })
}

/// The PRs a text names: GitHub PR URLs, `owner/repo#N`, and `PR #N` /
/// `PR#N` (any case). A bare `#N` is not a PR: it could be anything.
pub fn pr_mentions(text: &str) -> Vec<(Option<String>, u64)> {
    let mut out = Vec::new();
    for word in text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')')) {
        let word = word.trim_end_matches(['.', ':', '!', '?']);
        if word.starts_with("https://github.com/") {
            if let Ok(Evidence::Pr { repo, number }) = word.parse() {
                out.push((Some(repo), number));
            }
        } else if let Some((repo, n)) = word.split_once('#') {
            let Ok(n) = n.parse::<u64>() else { continue };
            if repo.eq_ignore_ascii_case("pr") {
                out.push((None, n));
            } else if repo.split('/').count() == 2 && !repo.starts_with('/') && !repo.ends_with('/')
            {
                out.push((Some(repo.to_string()), n));
            }
        }
    }
    // `PR #12`: the number is its own word after "PR".
    let words: Vec<&str> = text.split_whitespace().collect();
    for pair in words.windows(2) {
        if pair[0].eq_ignore_ascii_case("pr") {
            let n = pair[1].trim_start_matches('#');
            if pair[1].starts_with('#') {
                if let Ok(n) = n.trim_end_matches(['.', ',', ':', ';', ')']).parse() {
                    out.push((None, n));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::AgentRef;
    use crate::thread::live::Live;
    use crate::thread::test_support::{at, claude_agent, t};
    use crate::thread::{Author, Entry, Evidence};
    use crate::tui::socket::{AgentInfo, AgentStatus};

    #[test]
    fn working_days_skip_the_weekend() {
        // 2026-12-07 is a Monday.
        let mon = t("2026-12-07T10:00:00+11:00");
        assert_eq!(working_days_between(mon, t("2026-12-10T09:59:00+11:00")), 2);
        assert_eq!(working_days_between(mon, t("2026-12-10T10:00:00+11:00")), 3);
        let fri = t("2026-12-11T10:00:00+11:00");
        assert_eq!(working_days_between(fri, t("2026-12-15T10:00:00+11:00")), 2);
        assert_eq!(working_days_between(fri, t("2026-12-16T10:00:00+11:00")), 3);
        assert_eq!(working_days_between(fri, mon), 0);
    }

    #[test]
    fn pr_mentions_find_urls_repo_refs_and_pr_numbers_only() {
        let m = pr_mentions(
            "see https://github.com/acme/widgets/pull/12, acme/gears#3 and PR #4; PR#5. item #6",
        );
        assert_eq!(
            m,
            [
                (Some("acme/widgets".into()), 12),
                (Some("acme/gears".into()), 3),
                (None, 5),
                (None, 4),
            ]
        );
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
        claude_agent("w1:p7", "abc", status)
    }

    static NO_FACTS: std::sync::LazyLock<FactsCache> =
        std::sync::LazyLock::new(FactsCache::default);

    fn ctx(now: &str, live: Option<Live>) -> Context<'static> {
        Context {
            now: at(now),
            facts: &NO_FACTS,
            live,
        }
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
                "says working, no live session for 2h"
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
                "says working, no live session for 16m"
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
                "says working, no live session for 2h"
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
