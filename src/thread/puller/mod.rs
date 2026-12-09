//! The puller (SPEC §10.3): fetches facts into the facts cache. Each
//! source is a pure function from a raw response to cache entries
//! ([`github`], [`ci`], [`tickets`]); this module is the thin IO around them: running
//! `gh` and `curl`, the loop, and the one-instance lock.

pub mod ci;
pub mod github;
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

/// How often the loop pulls CI (SPEC §10.7).
pub const CI_EVERY: Duration = Duration::from_secs(300);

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
        .and_then(|resp| github::search_facts(&resp, now, &cfg.labels))
        .and_then(|found| with_created_prs(store, found, now, &cfg));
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

/// Add the PRs a bot opened for me (SPEC §10.7) that the search, which
/// finds only PRs I authored, missed: one lookup by number.
fn with_created_prs(
    store: &Store,
    mut found: Vec<(Evidence, FactEntry)>,
    now: Time,
    cfg: &ThreadGithubConfig,
) -> Result<Vec<(Evidence, FactEntry)>> {
    let links = FactsCache::load(store.dir())?.created_prs;
    let missed: Vec<Evidence> = links
        .keys()
        .filter_map(|k| k.parse::<Evidence>().ok())
        .filter(|ev| !found.iter().any(|(e, _)| e == ev))
        .collect();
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

/// Re-pull one thread now (`feedr thread pull <id>`): look up each of its
/// PRs by number and replace only their entries. Returns how many PRs
/// GitHub answered for.
pub fn pull_thread(store: &Store, id: &str, now: Time) -> Result<usize> {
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

/// Overrides the `curl` executable (tests point it at a fake).
pub const CURL_ENV: &str = "FEEDR_CURL_BIN";

/// Overrides the macOS `security` executable that reads the keychain.
pub const SECURITY_ENV: &str = "FEEDR_SECURITY_BIN";

fn bin(env: &str, default: &str) -> std::ffi::OsString {
    std::env::var_os(env)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.into())
}

/// The CI token from the keychain (`security find-generic-password`), or
/// `None` when there is none, or no keychain.
fn ci_token(service: &str) -> Option<String> {
    let mut cmd = std::process::Command::new(bin(SECURITY_ENV, "security"));
    cmd.arg("find-generic-password");
    if let Ok(user) = std::env::var("USER") {
        cmd.args(["-a", &user]);
    }
    let out = cmd
        .args(["-s", service, "-w"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let token = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !token.is_empty()).then_some(token)
}

/// GET `url` from the CI API with `curl`. The token goes in on stdin as
/// curl config, so it never shows in the process list. A 404 is `None`.
fn ci_get(url: &str, token: &str) -> Result<Option<Value>> {
    use std::io::Write as _;
    let curl = bin(CURL_ENV, "curl");
    let mut child = std::process::Command::new(&curl)
        .args(["-sS", "-w", r"\n%{http_code}", "--config", "-", url])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| anyhow!("cannot run {}: {e}", curl.to_string_lossy()))?;
    if let Some(mut stdin) = child.stdin.take() {
        // A curl that exits early closes its stdin; the error then shows below.
        let _ = writeln!(stdin, "header = \"Authorization: Bearer {token}\"");
    }
    let out = child.wait_with_output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code) = text
        .trim_end()
        .rsplit_once('\n')
        .unwrap_or(("", text.trim()));
    match code {
        "404" => Ok(None),
        c if c.starts_with('2') => {
            Ok(Some(serde_json::from_str(body).map_err(|e| {
                anyhow!("CI answered {url} with something that isn't JSON: {e}")
            })?))
        }
        _ if !out.status.success() => {
            bail!(
                "curl {url} failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )
        }
        c => bail!("CI answered {url} with HTTP {c}"),
    }
}

/// One full CI pull (SPEC §10.7): list each configured pipeline's builds,
/// fetch by number any deploy a live thread holds that the lists missed,
/// and replace CI's entries and PR links. Without config or a token the
/// source is unverified: nothing is fetched and its evidence reads unverified.
/// A failed pull keeps the old entries and records the error.
pub fn pull_ci(store: &Store, now: Time) -> Result<()> {
    let cfg = config::load_threads_config(&config::default_config_dir()).ci;
    let (Some(api), Some(service)) = (cfg.api.as_deref(), cfg.token_service.as_deref()) else {
        return FactsCache::update(store.dir(), |c| {
            c.source_unverified(ci::SOURCE, "CI not configured".into())
        });
    };
    let Some(token) = ci_token(service) else {
        return FactsCache::update(store.dir(), |c| {
            c.source_unverified(ci::SOURCE, "no CI token".into())
        });
    };
    match fetch_ci(store, api.trim_end_matches('/'), &token, &cfg, now) {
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
    let held: std::collections::BTreeSet<String> = store
        .list_live()?
        .iter()
        .filter(|t| !t.claim().is_some_and(|c| c.state.is_final()))
        .flat_map(|t| t.evidence.iter())
        .filter(|a| matches!(a.evidence, Evidence::Deploy { .. }))
        .map(|a| a.evidence.to_string())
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

/// `feedr thread puller`: pull every source on its schedule (GitHub every
/// 2 minutes, CI every 5), for ever
/// (or once with `once`, failing if the pull fails). Only one runs at a time: a second exits at once,
/// quietly, so the startup hook can start one on every herdr start.
pub fn run(store: &Store, once: bool) -> Result<()> {
    std::fs::create_dir_all(store.dir())?;
    let _only = match lock::acquire(&store.dir().join("puller"), Duration::ZERO) {
        Ok(l) => l,
        Err(LockError::Timeout { .. }) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let mut next_ci = Instant::now();
    loop {
        // CI first, so GitHub looks up the PRs CI just linked to me.
        let mut ci = Ok(());
        if Instant::now() >= next_ci {
            next_ci = Instant::now() + CI_EVERY;
            ci = pull_ci(store, clock::now()?);
        }
        let github = pull_github(store, clock::now()?).map(|_| ());
        tickets::pull_or_warn(store, clock::now()?);
        if once {
            return github.and(ci);
        }
        for e in [ci.err(), github.err()].into_iter().flatten() {
            eprintln!("feedr: puller: {e:#}");
        }
        std::thread::sleep(GITHUB_EVERY);
    }
}
