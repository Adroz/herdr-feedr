//! Facts, forced state, stale rules and re-pull (SPEC §10.3), through the
//! `feedr thread` CLI with a seeded facts cache and a fake `gh`.

mod common;

use assert_cmd::Command;
use common::FakeHerdrBin;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// A Wednesday.
const NOW: &str = "2026-12-09T10:00:00+11:00";

fn thread_at(home: &Path, now: &str) -> Command {
    let mut cmd = common::feedr_in(home);
    cmd.env("FEEDR_NOW", now)
        .env("CLAUDE_CODE_SESSION_ID", "sess-1")
        .arg("thread");
    cmd
}

fn thread(home: &Path) -> Command {
    thread_at(home, NOW)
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

/// Write the facts cache as the puller would: `entries` by evidence.
fn seed_facts(home: &Path, entries: Value) {
    let dir = threads_dir(home);
    std::fs::create_dir_all(&dir).unwrap();
    let cache = json!({
        "sources": {"github": {"fetched_at": "2026-12-09T09:58:00+11:00"}},
        "entries": entries,
    });
    std::fs::write(dir.join("facts.cache.json"), cache.to_string()).unwrap();
}

fn pr_entry(facts: Value) -> Value {
    json!({"source": "github", "fetched_at": "2026-12-09T09:58:00+11:00", "facts": facts})
}

#[test]
fn red_ci_and_changes_requested_force_waiting_on_me() {
    let home = tempfile::tempdir().unwrap();
    let id = start(
        home.path(),
        &["Add retry", "--evidence", "pr:acme/widgets#12"],
    );
    seed_facts(
        home.path(),
        json!({"pr:acme/widgets#12": pr_entry(json!([
            {"fact": "pr", "state": "open", "draft": false},
            {"fact": "ci", "status": "red"},
            {"fact": "review", "decision": "changes-requested"},
            {"fact": "merge", "conflicted": false},
        ]))}),
    );
    let t = show(home.path(), &id);
    assert_eq!(t["claimed_state"], "agent-working");
    assert_eq!(t["state"], "waiting-on-me");
    assert_eq!(t["reasons"], json!(["ci-red", "changes-requested"]));
    assert_eq!(t["stale"], json!([]));
    assert_eq!(t["unverified"], false);
    assert_eq!(
        t["facts"]["pr:acme/widgets#12"]["facts"][1],
        json!({"fact": "ci", "status": "red"})
    );

    let listed = ok(thread(home.path()).args(["list", "--state", "waiting-on-me"]));
    assert!(listed.contains("add-retry  [waiting-on-me]"), "{listed}");
    let text = ok(thread(home.path()).args(["show", &id]));
    assert!(
        text.contains("forced by: ci-red, changes-requested"),
        "{text}"
    );
    assert!(text.contains("  ✗ CI red\n"), "{text}");
}

#[test]
fn a_conflict_forces_waiting_on_me_but_a_merged_pr_forces_nothing() {
    let home = tempfile::tempdir().unwrap();
    let open = start(
        home.path(),
        &["Open one", "--evidence", "pr:acme/widgets#1"],
    );
    let merged = start(
        home.path(),
        &["Merged one", "--evidence", "pr:acme/widgets#2"],
    );
    seed_facts(
        home.path(),
        json!({
            "pr:acme/widgets#1": pr_entry(json!([
                {"fact": "pr", "state": "open", "draft": true},
                {"fact": "merge", "conflicted": true},
            ])),
            "pr:acme/widgets#2": pr_entry(json!([
                {"fact": "pr", "state": "merged", "draft": false},
                {"fact": "ci", "status": "red"},
            ])),
        }),
    );
    let t = show(home.path(), &open);
    assert_eq!(
        (t["state"].clone(), t["reasons"].clone()),
        (json!("waiting-on-me"), json!(["conflicted"]))
    );
    let t = show(home.path(), &merged);
    assert_eq!(
        (t["state"].clone(), t["reasons"].clone()),
        (json!("agent-working"), json!([]))
    );
}

#[test]
fn facts_never_reopen_a_final_thread() {
    let home = tempfile::tempdir().unwrap();
    let id = start(
        home.path(),
        &["Parked one", "--evidence", "pr:acme/widgets#1"],
    );
    ok(thread(home.path()).args(["park", &id, "--reason", "not now"]));
    seed_facts(
        home.path(),
        json!({"pr:acme/widgets#1": pr_entry(json!([{"fact": "ci", "status": "red"}]))}),
    );
    assert_eq!(show(home.path(), &id)["state"], "parked");
}

#[test]
fn stale_rule_2_ready_to_close_with_an_open_pr() {
    let home = tempfile::tempdir().unwrap();
    let id = start(
        home.path(),
        &[
            "Ship it",
            "--state",
            "ready-to-close",
            "--evidence",
            "pr:acme/widgets#12",
        ],
    );
    seed_facts(
        home.path(),
        json!({"pr:acme/widgets#12": pr_entry(json!([
            {"fact": "pr", "state": "open", "draft": false},
            {"fact": "ci", "status": "green"},
        ]))}),
    );
    let t = show(home.path(), &id);
    assert_eq!(
        t["state"], "ready-to-close",
        "stale never changes the state"
    );
    assert_eq!(
        t["stale"],
        json!([{"rule": "ready-but-unfinished", "why": "says ready, PR #12 still open"}])
    );

    // Merged: finished, not stale.
    seed_facts(
        home.path(),
        json!({"pr:acme/widgets#12": pr_entry(json!([{"fact": "pr", "state": "merged", "draft": false}]))}),
    );
    assert_eq!(show(home.path(), &id)["stale"], json!([]));
}

#[test]
fn stale_rule_3_waiting_on_others_with_no_change_for_3_working_days() {
    let home = tempfile::tempdir().unwrap();
    // Reported on the Friday before; Wednesday 10:00 is 3 working days on.
    let id = ok(thread_at(home.path(), "2026-12-04T10:00:00+11:00").args([
        "start",
        "Bump the parser",
        "--state",
        "waiting-on-others",
        "--waiting-on",
        "reviewer",
        "--evidence",
        "pr:acme/widgets#18",
    ]))
    .trim()
    .to_string();
    let at = |now: &str| -> Value {
        serde_json::from_str(&ok(
            thread_at(home.path(), now).args(["show", &id, "--json"])
        ))
        .unwrap()
    };
    assert_eq!(at("2026-12-09T09:59:00+11:00")["stale"], json!([]));
    let t = at(NOW);
    assert_eq!(t["state"], "waiting-on-others");
    assert_eq!(
        t["stale"],
        json!([{"rule": "others-quiet", "why": "no change for 3 working days"}])
    );

    // Activity on the PR counts as a change.
    seed_facts(
        home.path(),
        json!({"pr:acme/widgets#18": {
            "source": "github", "fetched_at": "2026-12-09T09:58:00+11:00",
            "updated_at": "2026-12-08T09:00:00+11:00",
            "facts": [{"fact": "pr", "state": "open", "draft": false}],
        }}),
    );
    assert_eq!(at(NOW)["stale"], json!([]));
}

#[test]
fn stale_rule_4_a_report_names_a_pr_the_evidence_does_not_hold() {
    let home = tempfile::tempdir().unwrap();
    let id = start(
        home.path(),
        &["Add retry", "--evidence", "pr:acme/widgets#12"],
    );
    ok(thread(home.path()).args([
        "report",
        &id,
        "--state",
        "agent-working",
        "--progress",
        "PR #12 rebased",
    ]));
    assert_eq!(show(home.path(), &id)["stale"], json!([]));
    ok(thread(home.path()).args([
        "report",
        &id,
        "--state",
        "agent-working",
        "--progress",
        "split out acme/widgets#13",
    ]));
    let t = show(home.path(), &id);
    assert_eq!(t["state"], "agent-working");
    assert_eq!(
        t["stale"],
        json!([{"rule": "unknown-pr", "why": "names PR #13, not in evidence"}])
    );
}

#[test]
fn a_thread_with_no_evidence_is_unverified() {
    let home = tempfile::tempdir().unwrap();
    let bare = start(home.path(), &["Manual work"]);
    let t = show(home.path(), &bare);
    assert_eq!(
        t["unverified"], true,
        "the reporting session alone checks nothing"
    );
    assert_eq!(t["last_report"]["at"], NOW);
    let text = ok(thread(home.path()).args(["show", &bare]));
    assert!(text.contains("unverified: no evidence to check"), "{text}");

    let with_pr = start(
        home.path(),
        &["With a PR", "--evidence", "pr:acme/widgets#1"],
    );
    assert_eq!(show(home.path(), &with_pr)["unverified"], false);
}

/// A fake `gh` in its own dir, answering GraphQL by query shape.
fn fake_gh(home: &Path, replies: &[(&str, Option<&str>)]) -> FakeHerdrBin {
    let dir = home.join("gh");
    std::fs::create_dir_all(&dir).unwrap();
    FakeHerdrBin::new(&dir, replies)
}

fn pr_node(repo: &str, number: u64, state: &str, rollup: &str, labels: &[&str]) -> Value {
    let labels: Vec<Value> = labels.iter().map(|l| json!({"name": l})).collect();
    json!({
        "number": number, "url": format!("https://github.com/{repo}/pull/{number}"),
        "title": "A PR", "state": state, "isDraft": false,
        "updatedAt": "2026-12-08T22:00:00Z", "headRefOid": "abc1234",
        "repository": {"nameWithOwner": repo},
        "labels": {"nodes": labels},
        "reviewDecision": null, "mergeable": "UNKNOWN", "mergeStateStatus": "UNKNOWN",
        "reviewRequests": {"nodes": []},
        "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": rollup}}}]},
    })
}

#[test]
fn pull_re_pulls_one_threads_prs_through_gh() {
    let home = tempfile::tempdir().unwrap();
    let id = start(
        home.path(),
        &["Add retry", "--evidence", "pr:acme/widgets#12"],
    );
    let reply = json!({"data": {"p0": {"pullRequest":
        pr_node("acme/widgets", 12, "OPEN", "FAILURE", &[])}}})
    .to_string();
    let gh = fake_gh(home.path(), &[("'api graphql'*pullRequest*", Some(&reply))]);

    let out = ok(thread(home.path())
        .env("FEEDR_GH_BIN", &gh.path)
        .args(["pull", &id]));
    assert_eq!(out, "add-retry: pulled 1 PR\n");
    let calls = gh.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].starts_with("api graphql -f query="), "{calls:?}");
    assert!(
        calls[0].ends_with("-f o0=acme -f r0=widgets -F n0=12"),
        "{calls:?}"
    );

    let t = show(home.path(), &id);
    assert_eq!(t["state"], "waiting-on-me");
    assert_eq!(t["reasons"], json!(["ci-red"]));
    assert_eq!(t["facts"]["pr:acme/widgets#12"]["fetched_at"], NOW);
}

#[test]
fn pull_on_a_thread_without_prs_calls_nothing() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), &["Manual work"]);
    let gh = fake_gh(home.path(), &[]);
    let out = ok(thread(home.path())
        .env("FEEDR_GH_BIN", &gh.path)
        .args(["pull", &id]));
    assert_eq!(out, "manual-work: nothing to pull\n");
    assert!(gh.calls().is_empty());
    thread(home.path())
        .args(["pull", "no-such-thread"])
        .assert()
        .failure();
}

#[test]
fn the_puller_searches_my_open_prs_and_maps_configured_labels() {
    let home = tempfile::tempdir().unwrap();
    let cfg = common::config_dir(home.path());
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(
        cfg.join("config.toml"),
        "[threads.github]\nsearch = \"org:acme\"\n\
         [threads.github.labels]\n\"merge conflict\" = \"conflicted\"\n",
    )
    .unwrap();
    let id = start(home.path(), &["Bump", "--evidence", "pr:acme/gears#18"]);
    let reply = json!({"data": {"search": {"nodes": [
        pr_node("acme/gears", 18, "OPEN", "SUCCESS", &["Merge Conflict"]),
        pr_node("acme/widgets", 3, "OPEN", "PENDING", &[]),
    ]}}})
    .to_string();
    let gh = fake_gh(home.path(), &[("'api graphql'*search*", Some(&reply))]);

    ok(thread(home.path())
        .env("FEEDR_GH_BIN", &gh.path)
        .args(["puller", "--once"]));
    let calls = gh.calls();
    assert!(
        calls[0].ends_with("-f q=is:pr is:open author:@me org:acme"),
        "{calls:?}"
    );
    let t = show(home.path(), &id);
    assert_eq!(t["reasons"], json!(["conflicted"]));
    let cache: Value = serde_json::from_str(
        &std::fs::read_to_string(threads_dir(home.path()).join("facts.cache.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cache["sources"]["github"]["fetched_at"], NOW);
    assert!(
        cache["entries"]["pr:acme/widgets#3"].is_object(),
        "unowned PRs are kept too"
    );
}

#[test]
fn a_failed_pull_keeps_the_old_facts_and_records_why() {
    let home = tempfile::tempdir().unwrap();
    let id = start(
        home.path(),
        &["Add retry", "--evidence", "pr:acme/widgets#12"],
    );
    seed_facts(
        home.path(),
        json!({"pr:acme/widgets#12": pr_entry(json!([{"fact": "ci", "status": "red"}]))}),
    );
    let reply = json!({"errors": [{"message": "API rate limit exceeded"}]}).to_string();
    let gh = fake_gh(home.path(), &[("'api graphql'*", Some(&reply))]);
    thread(home.path())
        .env("FEEDR_GH_BIN", &gh.path)
        .args(["puller", "--once"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("API rate limit exceeded"));
    assert_eq!(show(home.path(), &id)["reasons"], json!(["ci-red"]));
    let cache: Value = serde_json::from_str(
        &std::fs::read_to_string(threads_dir(home.path()).join("facts.cache.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        cache["sources"]["github"]["fetched_at"],
        "2026-12-09T09:58:00+11:00"
    );
    assert!(cache["sources"]["github"]["error"]
        .as_str()
        .unwrap()
        .contains("rate limit"));
}

#[test]
fn a_second_puller_exits_quietly_while_one_runs() {
    let home = tempfile::tempdir().unwrap();
    let dir = threads_dir(home.path());
    std::fs::create_dir_all(&dir).unwrap();
    // Hold the puller's lock as a running puller would.
    let held = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("puller.lock"))
        .unwrap();
    held.try_lock().unwrap();
    let gh = fake_gh(home.path(), &[]);
    thread(home.path())
        .env("FEEDR_GH_BIN", &gh.path)
        .args(["puller", "--once"])
        .assert()
        .success()
        .stdout("")
        .stderr("");
    assert!(gh.calls().is_empty());
}

/// The search finds only my open PRs; the puller looks up by number every
/// other PR a live thread holds (a teammate's, a merged or closed one), so
/// those keep their facts (SPEC §10.3).
#[test]
fn the_puller_keeps_pulling_held_prs_the_search_misses() {
    let home = tempfile::tempdir().unwrap();
    let merged = start(
        home.path(),
        &["Merged one", "--evidence", "pr:acme/widgets#7"],
    );
    let theirs = start(home.path(), &["Theirs", "--evidence", "pr:acme/gears#9"]);
    let search = json!({"data": {"search": {"nodes": []}}}).to_string();
    let lookup = json!({"data": {
        "p0": {"pullRequest": pr_node("acme/gears", 9, "OPEN", "FAILURE", &[])},
        "p1": {"pullRequest": pr_node("acme/widgets", 7, "MERGED", "SUCCESS", &[])},
    }})
    .to_string();
    let gh = fake_gh(
        home.path(),
        &[
            ("'api graphql'*pullRequest*", Some(&lookup)),
            ("'api graphql'*search*", Some(&search)),
        ],
    );
    for _ in 0..2 {
        ok(thread(home.path())
            .env("FEEDR_GH_BIN", &gh.path)
            .args(["puller", "--once"]));
    }
    let text = ok(thread(home.path()).args(["show", &merged]));
    assert!(text.contains("  ✓ PR #7 merged\n"), "{text}");
    assert_eq!(show(home.path(), &theirs)["reasons"], json!(["ci-red"]));
}
