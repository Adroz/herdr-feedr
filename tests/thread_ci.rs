//! CI facts (SPEC §10.7) through the `feedr thread` CLI: deploy evidence
//! and stale rule 2 with a seeded facts cache, and the puller with a fake
//! `curl`, `security` and `gh`.

mod common;

use assert_cmd::Command;
use common::FakeHerdrBin;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const NOW: &str = "2026-12-09T10:00:00+11:00";
const FETCHED: &str = "2026-12-09T09:58:00+11:00";

fn thread(home: &Path) -> Command {
    let mut cmd = common::feedr_in(home);
    cmd.env("FEEDR_NOW", NOW)
        .env("CLAUDE_CODE_SESSION_ID", "sess-1")
        .arg("thread");
    cmd
}

fn ok(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "feedr failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn start(home: &Path, args: &[&str]) -> String {
    ok(thread(home).arg("start").args(args)).trim().to_string()
}

fn show(home: &Path, id: &str) -> Value {
    serde_json::from_str(&ok(thread(home).args(["show", id, "--json"]))).unwrap()
}

fn threads_dir(home: &Path) -> PathBuf {
    common::config_dir(home).join("threads")
}

fn cache(home: &Path) -> Value {
    serde_json::from_str(
        &std::fs::read_to_string(threads_dir(home).join("facts.cache.json")).unwrap(),
    )
    .unwrap()
}

fn seed(home: &Path, sources: Value, entries: Value) {
    let dir = threads_dir(home);
    std::fs::create_dir_all(&dir).unwrap();
    let c = json!({"sources": sources, "entries": entries});
    std::fs::write(dir.join("facts.cache.json"), c.to_string()).unwrap();
}

fn pulled() -> Value {
    json!({"github": {"fetched_at": FETCHED}, "ci": {"fetched_at": FETCHED}})
}

fn deploy_entry(result: &str) -> Value {
    json!({"source": "ci", "fetched_at": FETCHED,
           "facts": [{"fact": "deploy", "result": result, "item": "gear-ratio"}]})
}

fn merged_pr() -> Value {
    json!({"source": "github", "fetched_at": FETCHED,
           "facts": [{"fact": "pr", "state": "merged", "draft": false}]})
}

fn ready(home: &Path) -> String {
    start(
        home,
        &[
            "Ship gear ratio",
            "--state",
            "ready-to-close",
            "--evidence",
            "pr:acme/widgets#12",
            "--evidence",
            "deploy:widget-release/41",
        ],
    )
}

#[test]
fn a_deploy_shows_its_result_in_the_facts() {
    let home = tempfile::tempdir().unwrap();
    let id = ready(home.path());
    seed(
        home.path(),
        pulled(),
        json!({"pr:acme/widgets#12": merged_pr(),
               "deploy:widget-release/41": deploy_entry("passed")}),
    );
    let t = show(home.path(), &id);
    assert_eq!(t["stale"], json!([]));
    assert_eq!(t["unverified"], false);
    assert_eq!(
        t["facts"]["deploy:widget-release/41"]["facts"][0],
        json!({"fact": "deploy", "result": "passed", "item": "gear-ratio"})
    );
    let text = ok(thread(home.path()).args(["show", &id]));
    assert!(
        text.contains("  ✓ deploy widget-release/41 passed\n"),
        "{text}"
    );
}

#[test]
fn stale_rule_2_a_failed_deploy_on_a_ready_thread() {
    let home = tempfile::tempdir().unwrap();
    let id = ready(home.path());
    seed(
        home.path(),
        pulled(),
        json!({"pr:acme/widgets#12": merged_pr(),
               "deploy:widget-release/41": deploy_entry("failed")}),
    );
    let t = show(home.path(), &id);
    assert_eq!(
        t["state"], "ready-to-close",
        "stale never changes the state"
    );
    assert_eq!(
        t["stale"],
        json!([{"rule": "ready-but-unfinished",
                "why": "says ready, deploy widget-release/41 failed"}])
    );
    let text = ok(thread(home.path()).args(["show", &id]));
    assert!(
        text.contains("  ✗ deploy widget-release/41 failed\n"),
        "{text}"
    );
}

#[test]
fn stale_rule_2_a_missing_deploy_once_ci_has_pulled() {
    let home = tempfile::tempdir().unwrap();
    let id = ready(home.path());
    // CI has never pulled: nothing to say yet.
    seed(
        home.path(),
        json!({"github": {"fetched_at": FETCHED}}),
        json!({"pr:acme/widgets#12": merged_pr()}),
    );
    assert_eq!(show(home.path(), &id)["stale"], json!([]));
    // CI pulled and has no such build.
    seed(
        home.path(),
        pulled(),
        json!({"pr:acme/widgets#12": merged_pr()}),
    );
    assert_eq!(
        show(home.path(), &id)["stale"],
        json!([{"rule": "ready-but-unfinished",
                "why": "says ready, deploy widget-release/41 missing"}])
    );
    let text = ok(thread(home.path()).args(["show", &id]));
    assert!(
        text.contains("  ✗ deploy widget-release/41 missing\n"),
        "{text}"
    );
}

#[test]
fn stale_rule_2_names_an_open_pr_and_a_failed_deploy_together() {
    let home = tempfile::tempdir().unwrap();
    let id = ready(home.path());
    seed(
        home.path(),
        pulled(),
        json!({"pr:acme/widgets#12": {"source": "github", "fetched_at": FETCHED,
                 "facts": [{"fact": "pr", "state": "open", "draft": false}]},
               "deploy:widget-release/41": deploy_entry("canceled")}),
    );
    assert_eq!(
        show(home.path(), &id)["stale"][0]["why"],
        "says ready, PR #12 still open, deploy widget-release/41 canceled"
    );
}

#[test]
fn without_a_ci_token_deploy_evidence_is_unverified() {
    let home = tempfile::tempdir().unwrap();
    let id = start(
        home.path(),
        &[
            "Ship it",
            "--state",
            "ready-to-close",
            "--evidence",
            "deploy:widget-release/41",
        ],
    );
    seed(
        home.path(),
        json!({"ci": {"unverified": "no CI token"}}),
        json!({}),
    );
    let t = show(home.path(), &id);
    assert_eq!(t["unverified"], true);
    assert_eq!(t["stale"], json!([]), "an unverified deploy is not missing");
    let text = ok(thread(home.path()).args(["show", &id]));
    assert!(
        text.contains("  · deploy widget-release/41 unverified: no CI token\n"),
        "{text}"
    );
    assert!(!text.contains("no evidence"), "{text}");
}

// ---- the puller ----

/// A fake binary in its own dir under `home`.
fn fake(home: &Path, name: &str, replies: &[(&str, Option<&str>)]) -> FakeHerdrBin {
    let dir = home.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    FakeHerdrBin::new(&dir, replies)
}

fn write_config(home: &Path, text: &str) {
    let cfg = common::config_dir(home);
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("config.toml"), text).unwrap();
}

const CI_CONFIG: &str = "[threads.ci]\n\
    api = \"https://ci.example.com/v2/organizations/acme\"\n\
    token_service = \"ci-token\"\n\
    me = \"user-me\"\n\
    pipelines = [\"widget-release\", \"batch-intake\"]\n\
    started_by_key = \"started-by\"\n\
    pr_key = \"pr-url\"\n\
    [threads.ci.deploy]\n\
    message_prefix = \"Deploy \"\n";

fn build(pipeline: &str, number: u64, state: &str, message: &str, meta: Value) -> Value {
    json!({
        "number": number, "state": state, "message": message,
        "web_url": format!("https://ci.example.com/acme/{pipeline}/builds/{number}"),
        "created_at": "2026-12-09T08:00:00Z", "finished_at": "2026-12-09T08:10:00Z",
        "creator": {"id": "user-me"}, "env": {}, "meta_data": meta,
        "pipeline": {"slug": pipeline},
    })
}

#[test]
fn the_puller_records_my_deploys_and_pulls_prs_a_bot_opened_for_me() {
    let home = tempfile::tempdir().unwrap();
    write_config(home.path(), CI_CONFIG);
    let id = start(
        home.path(),
        &["Ship", "--evidence", "deploy:widget-release/7"],
    );
    let release = json!([build(
        "widget-release",
        41,
        "failed",
        "Deploy gear-ratio",
        json!({})
    )]);
    let intake = json!([build(
        "batch-intake",
        17,
        "passed",
        "Open a PR",
        json!({
        "pr-url": "https://github.com/acme/widgets/pull/77"})
    )]);
    let held = build("widget-release", 7, "passed", "Deploy lever-arm", json!({}));
    let security = fake(
        home.path(),
        "security",
        &[("find-generic-password*", Some("s3cret\n"))],
    );
    let curl = fake(
        home.path(),
        "curl",
        &[
            (
                "*/pipelines/widget-release/builds/7",
                Some(&format!("{held}\n200")),
            ),
            (
                "*/pipelines/widget-release/builds?*",
                Some(&format!("{release}\n200")),
            ),
            (
                "*/pipelines/batch-intake/builds?*",
                Some(&format!("{intake}\n200")),
            ),
        ],
    );
    let search = json!({"data": {"search": {"nodes": []}}}).to_string();
    let lookup = json!({"data": {"p0": {"pullRequest": {
        "number": 77, "url": "https://github.com/acme/widgets/pull/77",
        "title": "Bot PR", "state": "OPEN", "isDraft": false,
        "updatedAt": "2026-12-08T22:00:00Z", "headRefOid": "abc1234",
        "repository": {"nameWithOwner": "acme/widgets"},
        "labels": {"nodes": []}, "reviewDecision": null,
        "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
        "reviewRequests": {"nodes": []},
        "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "FAILURE"}}}]}}}}})
    .to_string();
    let gh = fake(
        home.path(),
        "gh",
        &[
            ("'api graphql'*search*", Some(&search)),
            ("'api graphql'*pullRequest*", Some(&lookup)),
        ],
    );

    ok(thread(home.path())
        .env("FEEDR_GH_BIN", &gh.path)
        .env("FEEDR_CURL_BIN", &curl.path)
        .env("FEEDR_SECURITY_BIN", &security.path)
        .args(["puller", "--once"]));

    let sec = security.calls();
    assert_eq!(sec.len(), 1, "{sec:?}");
    assert!(sec[0].contains("-s ci-token -w"), "{sec:?}");
    let calls = curl.calls();
    assert!(
        calls.iter().all(|c| !c.contains("s3cret")),
        "the token never goes on the command line: {calls:?}"
    );
    assert!(
        calls.iter().any(|c| {
            c.ends_with(
        "https://ci.example.com/v2/organizations/acme/pipelines/widget-release/builds?per_page=100"
    )
        }),
        "{calls:?}"
    );

    let c = cache(home.path());
    assert_eq!(c["sources"]["ci"]["fetched_at"], NOW);
    assert_eq!(
        c["entries"]["deploy:widget-release/41"]["facts"][0],
        json!({"fact": "deploy", "result": "failed"})
    );
    assert_eq!(
        c["entries"]["deploy:widget-release/7"]["facts"][0],
        json!({"fact": "deploy", "result": "passed"}),
        "a held build out of the list is fetched by number"
    );
    assert_eq!(
        c["created_prs"]["pr:acme/widgets#77"],
        json!({"source": "ci", "fetched_at": NOW, "build": "batch-intake/17",
               "url": "https://ci.example.com/acme/batch-intake/builds/17",
               "started_by": "user-me"})
    );
    // GitHub's search can't find a bot's PR; the puller looks it up.
    assert_eq!(c["entries"]["pr:acme/widgets#77"]["source"], "github");
    assert!(gh
        .calls()
        .iter()
        .any(|c| c.ends_with("-f o0=acme -f r0=widgets -F n0=77")));
    assert_eq!(show(home.path(), &id)["unverified"], false);
}

#[test]
fn without_a_token_the_puller_skips_ci() {
    let home = tempfile::tempdir().unwrap();
    write_config(home.path(), CI_CONFIG);
    let id = start(
        home.path(),
        &["Ship", "--evidence", "deploy:widget-release/7"],
    );
    let security = fake(home.path(), "security", &[("*", None)]);
    let curl = fake(home.path(), "curl", &[]);
    let gh = fake(
        home.path(),
        "gh",
        &[(
            "'api graphql'*search*",
            Some(r#"{"data":{"search":{"nodes":[]}}}"#),
        )],
    );
    ok(thread(home.path())
        .env("FEEDR_GH_BIN", &gh.path)
        .env("FEEDR_CURL_BIN", &curl.path)
        .env("FEEDR_SECURITY_BIN", &security.path)
        .args(["puller", "--once"]));
    assert!(curl.calls().is_empty());
    assert_eq!(
        cache(home.path())["sources"]["ci"]["unverified"],
        "no CI token"
    );
    assert_eq!(show(home.path(), &id)["unverified"], true);
}

#[test]
fn without_ci_config_the_puller_never_reads_the_keychain() {
    let home = tempfile::tempdir().unwrap();
    let security = fake(home.path(), "security", &[]);
    let gh = fake(
        home.path(),
        "gh",
        &[(
            "'api graphql'*search*",
            Some(r#"{"data":{"search":{"nodes":[]}}}"#),
        )],
    );
    ok(thread(home.path())
        .env("FEEDR_GH_BIN", &gh.path)
        .env("FEEDR_SECURITY_BIN", &security.path)
        .args(["puller", "--once"]));
    assert!(security.calls().is_empty());
    assert_eq!(
        cache(home.path())["sources"]["ci"]["unverified"],
        "CI not configured"
    );
}

/// `thread pull` re-pulls a thread's deploys by number too (SPEC §10.3).
#[test]
fn pull_re_pulls_the_threads_deploys() {
    let home = tempfile::tempdir().unwrap();
    write_config(home.path(), CI_CONFIG);
    let id = start(
        home.path(),
        &["Ship", "--evidence", "deploy:widget-release/7"],
    );
    let held = build("widget-release", 7, "failed", "Deploy lever-arm", json!({}));
    let security = fake(
        home.path(),
        "security",
        &[("find-generic-password*", Some("s3cret\n"))],
    );
    let curl = fake(
        home.path(),
        "curl",
        &[(
            "*/pipelines/widget-release/builds/7",
            Some(&format!("{held}\n200")),
        )],
    );
    let out = ok(thread(home.path())
        .env("FEEDR_CURL_BIN", &curl.path)
        .env("FEEDR_SECURITY_BIN", &security.path)
        .args(["pull", &id]));
    assert_eq!(out, "ship: pulled 1 deploy\n");
    assert_eq!(curl.calls().len(), 1, "{:?}", curl.calls());
    assert_eq!(
        cache(home.path())["entries"]["deploy:widget-release/7"]["facts"][0],
        json!({"fact": "deploy", "result": "failed"})
    );
}

/// `puller --once` fails with every source's error, not only GitHub's.
#[test]
fn puller_once_reports_every_failing_source() {
    let home = tempfile::tempdir().unwrap();
    write_config(home.path(), CI_CONFIG);
    let security = fake(
        home.path(),
        "security",
        &[("find-generic-password*", Some("s3cret\n"))],
    );
    let curl = fake(home.path(), "curl", &[("*", None)]);
    let gh = fake(
        home.path(),
        "gh",
        &[(
            "'api graphql'*",
            Some(&json!({"errors": [{"message": "API rate limit exceeded"}]}).to_string()),
        )],
    );
    thread(home.path())
        .env("FEEDR_GH_BIN", &gh.path)
        .env("FEEDR_CURL_BIN", &curl.path)
        .env("FEEDR_SECURITY_BIN", &security.path)
        .args(["puller", "--once"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("API rate limit exceeded"))
        .stderr(predicates::str::contains("curl"));
}

/// Started by herdr, the puller exits once herdr's socket is gone, before
/// it pulls anything (#66).
#[test]
fn the_puller_exits_when_the_herdr_that_started_it_is_gone() {
    let home = tempfile::tempdir().unwrap();
    let gh = fake(home.path(), "gh", &[]);
    thread(home.path())
        .env("FEEDR_GH_BIN", &gh.path)
        .env("HERDR_SOCKET_PATH", home.path().join("gone.sock"))
        .arg("puller")
        .timeout(std::time::Duration::from_secs(10))
        .assert()
        .success();
    assert!(gh.calls().is_empty(), "pulled after herdr was gone");
}
