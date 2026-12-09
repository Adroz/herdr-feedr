//! Matching evidence to threads (SPEC §10.6): which thread owns each piece
//! of evidence in the facts cache, what no thread owns (unclaimed), and the
//! ignore list that keeps dismissed evidence out of sight until something
//! new happens on it.
//!
//! Ownership is worked out in order: explicit attach first, then the head
//! branch a thread names, then the joins a source records between two
//! pieces of evidence. Each PR, ticket and deploy has one owner; a session
//! may sit on many threads, so sessions are never owned here.

use super::facts::{Fact, FactEntry, FactsCache};
use super::{Author, Evidence, Thread, Time};
use crate::feed::lock::FeedLock;
use crate::feed::write::write_atomic;
use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// The ignore list's file name in the threads dir. Holds a `.`, so the
/// store never reads it as a thread.
pub const IGNORED_FILE: &str = "ignored.list.json";

/// A thread tag naming a branch the thread works on: `branch:<name>`.
pub const BRANCH_TAG: &str = "branch:";

/// How a thread came to own a piece of evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Via {
    /// Attached to the thread (a report, `attach`, a hook).
    Attached,
    /// The PR's head branch is one the thread names.
    Branch(String),
    /// A source joined it to evidence the thread owns.
    Join(String),
}

impl std::fmt::Display for Via {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Via::Attached => f.write_str("attached"),
            Via::Branch(b) => write!(f, "branch {b}"),
            Via::Join(v) => write!(f, "{v}"),
        }
    }
}

/// The owner thread of each owned piece of evidence, by evidence.
#[derive(Debug, Default)]
pub struct Owners {
    by_ev: HashMap<Evidence, (String, Via)>,
}

impl Owners {
    /// Work out who owns what among `threads` (live and archived) and the
    /// evidence in `facts`.
    pub fn of(threads: &[Thread], facts: &FactsCache) -> Owners {
        let mut o = Owners::default();

        // 1. Explicit attach. Should two threads hold the same evidence (a
        //    file from before ownership was checked), the earlier attach wins.
        let mut attached: Vec<(&Time, &str, &Evidence)> = threads
            .iter()
            .flat_map(|t| {
                t.evidence
                    .iter()
                    .map(move |a| (&a.attached_at, t.id.as_str(), &a.evidence))
            })
            .filter(|(_, _, ev)| ownable(ev))
            .collect();
        attached.sort_by(|a, b| a.0.cmp(b.0).then(a.1.cmp(b.1)));
        for (_, id, ev) in attached {
            o.by_ev
                .entry(ev.clone())
                .or_insert((id.to_string(), Via::Attached));
        }

        let entries: Vec<(Evidence, &FactEntry)> = facts
            .entries
            .iter()
            .filter_map(|(k, e)| Some((k.parse().ok()?, e)))
            .filter(|(ev, _)| ownable(ev))
            .collect();

        // 2. Branch: a PR whose head branch a thread names, by a
        //    `branch:` tag or as the head of a PR it owns in the same repo.
        //    A branch two threads name is left alone.
        let mut named: Vec<(Option<&str>, String, String)> = Vec::new();
        for t in threads {
            for tag in &t.tags {
                if let Some(b) = tag.strip_prefix(BRANCH_TAG) {
                    named.push((None, b.to_string(), t.id.clone()));
                }
            }
        }
        for (ev, e) in &entries {
            if let (Evidence::Pr { repo, .. }, Some(b)) = (ev, branch(e)) {
                if let Some((id, Via::Attached)) = o.by_ev.get(ev) {
                    named.push((Some(repo), b.to_string(), id.clone()));
                }
            }
        }
        for (ev, e) in &entries {
            let (Evidence::Pr { repo, .. }, Some(b)) = (ev, branch(e)) else {
                continue;
            };
            if o.by_ev.contains_key(ev) {
                continue;
            }
            let ids: BTreeSet<&str> = named
                .iter()
                .filter(|(r, nb, _)| nb == b && r.is_none_or(|r| r == repo))
                .map(|(_, _, id)| id.as_str())
                .collect();
            if let [id] = ids.into_iter().collect::<Vec<_>>()[..] {
                let id = id.to_string();
                o.by_ev.insert(ev.clone(), (id, Via::Branch(b.to_string())));
            }
        }

        // 3. Joins, both ways, until nothing changes: a deploy joined to a
        //    PR a thread owns by branch is that thread's too. Evidence
        //    joined to two owners is left alone.
        let joins: Vec<(&Evidence, &Evidence, &str)> = entries
            .iter()
            .flat_map(|(ev, e)| {
                e.facts.iter().filter_map(move |f| match f {
                    Fact::Join { evidence, via } if ownable(evidence) => {
                        Some((ev, evidence, via.as_str()))
                    }
                    _ => None,
                })
            })
            .collect();
        loop {
            let mut found: BTreeMap<String, (BTreeSet<String>, String)> = BTreeMap::new();
            let mut ev_of: HashMap<String, Evidence> = HashMap::new();
            for (a, b, via) in &joins {
                for (from, to) in [(a, b), (b, a)] {
                    if o.by_ev.contains_key(*to) {
                        continue;
                    }
                    if let Some((id, _)) = o.by_ev.get(*from) {
                        let slot = found
                            .entry(to.to_string())
                            .or_insert_with(|| (BTreeSet::new(), via.to_string()));
                        slot.0.insert(id.clone());
                        ev_of.insert(to.to_string(), (*to).clone());
                    }
                }
            }
            let mut changed = false;
            for (k, (ids, via)) in found {
                if ids.len() == 1 {
                    let id = ids.into_iter().next().expect("one id");
                    o.by_ev.insert(ev_of[&k].clone(), (id, Via::Join(via)));
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        o
    }

    /// The thread that owns `ev`, and how.
    pub fn owner(&self, ev: &Evidence) -> Option<(&str, &Via)> {
        self.by_ev.get(ev).map(|(id, via)| (id.as_str(), via))
    }

    /// Refuse to give `ev` to thread `id` when another thread owns it.
    /// Sessions may sit on many threads.
    pub fn check(&self, ev: &Evidence, id: &str) -> Result<()> {
        match self.owner(ev) {
            Some((owner, via)) if owner != id => {
                bail!("{ev} already belongs to thread {owner} ({via})")
            }
            _ => Ok(()),
        }
    }

    /// Record that thread `id` now holds `ev` (a write in progress), so a
    /// batch can't give it to two threads.
    pub fn claim(&mut self, ev: &Evidence, id: &str) {
        if ownable(ev) {
            self.by_ev
                .entry(ev.clone())
                .or_insert((id.to_string(), Via::Attached));
        }
    }
}

/// Set each thread's [`Thread::joined`]: the evidence it owns by branch or
/// join, in evidence order. `all` is every thread, live and archived, as
/// ownership is worked out across them.
pub fn fill_joined(threads: &mut [Thread], all: &[Thread], facts: &FactsCache) {
    let owners = Owners::of(all, facts);
    for t in threads {
        let mut joined: Vec<Evidence> = owners
            .by_ev
            .iter()
            .filter(|(_, (id, via))| *id == t.id && *via != Via::Attached)
            .map(|(ev, _)| ev.clone())
            .collect();
        joined.sort_by_key(|e| e.to_string());
        t.joined = joined;
    }
}

/// Whether `ev` has one owner: PRs, tickets and deploys, not sessions.
pub fn ownable(ev: &Evidence) -> bool {
    !matches!(ev, Evidence::Session(_))
}

fn branch(e: &FactEntry) -> Option<&str> {
    e.facts.iter().find_map(|f| match f {
        Fact::Branch { name } => Some(name.as_str()),
        _ => None,
    })
}

/// What counts as new activity on a piece of evidence: who is asked to
/// review it, and the newest comment that mentions me (a `mention` fact, or
/// a ticket card's `comment-for-me`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requested: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mention_at: Option<Time>,
}

impl Activity {
    pub fn of(e: Option<&FactEntry>) -> Activity {
        let mut a = Activity::default();
        for f in e.map(|e| e.facts.as_slice()).unwrap_or_default() {
            match f {
                Fact::Review { requested, .. } => a.requested.extend(requested.iter().cloned()),
                // A card comment for me is a mention too.
                Fact::Mention { at } | Fact::CommentForMe { at, .. } => {
                    a.mention_at = a.mention_at.max(Some(*at))
                }
                _ => {}
            }
        }
        a
    }

    /// Whether `self` (now) holds something `seen` didn't: a new review
    /// request, or a newer mention.
    pub fn is_new_since(&self, seen: &Activity) -> bool {
        self.requested.iter().any(|r| !seen.requested.contains(r))
            || match (self.mention_at, seen.mention_at) {
                (Some(now), Some(then)) => now > then,
                (Some(_), None) => true,
                (None, _) => false,
            }
    }
}

/// One dismissed piece of evidence and the activity it had then.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ignored {
    pub dismissed_at: Time,
    pub dismissed_by: Author,
    #[serde(flatten)]
    pub seen: Activity,
}

/// The ignore list, `<threads dir>/ignored.list.json`: dismissed evidence
/// by evidence. Written under the store lock.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IgnoreList {
    #[serde(default)]
    pub entries: BTreeMap<String, Ignored>,
}

pub fn ignored_path(threads_dir: &Path) -> PathBuf {
    threads_dir.join(IGNORED_FILE)
}

impl IgnoreList {
    /// Read the list; a missing file is an empty list.
    pub fn load(threads_dir: &Path) -> Result<IgnoreList> {
        let p = ignored_path(threads_dir);
        match std::fs::read_to_string(&p) {
            Ok(text) => serde_json::from_str(&text)
                .with_context(|| format!("cannot read ignore list {}", p.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(IgnoreList::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", p.display())),
        }
    }

    /// Write the list. The caller holds the store lock.
    pub fn save(&self, _lock: &FeedLock, threads_dir: &Path) -> Result<()> {
        std::fs::create_dir_all(threads_dir)?;
        write_atomic(
            &ignored_path(threads_dir),
            &(serde_json::to_string_pretty(self)? + "\n"),
        )
    }

    /// Dismiss `ev` with the activity `entry` shows now. Dismissing again
    /// moves the mark up to the newest activity.
    pub fn dismiss(&mut self, ev: &Evidence, entry: Option<&FactEntry>, at: Time, by: &Author) {
        self.entries.insert(
            ev.to_string(),
            Ignored {
                dismissed_at: at,
                dismissed_by: by.clone(),
                seen: Activity::of(entry),
            },
        );
    }
}

/// One piece of evidence no thread owns.
#[derive(Debug, Clone, PartialEq)]
pub struct Unclaimed {
    pub evidence: Evidence,
    pub entry: FactEntry,
    /// Dismissed, then back because of new activity.
    pub resurfaced: bool,
}

/// The evidence in `facts` that no thread owns and the ignore list doesn't
/// hide, newest activity first.
pub fn unclaimed(owners: &Owners, facts: &FactsCache, ignored: &IgnoreList) -> Vec<Unclaimed> {
    let mut out: Vec<Unclaimed> = facts
        .entries
        .iter()
        .filter_map(|(k, e)| {
            let ev: Evidence = k.parse().ok()?;
            if !ownable(&ev) || owners.owner(&ev).is_some() {
                return None;
            }
            let resurfaced = match ignored.entries.get(k) {
                Some(i) if Activity::of(Some(e)).is_new_since(&i.seen) => true,
                Some(_) => return None,
                None => false,
            };
            Some(Unclaimed {
                evidence: ev,
                entry: e.clone(),
                resurfaced,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        let at = |u: &Unclaimed| u.entry.updated_at.unwrap_or(u.entry.fetched_at);
        at(b)
            .cmp(&at(a))
            .then(a.evidence.to_string().cmp(&b.evidence.to_string()))
    });
    out
}
