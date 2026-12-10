//! The done gate (SPEC §10.9): gate checks, rounds, confirm and done.
//!
//! Nothing here is stored besides the log entries: a thread's gate status,
//! its failed rounds and whether it may be done are all read from the
//! `gate`, `confirm` and `report` entries in its log.

use super::facts::{Fact, PrState};
use super::resolve::{Context, Flow, Reason, Resolved, Stale, StaleRule};
use super::store::Store;
use super::{clock, Author, ClaimedState, Entry, Evidence, GateCheck, GateOutcome, Thread, Time};
use anyhow::{bail, Result};
use serde::Serialize;

/// What `feedr thread gate` records.
pub struct GateArgs {
    pub check: GateCheck,
    pub outcome: GateOutcome,
    pub sha: Option<String>,
    pub diff_hash: Option<String>,
    pub covers: Vec<String>,
    pub report: Option<String>,
    pub reason: Option<String>,
}

/// `feedr thread gate <id>`: append one gate check to the thread's log.
pub fn record(store: &Store, id: &str, a: GateArgs, author: &Author) -> Result<()> {
    if a.sha.is_none() && a.diff_hash.is_none() {
        bail!("a gate check needs --sha or --diff-hash (what it checked)");
    }
    if !a.covers.is_empty() && a.sha.is_none() {
        bail!("--covers needs --sha (the top of the stack that contains them)");
    }
    match a.outcome {
        GateOutcome::Pass | GateOutcome::Fail if a.report.is_none() => {
            bail!("a passed or failed check needs --report (the path of its report)")
        }
        GateOutcome::Blocked if a.reason.is_none() => {
            bail!("a blocked check needs --reason (what only the human can fix)")
        }
        _ => {}
    }
    let now = clock::now()?;
    let lock = store.lock()?;
    let mut t = store.load(id)?;
    t.ensure_open()?;
    t.push(
        now,
        author,
        Entry::Gate {
            check: a.check,
            outcome: a.outcome,
            sha: a.sha,
            diff_hash: a.diff_hash,
            covers: a.covers,
            report: a.report,
            reason: a.reason,
        },
    );
    store.save(&lock, &t)
}

/// Where a round of gate checks stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    /// A check is still running and none has failed or been blocked.
    Gating,
    /// Every check passed.
    Passed,
    /// A check failed.
    Failed,
    /// A check could not run, and none failed.
    Blocked,
}

/// One check's newest entry in a round.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Check {
    pub check: GateCheck,
    pub outcome: GateOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff_hash: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub at: Time,
    pub by: Author,
}

/// One check in words: `verify fail on abc1234 · /r/verify.md`.
pub fn check_text(
    check: GateCheck,
    outcome: GateOutcome,
    sha: Option<&str>,
    diff_hash: Option<&str>,
    report: Option<&str>,
    reason: Option<&str>,
) -> String {
    let check = match check {
        GateCheck::FreshEyes => "fresh-eyes",
        GateCheck::Verify => "verify",
    };
    let outcome = match outcome {
        GateOutcome::Running => "running",
        GateOutcome::Pass => "pass",
        GateOutcome::Fail => "fail",
        GateOutcome::Blocked => "blocked",
    };
    let mut parts = vec![format!("{check} {outcome}")];
    match (sha, diff_hash) {
        (Some(s), _) => parts[0].push_str(&format!(" on {}", short_sha(s))),
        (None, Some(h)) => parts[0].push_str(&format!(" on diff {}", short_sha(h))),
        (None, None) => {}
    }
    parts.extend(reason.map(str::to_string));
    parts.extend(report.map(str::to_string));
    parts.join(" · ")
}

/// The first 7 characters of a SHA or hash, as git shortens them.
pub fn short_sha(s: &str) -> &str {
    s.get(..7).unwrap_or(s)
}

impl Check {
    pub fn text(&self) -> String {
        check_text(
            self.check,
            self.outcome,
            self.sha.as_deref(),
            self.diff_hash.as_deref(),
            self.report.as_deref(),
            self.reason.as_deref(),
        )
    }
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Gating => "gating",
            Status::Passed => "passed",
            Status::Failed => "failed",
            Status::Blocked => "blocked",
        }
    }
}

/// The newest round of gate checks on a thread. A round is the gate
/// entries after one report and before the next, so a new report starts a
/// new round.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Gate {
    pub status: Status,
    /// Failed rounds since the last passed one, this one included. Blocked
    /// rounds don't count.
    pub failed_rounds: usize,
    /// The round follows the newest report. A report after it (the agent
    /// back at work, or claiming ready again) leaves it as history.
    pub current: bool,
    /// When its newest check was recorded.
    pub at: Time,
    /// Each check's newest entry, in the order the checks first appear.
    pub checks: Vec<Check>,
    /// The SHA and diff hash the round's newest entry names: what the
    /// code is now, as far as the gate knows.
    #[serde(skip)]
    newest: (Option<String>, Option<String>),
}

fn status_of(checks: &[Check]) -> Status {
    let has = |o| checks.iter().any(|c| c.outcome == o);
    if has(GateOutcome::Fail) {
        Status::Failed
    } else if has(GateOutcome::Blocked) {
        Status::Blocked
    } else if has(GateOutcome::Running) {
        Status::Gating
    } else {
        Status::Passed
    }
}

/// The thread's newest round of gate checks; `None` if it was never gated.
pub fn latest(t: &Thread) -> Option<Gate> {
    // Each report opens a round; gate entries join the open one.
    let mut rounds: Vec<Vec<Check>> = vec![Vec::new()];
    let mut newest_of: Vec<(Option<String>, Option<String>)> = vec![Default::default()];
    for s in t.entries() {
        match &s.entry {
            // The done report closes the thread on the round before it.
            Entry::Report { state, .. } if *state != ClaimedState::Done => {
                rounds.push(Vec::new());
                newest_of.push(Default::default());
            }
            Entry::Gate {
                check,
                outcome,
                sha,
                diff_hash,
                covers,
                report,
                reason,
            } => {
                let c = Check {
                    check: *check,
                    outcome: *outcome,
                    sha: sha.clone(),
                    diff_hash: diff_hash.clone(),
                    covers: covers.clone(),
                    report: report.clone(),
                    reason: reason.clone(),
                    at: s.at,
                    by: s.by.clone(),
                };
                *newest_of.last_mut().expect("never empty") = (sha.clone(), diff_hash.clone());
                let round = rounds.last_mut().expect("never empty");
                match round.iter_mut().find(|x| x.check == c.check) {
                    Some(x) => *x = c,
                    None => round.push(c),
                }
            }
            _ => {}
        }
    }
    let last = rounds.len() - 1;
    let mut failed = 0;
    let mut newest = None;
    for (i, checks) in rounds.into_iter().enumerate() {
        if checks.is_empty() {
            continue;
        }
        let status = status_of(&checks);
        match status {
            Status::Passed => failed = 0,
            Status::Failed => failed += 1,
            Status::Gating | Status::Blocked => {}
        }
        newest = Some((i, status, checks));
    }
    let (i, status, checks) = newest?;
    Some(Gate {
        status,
        failed_rounds: failed,
        current: i == last,
        at: checks.iter().map(|c| c.at).max().expect("non-empty"),
        checks,
        newest: std::mem::take(&mut newest_of[i]),
    })
}

/// The newest round, if it follows the newest report.
pub fn current(t: &Thread) -> Option<Gate> {
    latest(t).filter(|g| g.current)
}

/// Resolver rule 2, gate part: in the round after the newest report, a
/// failed check sends a ready-to-close thread back to agent working; a
/// second failed round, or a blocked check, forces waiting on me.
pub(super) fn forced_by_gate(t: &Thread, _: &Context, out: &mut Resolved) -> Flow {
    let Some(g) = current(t) else {
        return Flow::Continue;
    };
    let reason = match g.status {
        Status::Failed if g.failed_rounds >= 2 => Reason::GateFailedTwice,
        Status::Blocked => Reason::GateBlocked,
        Status::Failed => {
            if out.reasons.is_empty() && out.state == ClaimedState::ReadyToClose {
                out.state = ClaimedState::AgentWorking;
            }
            return Flow::Continue;
        }
        Status::Gating | Status::Passed => return Flow::Continue,
    };
    out.reasons.push(reason);
    out.state = ClaimedState::WaitingOnMe;
    Flow::Continue
}

/// Two SHAs (or diff hashes) name the same thing when one starts with the
/// other and the shorter has at least git's 7 characters.
fn same(a: &str, b: &str) -> bool {
    a.len().min(b.len()) >= 7 && (a.starts_with(b) || b.starts_with(a))
}

/// Why the current round's pass no longer covers the code, if it doesn't.
pub fn outdated(t: &Thread, ctx: &Context) -> Option<String> {
    let g = current(t).filter(|g| g.status == Status::Passed)?;
    let (sha, hash) = &g.newest;
    let differs = |mine: &Option<String>, now: &Option<String>| match (mine, now) {
        (Some(a), Some(b)) => !same(a, b),
        (None, None) => false,
        _ => true,
    };
    if g.checks
        .iter()
        .any(|c| differs(&c.sha, sha) || differs(&c.diff_hash, hash))
    {
        return Some("gate passed on an older diff".into());
    }
    // Merged and closed PRs are settled: only an open PR's head can move
    // on from the gate (a PR with no state fact counts as open, and one
    // with no head fact, or no facts entry at all, has an unknown head
    // that nothing covers). The gate's SHA must be one open head (the top
    // of a stack), and every other open head must be covered by every
    // check in the round (`--covers`: the overseer checked it is an
    // ancestor of the SHA).
    let mut open: Vec<(&Evidence, Option<&str>)> = Vec::new();
    for e in super::facts::checkable(t).filter(|e| matches!(e, Evidence::Pr { .. })) {
        let entry = ctx.facts.get(e);
        if entry.is_some_and(|x| matches!(x.pr_state(), Some(PrState::Merged | PrState::Closed))) {
            continue;
        }
        let head = entry
            .into_iter()
            .flat_map(|x| &x.facts)
            .find_map(|f| match f {
                Fact::Head { sha } => Some(sha.as_str()),
                _ => None,
            });
        open.push((e, head));
    }
    let on = match (sha, hash) {
        (Some(s), _) => short_sha(s).to_string(),
        (None, Some(d)) => format!("diff {}", short_sha(d)),
        (None, None) => "no SHA".to_string(),
    };
    if let Some((e, _)) = open.iter().find(|(_, h)| h.is_none()) {
        return Some(format!(
            "gate passed on {on}, PR {} head unknown (unverified)",
            pr_name(e)
        ));
    }
    let heads: Vec<&str> = open.iter().filter_map(|(_, h)| *h).collect();
    let is_sha = |h: &str| sha.as_deref().is_some_and(|s| same(h, s));
    let covered = |h: &str| g.checks.iter().all(|c| c.covers.iter().any(|x| same(h, x)));
    if let Some(h) = heads.iter().find(|h| !is_sha(h) && !covered(h)) {
        return Some(format!("gate passed on {on}, head now {}", short_sha(h)));
    }
    // Every head is covered, but the gate must also sit on one: the top.
    if !heads.is_empty() && !heads.iter().any(|h| is_sha(h)) {
        return Some(format!("gate passed on {on}, which is no open PR's head"));
    }
    None
}

/// A PR evidence as `owner/repo#12`.
fn pr_name(e: &Evidence) -> String {
    match e {
        Evidence::Pr { repo, number } => format!("{repo}#{number}"),
        other => other.to_string(),
    }
}

/// Stale rule 5: a passed gate whose SHA or diff hash is no longer the
/// code's (a new head commit on a PR, or a newer check on another diff).
pub(super) fn gate_outdated(t: &Thread, ctx: &Context, out: &mut Resolved) -> Flow {
    if let Some(why) = outdated(t, ctx) {
        out.stale.push(Stale {
            rule: StaleRule::GateOutdated,
            why,
        });
    }
    Flow::Continue
}

/// `feedr thread confirm <id>`: log the human's confirm. A session the
/// thread holds as evidence can't confirm it: a thread never closes on its
/// own agent's word. Nor can anyone confirm a thread whose gate `done`
/// would refuse, so a confirm always means "close it now".
pub fn confirm(store: &Store, id: &str, ctx: &Context, author: &Author) -> Result<()> {
    let lock = store.lock()?;
    let mut t = store.load(id)?;
    t.ensure_open()?;
    if let Author::Session(a) = author {
        if t.evidence
            .iter()
            .any(|x| x.evidence == Evidence::Session(a.clone()))
        {
            bail!(
                "{a} works on thread {id}, so it can't confirm it; \
                 the human confirms (or the overseer for them)"
            );
        }
    }
    super::matching::fill_joined(std::slice::from_mut(&mut t), &store.list_all()?, ctx.facts);
    if let Some(why) = gate_blocker(&t, ctx) {
        bail!("thread {id} can't be confirmed: {why}");
    }
    t.push(ctx.now, author, Entry::Confirm);
    store.save(&lock, &t)
}

/// Whether the thread has a diff the gate must pass: a PR (attached, or
/// owned by branch or join), a `branch:` tag, or a gate check that named a
/// SHA or diff hash.
fn has_diff(t: &Thread) -> bool {
    super::facts::checkable(t).any(|e| matches!(e, Evidence::Pr { .. }))
        || t.tags
            .iter()
            .any(|tag| tag.starts_with(super::matching::BRANCH_TAG))
        || t.entries().any(|s| {
            matches!(&s.entry, Entry::Gate { sha, diff_hash, .. } if sha.is_some() || diff_hash.is_some())
        })
}

/// Whether a confirm follows the newest report.
pub fn confirmed(t: &Thread) -> bool {
    let mut yes = false;
    for s in t.entries() {
        match s.entry {
            Entry::Report { .. } => yes = false,
            Entry::Confirm => yes = true,
            _ => {}
        }
    }
    yes
}

/// Why the gate keeps `t` from being done, if it does: a thread with a
/// diff needs a passed, current round that is not outdated. `confirm`
/// refuses while this says why.
pub fn gate_blocker(t: &Thread, ctx: &Context) -> Option<String> {
    if !has_diff(t) {
        return None;
    }
    match current(t).map(|g| g.status) {
        None => Some("no passed gate since its newest report".into()),
        Some(Status::Passed) => outdated(t, ctx),
        Some(Status::Failed) => Some("its gate failed".into()),
        Some(Status::Blocked) => Some("its gate is blocked".into()),
        Some(Status::Gating) => Some("its gate is gating".into()),
    }
}

/// Why `t` can't be done yet, if it can't: a thread with a diff needs a
/// passed, current gate, and every thread needs a confirm, both after its
/// newest report.
pub fn done_blocker(t: &Thread, ctx: &Context) -> Option<String> {
    let id = &t.id;
    if let Some(why) = gate_blocker(t, ctx) {
        return Some(format!("thread {id} can't be done: {why}"));
    }
    if !confirmed(t) {
        return Some(format!(
            "thread {id} is not confirmed: run `feedr thread confirm {id}`"
        ));
    }
    None
}

/// Why the facts keep `t` from being done, if they do: they force waiting
/// on me (red CI, changes requested, a conflict, a ticket comment for me).
pub fn facts_blocker(t: &Thread, ctx: &Context) -> Option<String> {
    let reasons = super::resolve::facts_reasons(t, ctx);
    if reasons.is_empty() {
        return None;
    }
    let why: Vec<&str> = reasons.iter().map(|r| r.text()).collect();
    Some(format!(
        "thread {} can't be done: the facts need you: {} \
         (`feedr thread done {} --force` to close it anyway)",
        t.id,
        why.join(" · "),
        t.id
    ))
}

/// `feedr thread done <id>`: append a `done` report, if the facts, the
/// gate and the confirm allow it. `force` skips only the facts; `dry_run`
/// checks and writes nothing.
pub fn done(
    store: &Store,
    id: &str,
    ctx: &Context,
    author: &Author,
    force: bool,
    dry_run: bool,
) -> Result<()> {
    let lock = store.lock()?;
    let mut t = store.load(id)?;
    t.ensure_open()?;
    super::matching::fill_joined(std::slice::from_mut(&mut t), &store.list_all()?, ctx.facts);
    let facts = if force { None } else { facts_blocker(&t, ctx) };
    if let Some(why) = facts.or_else(|| done_blocker(&t, ctx)) {
        bail!("{why}");
    }
    if dry_run {
        return Ok(());
    }
    t.push(
        ctx.now,
        author,
        Entry::Report {
            state: ClaimedState::Done,
            waiting_on: None,
            progress: None,
            next: None,
            evidence: Vec::new(),
            reason: None,
        },
    );
    store.save(&lock, &t)
}
