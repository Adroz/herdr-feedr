//! The facts cache (SPEC §10.3): what the puller last fetched about each
//! piece of evidence. Written only by the puller (`feedr thread puller` and
//! `feedr thread pull`), never by agents; thread files never hold facts.
//!
//! One JSON file, `<threads dir>/facts.cache.json`, keyed by evidence. Each
//! entry names its source and when it was fetched, and each source records
//! when it last pulled. A source replaces only its own entries, so the CI
//! and ticket-board sources can join without touching GitHub's.

use super::{Evidence, Thread, Time};
use crate::feed::lock;
use crate::feed::write::write_atomic;
use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The cache's file name in the threads dir. Not a thread id (ids hold no
/// `.`), so the store never reads it as a thread.
pub const FILE: &str = "facts.cache.json";

pub fn path(threads_dir: &Path) -> PathBuf {
    threads_dir.join(FILE)
}

/// The whole cache.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FactsCache {
    /// Each source's last pull, by source name (`github`).
    #[serde(default)]
    pub sources: BTreeMap<String, SourceStatus>,
    /// Facts by evidence (`pr:owner/repo#12`).
    #[serde(default)]
    pub entries: BTreeMap<String, FactEntry>,
    /// PRs a bot opened for me, by PR evidence, found through the CI build
    /// that opened them (SPEC §10.7). The GitHub source pulls their facts.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub created_prs: BTreeMap<String, CreatedPr>,
}

/// The CI build that opened a PR for me.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreatedPr {
    pub source: String,
    pub fetched_at: Time,
    /// `<pipeline>/<build number>`.
    pub build: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Who started the build: my CI user id.
    pub started_by: String,
}

/// When a source last pulled, and why its newest pull failed, if it did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceStatus {
    /// The last pull that worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<Time>,
    /// Why the newest pull failed; `None` when it worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Why the source can't pull at all (no token), so its evidence is
    /// unverified; `None` when it can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unverified: Option<String>,
}

/// What one source knows about one piece of evidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactEntry {
    pub source: String,
    pub fetched_at: Time,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The evidence's own last activity (for stale rule 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<Time>,
    #[serde(default)]
    pub facts: Vec<Fact>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrState {
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CiStatus {
    Green,
    Red,
    Pending,
}

/// How a deploy build ended, or that it hasn't yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeployResult {
    Passed,
    Failed,
    Canceled,
    Running,
}

impl DeployResult {
    pub fn as_str(self) -> &'static str {
        match self {
            DeployResult::Passed => "passed",
            DeployResult::Failed => "failed",
            DeployResult::Canceled => "canceled",
            DeployResult::Running => "running",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

/// One fact. Tagged by `fact`; a kind this binary doesn't know reads as
/// [`Fact::Unknown`] and is ignored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "fact", rename_all = "kebab-case")]
pub enum Fact {
    /// A PR's state and whether it is a draft.
    Pr { state: PrState, draft: bool },
    /// The CI rollup on the PR's head commit.
    Ci { status: CiStatus },
    /// The review decision (from GitHub or a mapped label) and who is
    /// asked to review.
    Review {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        decision: Option<ReviewDecision>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        requested: Vec<String>,
    },
    /// Whether the PR conflicts with its base.
    Merge { conflicted: bool },
    /// The PR's head commit.
    Head { sha: String },
    /// A ticket-board card's section, and whether it counts as finished.
    Section { name: String, done: bool },
    /// The newest comment on a card that is for me: by someone else, after
    /// my newest story on the card.
    CommentForMe { by: String, at: Time },
    /// The PR's head branch: a thread that names the branch owns the PR
    /// (SPEC §10.6).
    Branch { name: String },
    /// The newest comment that mentions me: new activity on dismissed
    /// evidence (SPEC §10.6).
    Mention { at: Time },
    /// This evidence goes with `evidence`, by a deterministic join a
    /// source knows (`via`: item name, build metadata, liveness lease).
    /// The owner of one owns the other (SPEC §10.6).
    Join { evidence: Evidence, via: String },
    /// A deploy build's result, and the item it deployed (SPEC §10.7).
    Deploy {
        result: DeployResult,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

/// How a fact reads on the recall card: ✓ good, ✗ needs attention, · neutral.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Good,
    Bad,
    Neutral,
}

impl Mark {
    pub fn glyph(self) -> &'static str {
        match self {
            Mark::Good => "✓",
            Mark::Bad => "✗",
            Mark::Neutral => "·",
        }
    }
}

impl FactsCache {
    /// Read the cache; a missing file is an empty cache.
    pub fn load(threads_dir: &Path) -> Result<FactsCache> {
        let p = path(threads_dir);
        match std::fs::read_to_string(&p) {
            Ok(text) => serde_json::from_str(&text)
                .with_context(|| format!("cannot read facts cache {}", p.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(FactsCache::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", p.display())),
        }
    }

    /// Read-modify-write the cache under its lock (`facts.cache.json.lock`).
    pub fn update(threads_dir: &Path, f: impl FnOnce(&mut FactsCache)) -> Result<()> {
        let p = path(threads_dir);
        let _lock = lock::acquire(&p, lock::timeout_from_env())?;
        let mut cache = FactsCache::load(threads_dir)?;
        f(&mut cache);
        write_atomic(&p, &(serde_json::to_string_pretty(&cache)? + "\n"))
    }

    /// Replace every entry of `source` with `entries`: what a full pull of
    /// the source found.
    pub fn replace_source(&mut self, source: &str, entries: Vec<(Evidence, FactEntry)>, at: Time) {
        self.entries.retain(|_, e| e.source != source);
        self.merge(entries);
        self.sources.insert(
            source.to_string(),
            SourceStatus {
                fetched_at: Some(at),
                error: None,
                unverified: None,
            },
        );
    }

    /// Replace every PR link of `source` with `links`.
    pub fn replace_created_prs(&mut self, source: &str, links: Vec<(Evidence, CreatedPr)>) {
        self.created_prs.retain(|_, l| l.source != source);
        for (ev, l) in links {
            self.created_prs.insert(ev.to_string(), l);
        }
    }

    /// Whether the source that checks `ev` has pulled at least once.
    pub fn pulled(&self, ev: &Evidence) -> bool {
        source_of(ev)
            .and_then(|s| self.sources.get(s))
            .is_some_and(|s| s.fetched_at.is_some())
    }

    /// Add or replace these entries only (a re-pull of one thread).
    pub fn merge(&mut self, entries: Vec<(Evidence, FactEntry)>) {
        for (ev, e) in entries {
            self.entries.insert(ev.to_string(), e);
        }
    }

    /// Record that a pull of `source` failed; its entries stay.
    pub fn source_failed(&mut self, source: &str, why: String) {
        let s = self
            .sources
            .entry(source.to_string())
            .or_insert(SourceStatus {
                fetched_at: None,
                error: None,
                unverified: None,
            });
        s.error = Some(why);
    }

    /// Record that `source` can't pull (`why`: no token): its entries go,
    /// and its evidence reads as unverified. This is not a failure.
    pub fn source_unverified(&mut self, source: &str, why: String) {
        self.entries.retain(|_, e| e.source != source);
        self.sources.insert(
            source.to_string(),
            SourceStatus {
                fetched_at: None,
                error: None,
                unverified: Some(why),
            },
        );
    }

    /// Why nothing checks `ev`: its source can't pull. `None` when it can,
    /// or before it has tried.
    pub fn unverified(&self, ev: &Evidence) -> Option<&str> {
        self.sources.get(source_of(ev)?)?.unverified.as_deref()
    }

    pub fn get(&self, ev: &Evidence) -> Option<&FactEntry> {
        self.entries.get(&ev.to_string())
    }

    /// When the oldest source last pulled: how old the facts are. `None`
    /// before any pull.
    pub fn fetched_at(&self) -> Option<Time> {
        self.sources.values().filter_map(|s| s.fetched_at).min()
    }

    /// Whether any source's newest pull failed.
    pub fn failing(&self) -> bool {
        self.sources.values().any(|s| s.error.is_some())
    }
}

impl FactEntry {
    pub fn pr_state(&self) -> Option<PrState> {
        self.facts.iter().find_map(|f| match f {
            Fact::Pr { state, .. } => Some(*state),
            _ => None,
        })
    }
}

/// The source that pulls facts on `ev`; a session has none.
pub fn source_of(ev: &Evidence) -> Option<&'static str> {
    match ev {
        Evidence::Pr { .. } => Some("github"),
        Evidence::Ticket { .. } => Some("tickets"),
        Evidence::Deploy { .. } => Some("ci"),
        Evidence::Session(_) => None,
    }
}

/// Evidence that facts can check: anything but a session, attached or
/// owned by branch or join ([`Thread::joined`]). A thread with none is
/// unverified.
pub fn checkable(t: &Thread) -> impl Iterator<Item = &Evidence> {
    t.evidence
        .iter()
        .map(|a| &a.evidence)
        .chain(t.joined.iter())
        .filter(|e| !matches!(e, Evidence::Session(_)))
}

/// The facts on a thread's evidence, one line each, as the recall card
/// and `show` print them: a mark and a few words.
pub fn lines(t: &Thread, cache: &FactsCache) -> Vec<(Mark, String)> {
    let mut out = Vec::new();
    for ev in checkable(t) {
        let name = short(ev);
        let Some(entry) = cache.get(ev) else {
            let line = match cache.unverified(ev) {
                Some(why) => (Mark::Neutral, format!("{name} unverified: {why}")),
                // CI fetches every deploy a thread holds, so after its first
                // pull a deploy it has no entry for doesn't exist there.
                None if matches!(ev, Evidence::Deploy { .. }) && cache.pulled(ev) => {
                    (Mark::Bad, format!("{name} missing"))
                }
                None => (Mark::Neutral, format!("{name} not pulled")),
            };
            out.push(line);
            continue;
        };
        for f in &entry.facts {
            let line = match f {
                Fact::Pr { state, draft } => {
                    let s = match (state, draft) {
                        (PrState::Open, true) => "draft",
                        (PrState::Open, false) => "open",
                        (PrState::Merged, _) => "merged",
                        (PrState::Closed, _) => "closed",
                    };
                    let mark = match state {
                        PrState::Merged => Mark::Good,
                        PrState::Closed => Mark::Bad,
                        PrState::Open => Mark::Neutral,
                    };
                    (mark, format!("{name} {s}"))
                }
                Fact::Ci { status } => match status {
                    CiStatus::Green => (Mark::Good, "CI green".into()),
                    CiStatus::Red => (Mark::Bad, "CI red".into()),
                    CiStatus::Pending => (Mark::Neutral, "CI running".into()),
                },
                Fact::Review {
                    decision,
                    requested,
                } => match decision {
                    Some(ReviewDecision::Approved) => (Mark::Good, "approved".into()),
                    Some(ReviewDecision::ChangesRequested) => {
                        (Mark::Bad, "changes requested".into())
                    }
                    _ if !requested.is_empty() => (
                        Mark::Neutral,
                        format!("review asked of {}", requested.join(", ")),
                    ),
                    Some(ReviewDecision::ReviewRequired) => {
                        (Mark::Neutral, "review required".into())
                    }
                    None => continue,
                },
                Fact::Merge { conflicted } => {
                    if *conflicted {
                        (Mark::Bad, "conflicted".into())
                    } else {
                        (Mark::Good, "no conflicts".into())
                    }
                }
                Fact::Section {
                    name: section,
                    done,
                } => {
                    let mark = if *done { Mark::Good } else { Mark::Neutral };
                    (mark, format!("{name} in {section}"))
                }
                Fact::CommentForMe { by, .. } => (Mark::Bad, format!("{name} comment from {by}")),
                Fact::Deploy { result, .. } => {
                    let mark = match result {
                        DeployResult::Passed => Mark::Good,
                        DeployResult::Failed | DeployResult::Canceled => Mark::Bad,
                        DeployResult::Running => Mark::Neutral,
                    };
                    (mark, format!("{name} {}", result.as_str()))
                }
                Fact::Head { .. }
                | Fact::Branch { .. }
                | Fact::Mention { .. }
                | Fact::Join { .. }
                | Fact::Unknown => continue,
            };
            out.push(line);
        }
    }
    out
}

/// Evidence as a card line names it: `#12` for a PR, else its full form.
fn short(ev: &Evidence) -> String {
    match ev {
        Evidence::Pr { number, .. } => format!("PR #{number}"),
        Evidence::Deploy { pipeline, build } => format!("deploy {pipeline}/{build}"),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Time {
        chrono::DateTime::parse_from_rfc3339(s).unwrap()
    }

    fn entry(source: &str) -> FactEntry {
        FactEntry {
            source: source.into(),
            fetched_at: t("2026-12-09T10:00:00+11:00"),
            url: None,
            title: None,
            updated_at: None,
            facts: vec![Fact::Ci {
                status: CiStatus::Red,
            }],
        }
    }

    #[test]
    fn a_full_pull_replaces_only_its_own_source() {
        let mut c = FactsCache::default();
        let a: Evidence = "pr:acme/widgets#1".parse().unwrap();
        let b: Evidence = "pr:acme/widgets#2".parse().unwrap();
        let d: Evidence = "deploy:widget-deploy/7".parse().unwrap();
        c.merge(vec![(a.clone(), entry("github")), (d.clone(), entry("ci"))]);
        c.replace_source(
            "github",
            vec![(b.clone(), entry("github"))],
            t("2026-12-09T10:02:00+11:00"),
        );
        assert!(c.get(&a).is_none());
        assert!(c.get(&b).is_some());
        assert!(c.get(&d).is_some(), "another source's entry stays");
        assert_eq!(c.fetched_at(), Some(t("2026-12-09T10:02:00+11:00")));
    }

    #[test]
    fn a_fact_of_an_unknown_kind_is_read_and_ignored() {
        let raw = r#"{"source":"x","fetched_at":"2026-12-09T10:00:00+11:00",
            "facts":[{"fact":"later","x":1},{"fact":"ci","status":"green"}]}"#;
        let e: FactEntry = serde_json::from_str(raw).unwrap();
        assert_eq!(e.facts[0], Fact::Unknown);
        assert_eq!(
            e.facts[1],
            Fact::Ci {
                status: CiStatus::Green
            }
        );
    }
}
