//! The puller (SPEC §10.3): fetches facts into the facts cache. Each
//! source is a pure function from a raw response to cache entries
//! ([`github`]); this module is the thin IO around them: running `gh`, the
//! loop, and the one-instance lock.

pub mod github;
pub mod tickets;

use super::facts::FactsCache;
use super::store::Store;
use super::{clock, Evidence, Time};
use crate::config::{self, ThreadGithubConfig};
use crate::feed::lock::{self, LockError};
use anyhow::{anyhow, bail, Result};
use github::Var;
use serde_json::Value;
use std::time::Duration;

/// Overrides the `gh` executable (tests point it at a fake).
pub const GH_ENV: &str = "FEEDR_GH_BIN";

/// How often the loop pulls GitHub: one search every 2 minutes stays far
/// inside GitHub's search and GraphQL limits.
pub const GITHUB_EVERY: Duration = Duration::from_secs(120);

/// Done and parked threads older than this move to the archive on each turn
/// of the loop, even when no weekly report runs `thread archive`.
pub const ARCHIVE_AFTER: chrono::TimeDelta = chrono::TimeDelta::days(14);

/// Run `gh api graphql` with `query` and `vars`, and return its JSON. A
/// response with GraphQL errors is returned as is (`gh` exits non-zero
/// for those), so the source can say what failed.
fn gh_graphql(query: &str, vars: &[Var]) -> Result<Value> {
    let bin = std::env::var_os(GH_ENV)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "gh".into());
    let mut cmd = std::process::Command::new(&bin);
    cmd.args(["api", "graphql", "-f"])
        .arg(format!("query={query}"));
    for v in vars {
        match v {
            Var::Str(k, val) => cmd.arg("-f").arg(format!("{k}={val}")),
            Var::Int(k, val) => cmd.arg("-F").arg(format!("{k}={val}")),
        };
    }
    let out = cmd
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| anyhow!("cannot run {}: {e}", bin.to_string_lossy()))?;
    match serde_json::from_slice::<Value>(&out.stdout) {
        Ok(v) => Ok(v),
        Err(_) => {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("gh api graphql failed: {}", err.trim())
        }
    }
}

fn github_config() -> ThreadGithubConfig {
    config::load_threads_config(&config::default_config_dir()).github
}

/// One full GitHub pull: search my open PRs and replace GitHub's entries.
/// A failed pull keeps the old entries and records the error.
pub fn pull_github(store: &Store, now: Time) -> Result<usize> {
    let cfg = github_config();
    let terms = github::search_terms(cfg.search.as_deref());
    let found = gh_graphql(&github::search_query(), &[Var::Str("q".into(), terms)])
        .and_then(|resp| github::search_facts(&resp, now, &cfg.labels));
    match found {
        Ok(entries) => {
            let n = entries.len();
            FactsCache::update(store.dir(), |c| {
                c.replace_source(github::SOURCE, entries, now)
            })?;
            Ok(n)
        }
        Err(e) => {
            let why = format!("{e:#}");
            FactsCache::update(store.dir(), |c| c.source_failed(github::SOURCE, why))?;
            Err(e)
        }
    }
}

/// Re-pull one thread now (`feedr thread pull <id>`): look up each of its
/// PRs by number and replace only their entries. Returns how many PRs
/// GitHub answered for.
pub fn pull_thread(store: &Store, id: &str, now: Time) -> Result<usize> {
    if store.is_archived(id) {
        bail!("thread {id} is archived; archived threads are not pulled");
    }
    let t = store.load(id)?;
    let prs: Vec<(&str, u64)> = t
        .evidence
        .iter()
        .filter_map(|a| match &a.evidence {
            Evidence::Pr { repo, number } => Some((repo.as_str(), *number)),
            _ => None,
        })
        .collect();
    if prs.is_empty() {
        return Ok(0);
    }
    let cfg = github_config();
    let (query, vars) = github::prs_query(&prs);
    let entries = github::prs_facts(&gh_graphql(&query, &vars)?, now, &cfg.labels)?;
    let n = entries.len();
    FactsCache::update(store.dir(), |c| c.merge(entries))?;
    Ok(n)
}

/// The backstop: archive done and parked threads that finished more than
/// [`ARCHIVE_AFTER`] before `now`. A failure is warned about, not fatal.
fn archive_old_or_warn(store: &Store, now: Time) {
    let cutoff = now - ARCHIVE_AFTER;
    let moved = store
        .lock()
        .and_then(|lock| store.archive_finished(&lock, |at| at < cutoff));
    if let Err(e) = moved {
        eprintln!("feedr: puller: archive: {e:#}");
    }
}

/// `feedr thread puller`: pull every source on its schedule, for ever
/// (or once with `once`, failing if the pull fails). Only one runs at a time: a second exits at once,
/// quietly, so the startup hook can start one on every herdr start.
pub fn run(store: &Store, once: bool) -> Result<()> {
    std::fs::create_dir_all(store.dir())?;
    let _only = match lock::acquire(&store.dir().join("puller"), Duration::ZERO) {
        Ok(l) => l,
        Err(LockError::Timeout { .. }) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    loop {
        archive_old_or_warn(store, clock::now()?);
        let pulled = pull_github(store, clock::now()?);
        tickets::pull_or_warn(store, clock::now()?);
        if once {
            return pulled.map(|_| ());
        }
        if let Err(e) = pulled {
            eprintln!("feedr: puller: {e:#}");
        }
        std::thread::sleep(GITHUB_EVERY);
    }
}
