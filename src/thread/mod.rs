//! Work threads (SPEC §10): one piece of work with one goal, its evidence,
//! and a log of what was reported about it.
//!
//! This module holds the domain types. The store (`store`) owns files,
//! locking and ids; the resolver (`resolve`) turns a thread into the state
//! the view shows; `cli` is the `feedr thread …` verbs. Each later feature
//! adds its own file beside these.

pub mod cli;
pub mod clock;
pub mod facts;
pub mod gate;
pub mod goto;
pub mod hooks;
pub mod live;
pub mod matching;
pub mod overseer;
pub mod priorities;
pub mod puller;
pub mod resolve;
pub mod store;
#[cfg(test)]
pub mod test_support;
pub mod tokens;
pub mod watch;

use crate::feed::AgentRef;
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

/// The herdr pane this process runs in, set by herdr for pane processes.
pub const PANE_ENV: &str = "HERDR_PANE_ID";

/// This process's herdr pane, when it runs inside herdr.
pub fn current_pane() -> Option<String> {
    std::env::var(PANE_ENV).ok().filter(|v| !v.is_empty())
}

/// Wall-clock time as threads store it: RFC 3339 with the writer's offset.
pub type Time = DateTime<FixedOffset>;

/// The state a report claims. `Parked` and `Done` are final: once a
/// thread's newest report claims either, it takes no more reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum ClaimedState {
    WaitingOnMe,
    WaitingOnOthers,
    AgentWorking,
    ReadyToClose,
    Parked,
    Done,
}

impl ClaimedState {
    pub fn is_final(self) -> bool {
        matches!(self, ClaimedState::Parked | ClaimedState::Done)
    }

    /// The state as the CLI and JSON spell it (`agent-working`).
    pub fn as_str(self) -> &'static str {
        match self {
            ClaimedState::WaitingOnMe => "waiting-on-me",
            ClaimedState::WaitingOnOthers => "waiting-on-others",
            ClaimedState::AgentWorking => "agent-working",
            ClaimedState::ReadyToClose => "ready-to-close",
            ClaimedState::Parked => "parked",
            ClaimedState::Done => "done",
        }
    }
}

impl fmt::Display for ClaimedState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Who wrote a log entry: an agent session, or the human (`me`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Author {
    Me,
    Session(AgentRef),
}

impl fmt::Display for Author {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Author::Me => f.write_str("me"),
            Author::Session(a) => write!(f, "{a}"),
        }
    }
}

impl FromStr for Author {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        if s == "me" {
            return Ok(Author::Me);
        }
        AgentRef::parse(s)
            .map(Author::Session)
            .ok_or_else(|| anyhow!("an author is `me` or kind:session-id, got \"{s}\""))
    }
}

impl Serialize for Author {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Author {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// A thing a thread owns: a PR, a ticket-board card, a deploy build or an
/// agent session. Written as `pr:owner/repo#12`, `ticket:<id>`,
/// `deploy:<pipeline>/<build>` or `session:<kind>:<id>`; a GitHub PR URL is
/// accepted for `pr:` and stored in the short form.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Evidence {
    Pr { repo: String, number: u64 },
    Ticket { id: String },
    Deploy { pipeline: String, build: String },
    Session(AgentRef),
}

impl fmt::Display for Evidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Evidence::Pr { repo, number } => write!(f, "pr:{repo}#{number}"),
            Evidence::Ticket { id } => write!(f, "ticket:{id}"),
            Evidence::Deploy { pipeline, build } => write!(f, "deploy:{pipeline}/{build}"),
            Evidence::Session(a) => write!(f, "session:{a}"),
        }
    }
}

impl FromStr for Evidence {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        let bad = || {
            anyhow!(
                "evidence must be pr:owner/repo#N, ticket:ID, deploy:PIPELINE/BUILD, \
                 session:KIND:ID or a GitHub PR URL, got \"{s}\""
            )
        };
        if let Some(rest) = s.strip_prefix("https://github.com/") {
            let parts: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
            return match parts.as_slice() {
                [owner, repo, "pull", n, ..] if !owner.is_empty() && !repo.is_empty() => {
                    Ok(Evidence::Pr {
                        repo: format!("{owner}/{repo}"),
                        number: n.parse().map_err(|_| bad())?,
                    })
                }
                _ => Err(bad()),
            };
        }
        let (kind, rest) = s.split_once(':').ok_or_else(bad)?;
        match kind {
            "pr" => {
                let (repo, n) = rest.rsplit_once('#').ok_or_else(bad)?;
                let (owner, name) = repo.split_once('/').ok_or_else(bad)?;
                if owner.is_empty() || name.is_empty() || name.contains('/') {
                    return Err(bad());
                }
                Ok(Evidence::Pr {
                    repo: repo.to_string(),
                    number: n.parse().map_err(|_| bad())?,
                })
            }
            "ticket" if !rest.is_empty() => Ok(Evidence::Ticket {
                id: rest.to_string(),
            }),
            "deploy" => match rest.rsplit_once('/') {
                Some((p, b)) if !p.is_empty() && !b.is_empty() => Ok(Evidence::Deploy {
                    pipeline: p.to_string(),
                    build: b.to_string(),
                }),
                _ => Err(bad()),
            },
            "session" => AgentRef::parse(rest).map(Evidence::Session).ok_or_else(bad),
            _ => Err(bad()),
        }
    }
}

impl Serialize for Evidence {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Evidence {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// One piece of evidence on a thread, with when and by whom it was attached.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attached {
    #[serde(rename = "ref")]
    pub evidence: Evidence,
    pub attached_at: Time,
    pub attached_by: Author,
    /// The herdr pane a session ran in when it was attached (or when it
    /// last reported), so a new session in that pane can find its thread
    /// (SPEC §10.5). Only on sessions attached from inside herdr.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<String>,
}

/// Which done-gate check a `gate` entry records (SPEC §10.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum GateCheck {
    FreshEyes,
    Verify,
}

/// How a done-gate check came out (SPEC §10.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum GateOutcome {
    /// The check has started and not finished yet.
    Running,
    Pass,
    Fail,
    Blocked,
}

/// What a log entry says. Every kind the spec names is declared here, so a
/// feature that writes one adds its verb, not a variant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Entry {
    /// A claimed state, with the narrative around it. `start`, `report` and
    /// `park` write these; the newest one is the thread's claimed state.
    Report {
        state: ClaimedState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        waiting_on: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        progress: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<String>,
        /// Evidence attached by this report.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        evidence: Vec<Evidence>,
        /// Why the thread was parked (only on a `parked` report).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// A one-line note.
    Note { text: String },
    /// Evidence attached on its own (SPEC §10.6).
    Attach { evidence: Evidence },
    /// Unclaimed evidence dismissed (SPEC §10.6).
    Dismiss { evidence: Evidence },
    /// One done-gate check (SPEC §10.9).
    Gate {
        check: GateCheck,
        outcome: GateOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diff_hash: Option<String>,
        /// Lower heads of a PR stack the check's SHA contains, so the
        /// check covers them too (SPEC §10.9).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        covers: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        report: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// The human's confirm that a gated thread is done (SPEC §10.9).
    Confirm,
    /// A prompt sent to the thread's agent (reserved for steering).
    Steer { text: String },
    /// `set goal` changed the goal from `from` to `to` (SPEC §10.1).
    Goal { from: String, to: String },
    /// The human opened the card of a thread whose goal changed, so the
    /// change is seen (SPEC §10.2). Always by `me`.
    GoalSeen,
}

/// One stamped log entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stamped {
    pub at: Time,
    pub by: Author,
    #[serde(flatten)]
    pub entry: Entry,
}

/// A log line as stored. An entry this binary can't read (a kind added by a
/// newer feedr) is kept as written, so rewriting the file never drops it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LogEntry {
    Known(Stamped),
    Unknown(serde_json::Value),
}

impl LogEntry {
    pub fn known(&self) -> Option<&Stamped> {
        match self {
            LogEntry::Known(s) => Some(s),
            LogEntry::Unknown(_) => None,
        }
    }
}

/// One thread as stored: fields first, then the log. The claimed state,
/// waiting on, progress, next and last report are not fields; they are read
/// from the log (see [`Thread::claim`]), so the log is the one record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub goal: String,
    pub created_at: Time,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub scratch_dir: Option<PathBuf>,
    #[serde(default)]
    pub evidence: Vec<Attached>,
    /// Evidence the thread owns by its branch or by a join (SPEC §10.6),
    /// worked out from the facts by [`matching::fill_joined`]; never stored.
    #[serde(skip)]
    pub joined: Vec<Evidence>,
    /// Fields a newer feedr wrote that this one doesn't know: kept as is.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    pub log: Vec<LogEntry>,
}

/// What the log says about a thread's claimed state.
#[derive(Debug, Clone, PartialEq)]
pub struct Claim {
    pub state: ClaimedState,
    pub waiting_on: Option<String>,
    /// The newest progress any report gave; a report that leaves it out
    /// doesn't erase it.
    pub progress: Option<String>,
    /// As `progress`.
    pub next: Option<String>,
    pub park_reason: Option<String>,
    pub at: Time,
    pub by: Author,
}

impl Thread {
    pub fn new(id: String, goal: String, now: Time) -> Self {
        Thread {
            id,
            goal,
            created_at: now,
            tags: Vec::new(),
            priority: None,
            scratch_dir: None,
            evidence: Vec::new(),
            joined: Vec::new(),
            extra: Default::default(),
            log: Vec::new(),
        }
    }

    pub fn entries(&self) -> impl Iterator<Item = &Stamped> {
        self.log.iter().filter_map(LogEntry::known)
    }

    /// When the newest log entry was written.
    pub fn last_at(&self) -> Option<Time> {
        self.entries().map(|s| s.at).max()
    }

    /// The attached sessions, newest attached first.
    pub fn sessions(&self) -> Vec<crate::feed::AgentRef> {
        let mut v: Vec<(usize, &Attached)> = self
            .evidence
            .iter()
            .enumerate()
            .filter(|(_, a)| matches!(a.evidence, Evidence::Session(_)))
            .collect();
        // Later in the list wins a tie: it was attached after.
        v.sort_by(|(i, a), (j, b)| b.attached_at.cmp(&a.attached_at).then(j.cmp(i)));
        v.into_iter()
            .filter_map(|(_, a)| match &a.evidence {
                Evidence::Session(r) => Some(r.clone()),
                _ => None,
            })
            .collect()
    }

    /// The claimed state from the newest report. Every thread is born with
    /// one, so `None` means a damaged file.
    pub fn claim(&self) -> Option<Claim> {
        let mut claim: Option<Claim> = None;
        for s in self.entries() {
            if let Entry::Report {
                state,
                waiting_on,
                progress,
                next,
                reason,
                ..
            } = &s.entry
            {
                let prev = claim.take();
                claim = Some(Claim {
                    state: *state,
                    waiting_on: waiting_on.clone(),
                    progress: progress
                        .clone()
                        .or_else(|| prev.as_ref().and_then(|p| p.progress.clone())),
                    next: next
                        .clone()
                        .or_else(|| prev.as_ref().and_then(|p| p.next.clone())),
                    park_reason: if *state == ClaimedState::Parked {
                        reason.clone()
                    } else {
                        None
                    },
                    at: s.at,
                    by: s.by.clone(),
                });
            }
        }
        claim
    }

    /// The goal the thread started with: the `from` of its first goal
    /// change, else the goal it has now.
    pub fn first_goal(&self) -> &str {
        self.entries()
            .find_map(|s| match &s.entry {
                Entry::Goal { from, .. } => Some(from.as_str()),
                _ => None,
            })
            .unwrap_or(&self.goal)
    }

    /// Whether the goal differs from the [first goal](Self::first_goal).
    pub fn goal_changed(&self) -> bool {
        self.first_goal() != self.goal
    }

    /// Whether the goal changed after the human last saw a change: the
    /// newest `goal` entry comes after the newest `goal_seen` entry.
    pub fn goal_change_unseen(&self) -> bool {
        let mut unseen = false;
        for s in self.entries() {
            match s.entry {
                Entry::Goal { .. } => unseen = true,
                Entry::GoalSeen => unseen = false,
                _ => {}
            }
        }
        unseen
    }

    /// Attach `ev` unless the thread already holds it.
    pub fn attach(&mut self, ev: Evidence, at: Time, by: &Author) {
        if !self.evidence.iter().any(|a| a.evidence == ev) {
            self.evidence.push(Attached {
                evidence: ev,
                attached_at: at,
                attached_by: by.clone(),
                pane: None,
            });
        }
    }

    /// Record that `session`, which the thread holds, runs in herdr pane
    /// `pane`. Nothing happens outside herdr (`None`).
    pub fn record_pane(&mut self, session: &AgentRef, pane: Option<&str>) {
        let Some(pane) = pane else { return };
        let ev = Evidence::Session(session.clone());
        if let Some(a) = self.evidence.iter_mut().find(|a| a.evidence == ev) {
            a.pane = Some(pane.to_string());
        }
    }

    /// The newest attached session, as attached.
    pub fn newest_session(&self) -> Option<&Attached> {
        let newest = Evidence::Session(self.sessions().into_iter().next()?);
        self.evidence.iter().find(|a| a.evidence == newest)
    }

    pub fn push(&mut self, at: Time, by: &Author, entry: Entry) {
        self.log.push(LogEntry::Known(Stamped {
            at,
            by: by.clone(),
            entry,
        }));
    }

    /// Refuse a report on a thread whose claimed state is final.
    pub fn ensure_open(&self) -> Result<()> {
        match self.claim() {
            Some(c) if c.state.is_final() => {
                bail!(
                    "thread {} is {}; done and parked are final",
                    self.id,
                    c.state
                )
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evidence_round_trips_through_its_string_form() {
        for s in [
            "pr:acme/widgets#12",
            "ticket:1200",
            "deploy:widget-deploy/345",
            "session:claude:0198f3ab",
        ] {
            assert_eq!(s.parse::<Evidence>().unwrap().to_string(), s);
        }
    }

    #[test]
    fn a_pr_url_is_stored_in_the_short_form() {
        let ev: Evidence = "https://github.com/acme/widgets/pull/12/files"
            .parse()
            .unwrap();
        assert_eq!(ev.to_string(), "pr:acme/widgets#12");
    }

    #[test]
    fn malformed_evidence_is_refused() {
        for s in ["pr:widgets#12", "pr:acme/widgets#x", "ticket:", "x:1", "12"] {
            assert!(s.parse::<Evidence>().is_err(), "{s} parsed");
        }
    }

    #[test]
    fn an_entry_of_an_unknown_kind_survives_a_round_trip() {
        let raw = r#"{"at":"2026-12-09T10:00:00+11:00","by":"me","kind":"later","x":1}"#;
        let e: LogEntry = serde_json::from_str(raw).unwrap();
        assert!(e.known().is_none());
        let back: serde_json::Value = serde_json::to_value(&e).unwrap();
        assert_eq!(back["x"], 1);
    }
}
