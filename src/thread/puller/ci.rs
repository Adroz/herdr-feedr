//! The CI facts source (SPEC §10.7): pure functions from the CI REST API's
//! build lists to facts-cache entries. Deploy builds become deploy
//! evidence with their result; a build that opened a PR for me becomes a
//! PR link. The IO (running `curl` with the keychain token) is in
//! [`super`].

use crate::config::ThreadCiConfig;
use crate::thread::facts::{CreatedPr, DeployResult, Fact, FactEntry};
use crate::thread::{Evidence, Time};
use anyhow::{bail, Result};
use serde_json::Value;
use std::collections::BTreeSet;

pub const SOURCE: &str = "ci";

/// What one build list holds for the cache.
#[derive(Debug, Default, PartialEq)]
pub struct CiFacts {
    /// Deploy builds, as `deploy:<pipeline>/<number>` evidence.
    pub deploys: Vec<(Evidence, FactEntry)>,
    /// PRs a build opened for me.
    pub created_prs: Vec<(Evidence, CreatedPr)>,
}

/// The facts in one build list (`GET <api>/pipelines/<pipeline>/builds`).
/// A build counts when I started it: I am its creator, or the
/// `started_by_key` meta-data names me. Of those, deploys (per
/// `[threads.ci.deploy]`) are recorded with their result, and a build
/// with a PR URL in `pr_key` meta-data links that PR to me. Builds in
/// `held` (deploy evidence a thread holds) are recorded as deploys
/// whoever started them.
pub fn builds_facts(
    pipeline: &str,
    resp: &Value,
    cfg: &ThreadCiConfig,
    held: &BTreeSet<String>,
    now: Time,
) -> Result<CiFacts> {
    let Some(builds) = resp.as_array() else {
        bail!("CI build list for {pipeline} failed: {}", message(resp));
    };
    let mut out = CiFacts::default();
    for b in builds {
        let Some((ev, entry)) = deploy_entry(pipeline, b, cfg, now) else {
            continue;
        };
        let mine = started_by_me(b, cfg);
        if held.contains(&ev.to_string()) || (mine && is_deploy(&ev, b, cfg)) {
            out.deploys.push((ev.clone(), entry));
        }
        if let (true, Some(link)) = (mine, created_pr(&ev, b, cfg, now)) {
            out.created_prs.push(link);
        }
    }
    Ok(out)
}

/// One build (`GET <api>/pipelines/<pipeline>/builds/<number>`) as deploy
/// evidence, whoever started it: a thread holds it.
pub fn build_facts(
    pipeline: &str,
    resp: &Value,
    cfg: &ThreadCiConfig,
    now: Time,
) -> Result<(Evidence, FactEntry)> {
    match deploy_entry(pipeline, resp, cfg, now) {
        Some(e) => Ok(e),
        None => bail!("CI build lookup for {pipeline} failed: {}", message(resp)),
    }
}

/// The CI API's error message, if the response has one.
fn message(resp: &Value) -> String {
    resp["message"]
        .as_str()
        .unwrap_or("not a build list")
        .to_string()
}

fn started_by_me(b: &Value, cfg: &ThreadCiConfig) -> bool {
    let Some(me) = cfg.me.as_deref() else {
        return false;
    };
    b.pointer("/creator/id").and_then(Value::as_str) == Some(me)
        || cfg
            .started_by_key
            .as_deref()
            .and_then(|k| b["meta_data"][k].as_str())
            == Some(me)
}

fn is_deploy(ev: &Evidence, b: &Value, cfg: &ThreadCiConfig) -> bool {
    let d = &cfg.deploy;
    let Evidence::Deploy { pipeline, .. } = ev else {
        return false;
    };
    d.pipelines.iter().any(|p| p == pipeline)
        || d.message_prefix
            .as_deref()
            .filter(|p| !p.is_empty())
            .is_some_and(|p| b["message"].as_str().unwrap_or("").starts_with(p))
        || item(b, cfg).is_some()
}

fn item(b: &Value, cfg: &ThreadCiConfig) -> Option<String> {
    let key = cfg.deploy.item_env.as_deref()?;
    b["env"][key]
        .as_str()
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

/// A build as deploy evidence and its entry. `None` for something that
/// isn't a build (no number).
fn deploy_entry(
    pipeline: &str,
    b: &Value,
    cfg: &ThreadCiConfig,
    now: Time,
) -> Option<(Evidence, FactEntry)> {
    let number = b["number"].as_u64()?;
    let pipeline = b
        .pointer("/pipeline/slug")
        .and_then(Value::as_str)
        .unwrap_or(pipeline);
    let ev = Evidence::Deploy {
        pipeline: pipeline.to_string(),
        build: number.to_string(),
    };
    let result = match b["state"].as_str() {
        Some("passed") => DeployResult::Passed,
        Some("failed") => DeployResult::Failed,
        Some("canceled" | "canceling" | "skipped" | "not_run") => DeployResult::Canceled,
        _ => DeployResult::Running,
    };
    let time = |k: &str| {
        b[k].as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
    };
    Some((
        ev,
        FactEntry {
            source: SOURCE.to_string(),
            fetched_at: now,
            url: b["web_url"].as_str().map(str::to_string),
            title: b["message"].as_str().map(str::to_string),
            updated_at: time("finished_at").or_else(|| time("created_at")),
            facts: vec![Fact::Deploy {
                result,
                item: item(b, cfg),
            }],
        },
    ))
}

fn created_pr(
    build: &Evidence,
    b: &Value,
    cfg: &ThreadCiConfig,
    now: Time,
) -> Option<(Evidence, CreatedPr)> {
    let url = b["meta_data"][cfg.pr_key.as_deref()?].as_str()?;
    let pr: Evidence = url.parse().ok()?;
    if !matches!(pr, Evidence::Pr { .. }) {
        return None;
    }
    let Evidence::Deploy { pipeline, build } = build else {
        return None;
    };
    Some((
        pr,
        CreatedPr {
            source: SOURCE.to_string(),
            fetched_at: now,
            build: format!("{pipeline}/{build}"),
            url: b["web_url"].as_str().map(str::to_string),
            started_by: cfg.me.clone()?,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CiDeployConfig;

    fn now() -> Time {
        chrono::DateTime::parse_from_rfc3339("2026-12-09T10:00:00+11:00").unwrap()
    }

    fn fixture(name: &str) -> Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/thread/puller/fixtures")
            .join(name);
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn cfg() -> ThreadCiConfig {
        ThreadCiConfig {
            me: Some("user-me".into()),
            started_by_key: Some("started-by".into()),
            pr_key: Some("pr-url".into()),
            deploy: CiDeployConfig {
                message_prefix: Some("Deploy ".into()),
                item_env: Some("RELEASE_ITEM".into()),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn deploys(f: &CiFacts) -> Vec<(String, Vec<Fact>)> {
        f.deploys
            .iter()
            .map(|(ev, e)| (ev.to_string(), e.facts.clone()))
            .collect()
    }

    fn deploy(result: DeployResult, item: &str) -> Vec<Fact> {
        vec![Fact::Deploy {
            result,
            item: Some(item.into()),
        }]
    }

    #[test]
    fn my_deploy_builds_are_recorded_with_their_result() {
        let f = builds_facts(
            "widget-release",
            &fixture("ci-builds.json"),
            &cfg(),
            &BTreeSet::new(),
            now(),
        )
        .unwrap();
        // 41 I created; 40 a bot ran for me (meta-data); 39 is someone
        // else's; 38 is mine but not a deploy.
        assert_eq!(
            deploys(&f),
            [
                (
                    "deploy:widget-release/41".into(),
                    deploy(DeployResult::Passed, "gear-ratio")
                ),
                (
                    "deploy:widget-release/40".into(),
                    deploy(DeployResult::Failed, "lever-arm")
                ),
            ]
        );
        let (_, e) = &f.deploys[0];
        assert_eq!(e.source, "ci");
        assert_eq!(e.fetched_at, now());
        assert_eq!(
            e.url.as_deref(),
            Some("https://ci.example.com/acme/widget-release/builds/41")
        );
        assert_eq!(e.title.as_deref(), Some("Deploy gear-ratio (build 3080)"));
        assert_eq!(
            e.updated_at.map(|t| t.to_rfc3339()),
            Some("2026-12-09T08:12:00+00:00".into())
        );
    }

    #[test]
    fn a_deploy_pipeline_makes_every_build_in_it_a_deploy() {
        let mut c = cfg();
        c.deploy = CiDeployConfig {
            pipelines: vec!["widget-release".into()],
            ..Default::default()
        };
        let f = builds_facts(
            "widget-release",
            &fixture("ci-builds.json"),
            &c,
            &BTreeSet::new(),
            now(),
        )
        .unwrap();
        let evs: Vec<String> = deploys(&f).into_iter().map(|(e, _)| e).collect();
        assert_eq!(
            evs,
            [
                "deploy:widget-release/41",
                "deploy:widget-release/40",
                "deploy:widget-release/38"
            ]
        );
        assert_eq!(
            f.deploys[0].1.facts,
            [Fact::Deploy {
                result: DeployResult::Passed,
                item: None
            }]
        );
    }

    #[test]
    fn a_held_build_is_recorded_whoever_started_it() {
        let held: BTreeSet<String> = ["deploy:widget-release/39".to_string()].into();
        let f = builds_facts(
            "widget-release",
            &fixture("ci-builds.json"),
            &cfg(),
            &held,
            now(),
        )
        .unwrap();
        assert!(deploys(&f).contains(&(
            "deploy:widget-release/39".into(),
            deploy(DeployResult::Running, "pulley")
        )));
    }

    #[test]
    fn a_build_that_opened_a_pr_for_me_links_the_pr() {
        let f = builds_facts(
            "batch-intake",
            &fixture("ci-builds.json"),
            &cfg(),
            &BTreeSet::new(),
            now(),
        )
        .unwrap();
        // 17 a bot ran for me; 16 for someone else.
        assert_eq!(f.created_prs.len(), 1);
        let (pr, link) = &f.created_prs[0];
        assert_eq!(pr.to_string(), "pr:acme/widgets#77");
        assert_eq!(
            link,
            &CreatedPr {
                source: "ci".into(),
                fetched_at: now(),
                build: "batch-intake/17".into(),
                url: Some("https://ci.example.com/acme/batch-intake/builds/17".into()),
                started_by: "user-me".into(),
            }
        );
    }

    #[test]
    fn without_my_id_nothing_is_mine() {
        let mut c = cfg();
        c.me = None;
        let f = builds_facts(
            "widget-release",
            &fixture("ci-builds.json"),
            &c,
            &BTreeSet::new(),
            now(),
        )
        .unwrap();
        assert_eq!(f, CiFacts::default());
    }

    #[test]
    fn an_error_response_fails_with_its_message() {
        let resp = serde_json::json!({"message": "Not Found"});
        let e = builds_facts("x", &resp, &cfg(), &BTreeSet::new(), now()).unwrap_err();
        assert!(e.to_string().contains("Not Found"), "{e}");
    }

    #[test]
    fn one_build_reads_as_deploy_evidence() {
        let b = &fixture("ci-builds.json")[2];
        let (ev, e) = build_facts("widget-release", b, &cfg(), now()).unwrap();
        assert_eq!(ev.to_string(), "deploy:widget-release/39");
        assert_eq!(e.facts, deploy(DeployResult::Running, "pulley"));
        assert!(build_facts(
            "x",
            &serde_json::json!({"message": "Not Found"}),
            &cfg(),
            now()
        )
        .is_err());
    }
}
