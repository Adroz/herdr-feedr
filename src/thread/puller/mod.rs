//! The puller (SPEC §10.3): fetches facts into the facts cache. Each
//! source is a pure function from a raw response to cache entries
//! ([`github`], [`ci`], [`tickets`]); this module is the thin IO around them: running
//! `gh` and `curl` ([`rest`]), the loop, and the one-instance lock.

pub mod ci;
pub mod github;
pub mod rest;
pub mod tickets;

use super::facts::{FactEntry, FactsCache};
use super::store::Store;
use super::{clock, Evidence, Time};
use crate::config::{self, ThreadCiConfig, ThreadGithubConfig};
use crate::feed::lock::{self, LockError};
use anyhow::{anyhow, bail, Result};
use github::Var;
use serde_json::Value;
use std::time::{Duration, Instant};

/// Overrides the `gh` executable (tests point it at a fake).
pub const GH_ENV: &str = "FEEDR_GH_BIN";

/// How often the loop pulls GitHub: one search every 2 minutes stays far
/// inside GitHub's search and GraphQL limits.
pub const GITHUB_EVERY: Duration = Duration::from_secs(120);

/// How long one `gh` call may run before the puller gives up on it.
pub const GH_TIMEOUT: Duration = Duration::from_secs(60);

/// How often the loop pulls CI (SPEC §10.7).
pub const CI_EVERY: Duration = Duration::from_secs(300);

/// Done and parked threads older than this move to the archive on each turn
/// of the loop, even when no weekly report runs `thread archive`.
pub const ARCHIVE_AFTER: chrono::TimeDelta = chrono::TimeDelta::days(14);

/// Run `gh api graphql` with `query` and `vars`, and return its JSON. A
/// response with GraphQL errors is returned as is (`gh` exits non-zero
/// for those), so the source can say what failed.
fn gh_graphql(query: &str, vars: &[Var]) -> Result<Value> {
    let bin = rest::bin(GH_ENV, "gh");
    let mut cmd = std::process::Command::new(&bin);
    cmd.args(["api", "graphql", "-f"])
        .arg(format!("query={query}"));
    for v in vars {
        match v {
            Var::Str(k, val) => cmd.arg("-f").arg(format!("{k}={val}")),
            Var::Int(k, val) => cmd.arg("-F").arg(format!("{k}={val}")),
        };
    }
    let out = rest::output_within(&mut cmd, GH_TIMEOUT)
        .map_err(|e| anyhow!("cannot run {}: {e}", bin.to_string_lossy()))?;
    match serde_json::from_slice::<Value>(&out.stdout) {
        Ok(v) => Ok(v),
        Err(_) => {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("gh api graphql failed: {}", err.trim())
        }
    }
}

/// One full GitHub pull: search my open PRs and replace GitHub's entries.
/// A failed pull keeps the old entries and records the error.
pub fn pull_github(store: &Store, cfg: &ThreadGithubConfig, now: Time) -> Result<usize> {
    let terms = github::search_terms(cfg.search.as_deref());
    let found = gh_graphql(&github::search_query(), &[Var::Str("q".into(), terms)])
        .and_then(|resp| github::search_facts(&resp, now, &cfg.labels))
        .and_then(|found| with_held_prs(store, found, now, cfg));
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

/// Add the PRs the search, which finds only my open PRs, missed: those a
/// bot opened for me (SPEC §10.7), and every PR a live thread holds,
/// attached or owned by branch or join, whoever wrote it and whether open,
/// merged or closed. One lookup by number.
fn with_held_prs(
    store: &Store,
    mut found: Vec<(Evidence, FactEntry)>,
    now: Time,
    cfg: &ThreadGithubConfig,
) -> Result<Vec<(Evidence, FactEntry)>> {
    let cache = FactsCache::load(store.dir())?;
    let mut live = store.list_live()?;
    super::matching::fill_joined(&mut live, &store.list_all()?, &cache);
    let held = live
        .iter()
        .flat_map(|t| super::facts::checkable(t).cloned().collect::<Vec<_>>());
    let mut missed: Vec<Evidence> = cache
        .created_prs
        .keys()
        .filter_map(|k| k.parse::<Evidence>().ok())
        .chain(held)
        .filter(|ev| matches!(ev, Evidence::Pr { .. }))
        .filter(|ev| !found.iter().any(|(e, _)| e == ev))
        .collect();
    missed.sort_by_key(|e| e.to_string());
    missed.dedup();
    let prs: Vec<(&str, u64)> = missed
        .iter()
        .filter_map(|ev| match ev {
            Evidence::Pr { repo, number } => Some((repo.as_str(), *number)),
            _ => None,
        })
        .collect();
    if !prs.is_empty() {
        let (query, vars) = github::prs_query(&prs);
        found.extend(github::prs_facts(
            &gh_graphql(&query, &vars)?,
            now,
            &cfg.labels,
        )?);
    }
    Ok(found)
}

/// What a re-pull of one thread fetched: how many of its PRs, cards and
/// deploys each source answered for, and how many it holds in all.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pulled {
    pub held: usize,
    pub prs: usize,
    pub tickets: usize,
    pub deploys: usize,
}

/// Re-pull one thread now (`feedr thread pull <id>`, `r`): look up each of
/// its PRs, cards and deploys (attached, or owned by branch or join) and
/// merge only their entries. Every source is tried; a source without
/// config or a token is skipped. Fails with every failing source's error.
pub fn pull_thread(store: &Store, id: &str, now: Time) -> Result<Pulled> {
    let cfg = config::load_threads_config(&config::default_config_dir());
    if store.is_archived(id) {
        bail!("thread {id} is archived; archived threads are not pulled");
    }
    let mut t = store.load(id)?;
    let facts = FactsCache::load(store.dir())?;
    super::matching::fill_joined(std::slice::from_mut(&mut t), &store.list_all()?, &facts);
    let held: Vec<&Evidence> = super::facts::checkable(&t).collect();
    let mut prs = Vec::new();
    let mut cards = Vec::new();
    let mut deploys = Vec::new();
    for ev in &held {
        match ev {
            Evidence::Pr { repo, number } => prs.push((repo.as_str(), *number)),
            Evidence::Ticket { id } => cards.push(id.clone()),
            Evidence::Deploy { pipeline, build } => {
                deploys.push((pipeline.as_str(), build.as_str()))
            }
            Evidence::Session(_) => {}
        }
    }
    let mut errors = Vec::new();
    let mut count = |r: Result<usize>| {
        r.unwrap_or_else(|e| {
            errors.push(format!("{e:#}"));
            0
        })
    };
    let out = Pulled {
        held: held.len(),
        prs: count(pull_prs(store, &prs, &cfg.github, now)),
        tickets: count(tickets::pull_cards(store, &cards, &cfg.tickets, now)),
        deploys: count(pull_deploys(store, &deploys, &cfg.ci, now)),
    };
    if errors.is_empty() {
        Ok(out)
    } else {
        bail!("{}", errors.join("; "))
    }
}

/// Look these PRs up by number and merge their entries.
fn pull_prs(
    store: &Store,
    prs: &[(&str, u64)],
    cfg: &ThreadGithubConfig,
    now: Time,
) -> Result<usize> {
    if prs.is_empty() {
        return Ok(0);
    }
    let (query, vars) = github::prs_query(prs);
    let entries = github::prs_facts(&gh_graphql(&query, &vars)?, now, &cfg.labels)?;
    let n = entries.len();
    FactsCache::update(store.dir(), |c| c.merge(entries))?;
    Ok(n)
}

/// Fetch these deploys by number and merge their entries. Without CI
/// config or a token nothing is fetched.
fn pull_deploys(
    store: &Store,
    deploys: &[(&str, &str)],
    cfg: &ThreadCiConfig,
    now: Time,
) -> Result<usize> {
    if deploys.is_empty() {
        return Ok(0);
    }
    let (Some(api), Some(service)) = (cfg.api.as_deref(), cfg.token_service.as_deref()) else {
        return Ok(0);
    };
    let Some(token) = rest::keychain_token(service, None) else {
        return Ok(0);
    };
    let api = api.trim_end_matches('/');
    let mut entries = Vec::new();
    for (pipeline, build) in deploys {
        let url = format!("{api}/pipelines/{pipeline}/builds/{build}");
        if let Some(resp) = ci_get(&url, &token)? {
            entries.push(ci::build_facts(pipeline, &resp, cfg, now)?);
        }
    }
    let n = entries.len();
    FactsCache::update(store.dir(), |c| c.merge(entries))?;
    Ok(n)
}

/// GET `url` from the CI API. A 404 is `None`.
fn ci_get(url: &str, token: &str) -> Result<Option<Value>> {
    let resp = rest::get(url, token)?;
    match resp.status {
        404 => Ok(None),
        200..=299 => Ok(Some(serde_json::from_str(&resp.body).map_err(|e| {
            anyhow!("CI answered {url} with something that isn't JSON: {e}")
        })?)),
        c => bail!("CI answered {url} with HTTP {c}"),
    }
}

/// One full CI pull (SPEC §10.7): list each configured pipeline's builds,
/// fetch by number any deploy a live thread holds that the lists missed,
/// and replace CI's entries and PR links. Without config or a token the
/// source is unverified: nothing is fetched and its evidence reads unverified.
/// A failed pull keeps the old entries and records the error.
pub fn pull_ci(store: &Store, cfg: &ThreadCiConfig, now: Time) -> Result<()> {
    let (Some(api), Some(service)) = (cfg.api.as_deref(), cfg.token_service.as_deref()) else {
        return FactsCache::update(store.dir(), |c| {
            c.source_unverified(ci::SOURCE, "CI not configured".into())
        });
    };
    let Some(token) = rest::keychain_token(service, None) else {
        return FactsCache::update(store.dir(), |c| {
            c.source_unverified(ci::SOURCE, "no CI token".into())
        });
    };
    match fetch_ci(store, api.trim_end_matches('/'), &token, cfg, now) {
        Ok(found) => FactsCache::update(store.dir(), |c| {
            c.replace_source(ci::SOURCE, found.deploys, now);
            c.replace_created_prs(ci::SOURCE, found.created_prs);
        }),
        Err(e) => {
            let why = format!("{e:#}");
            FactsCache::update(store.dir(), |c| c.source_failed(ci::SOURCE, why))?;
            Err(e)
        }
    }
}

fn fetch_ci(
    store: &Store,
    api: &str,
    token: &str,
    cfg: &ThreadCiConfig,
    now: Time,
) -> Result<ci::CiFacts> {
    let cache = FactsCache::load(store.dir())?;
    let mut live = store.list_live()?;
    super::matching::fill_joined(&mut live, &store.list_all()?, &cache);
    let held: std::collections::BTreeSet<String> = live
        .iter()
        .filter(|t| !t.claim().is_some_and(|c| c.state.is_final()))
        .flat_map(|t| super::facts::checkable(t).cloned().collect::<Vec<_>>())
        .filter(|ev| matches!(ev, Evidence::Deploy { .. }))
        .map(|ev| ev.to_string())
        .collect();
    let mut out = ci::CiFacts::default();
    for p in &cfg.pipelines {
        let url = format!("{api}/pipelines/{p}/builds?per_page=100");
        let resp = ci_get(&url, token)?.ok_or_else(|| anyhow!("CI has no pipeline {p}"))?;
        let found = ci::builds_facts(p, &resp, cfg, &held, now)?;
        out.deploys.extend(found.deploys);
        out.created_prs.extend(found.created_prs);
    }
    for key in &held {
        if out.deploys.iter().any(|(e, _)| e.to_string() == *key) {
            continue;
        }
        let Ok(Evidence::Deploy { pipeline, build }) = key.parse::<Evidence>() else {
            continue;
        };
        let url = format!("{api}/pipelines/{pipeline}/builds/{build}");
        // A build CI doesn't have stays out: stale rule 2 calls it missing.
        if let Some(resp) = ci_get(&url, token)? {
            out.deploys
                .push(ci::build_facts(&pipeline, &resp, cfg, now)?);
        }
    }
    Ok(out)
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

/// Set by herdr in the processes it starts, the startup hook's puller among
/// them: the herdr that started the puller listens there.
const HERDR_SOCKET_ENV: &str = "HERDR_SOCKET_PATH";

/// True when nothing listens at herdr's socket any more. Only a connect, not
/// a request: the puller never calls herdr.
fn herdr_gone(socket: &std::path::Path) -> bool {
    std::os::unix::net::UnixStream::connect(socket).is_err()
}

/// `feedr thread puller`: pull every source on its schedule (GitHub every
/// 2 minutes, CI every 5), for ever (or once with `once`, failing if the
/// pull fails). Only one runs at a time: a second exits at once, quietly,
/// so the startup hook can start one on every herdr start.
pub fn run(store: &Store, once: bool) -> Result<()> {
    std::fs::create_dir_all(store.dir())?;
    let _only = match lock::acquire(&store.dir().join("puller"), Duration::ZERO) {
        Ok(l) => l,
        Err(LockError::Timeout { .. }) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let herdr = (!once)
        .then(|| std::env::var_os(HERDR_SOCKET_ENV))
        .flatten()
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from);
    let mut next_ci = Instant::now();
    loop {
        if herdr.as_deref().is_some_and(herdr_gone) {
            return Ok(());
        }
        archive_old_or_warn(store, clock::now()?);
        // One read of config.toml per turn, shared by every source.
        let cfg = config::load_threads_config(&config::default_config_dir());
        // CI first, so GitHub looks up the PRs CI just linked to me.
        let mut ci = Ok(());
        if Instant::now() >= next_ci {
            next_ci = Instant::now() + CI_EVERY;
            ci = pull_ci(store, &cfg.ci, clock::now()?);
        }
        let github = pull_github(store, &cfg.github, clock::now()?).map(|_| ());
        // A card the board refuses doesn't fail the pull (SPEC §10.8).
        if let Err(e) = tickets::pull(store, &cfg.tickets, clock::now()?) {
            eprintln!("feedr: puller: {e:#}");
        }
        let errors: Vec<String> = [ci.err(), github.err()]
            .into_iter()
            .flatten()
            .map(|e| format!("{e:#}"))
            .collect();
        if once {
            return match errors.as_slice() {
                [] => Ok(()),
                _ => Err(anyhow!("{}", errors.join("; "))),
            };
        }
        for e in errors {
            eprintln!("feedr: puller: {e}");
        }
        std::thread::sleep(GITHUB_EVERY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn herdr_is_gone_when_nothing_listens_at_its_socket() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("herdr.sock");
        assert!(herdr_gone(&sock));
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        assert!(!herdr_gone(&sock));
        drop(listener);
        // On macOS a child another test forks in the moment between bind
        // and close-on-exec can hold the listener until it execs: wait.
        let gone = (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            herdr_gone(&sock)
        });
        assert!(gone, "a socket file nobody listens on");
    }
}
