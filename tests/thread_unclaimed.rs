//! Unclaimed evidence: matching, attach and dismiss (SPEC §10.6), through
//! the `feedr thread` CLI with a seeded facts cache.

mod common;

use assert_cmd::Command;
use predicates::str::contains;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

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

fn entry(title: &str, facts: Value) -> Value {
    json!({
        "source": "github",
        "fetched_at": "2026-12-09T09:58:00+11:00",
        "title": title,
        "facts": facts,
    })
}

fn open_pr(branch: &str) -> Value {
    json!([
        {"fact": "pr", "state": "open", "draft": false},
        {"fact": "branch", "name": branch},
    ])
}

/// The evidence `list --unclaimed --json` shows, as refs.
fn unclaimed(home: &Path) -> Vec<String> {
    let out = ok(thread(home).args(["list", "--unclaimed", "--json"]));
    let v: Value = serde_json::from_str(&out).unwrap();
    v.as_array()
        .unwrap()
        .iter()
        .map(|e| e["ref"].as_str().unwrap().to_string())
        .collect()
}

fn refs(t: &Value) -> Vec<String> {
    t["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["ref"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn evidence_no_thread_owns_is_unclaimed() {
    let home = tempfile::tempdir().unwrap();
    start(
        home.path(),
        &["Add retry", "--evidence", "pr:acme/widgets#12"],
    );
    seed_facts(
        home.path(),
        json!({
            "pr:acme/widgets#12": entry("Add retry", open_pr("add-retry")),
            "pr:acme/widgets#30": entry("Quick typo fix", open_pr("typo")),
        }),
    );
    assert_eq!(unclaimed(home.path()), ["pr:acme/widgets#30"]);

    let text = ok(thread(home.path()).args(["list", "--unclaimed"]));
    assert_eq!(text, "pr:acme/widgets#30  Quick typo fix\n");

    let out = ok(thread(home.path()).args(["list", "--unclaimed", "--json"]));
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v[0]["title"], "Quick typo fix");
    assert_eq!(v[0]["source"], "github");
    assert_eq!(v[0]["resurfaced"], false);
}

#[test]
fn branch_names_and_joins_give_evidence_to_a_thread() {
    let home = tempfile::tempdir().unwrap();
    // Owns #12 explicitly; #13 is a new PR from the same branch.
    start(
        home.path(),
        &["Add retry", "--evidence", "pr:acme/widgets#12"],
    );
    // Names its branch with a tag.
    start(
        home.path(),
        &["Rename config keys", "--tag", "branch:rename-keys"],
    );
    seed_facts(
        home.path(),
        json!({
            "pr:acme/widgets#12": entry("Add retry", open_pr("add-retry")),
            "pr:acme/widgets#13": entry("Add retry, part 2", open_pr("add-retry")),
            // Same branch name in another repo: the PR join is per repo.
            "pr:acme/gadgets#2": entry("Add retry to gadgets", open_pr("add-retry")),
            "pr:acme/widgets#40": entry("Rename keys", open_pr("rename-keys")),
            // A deploy a source joined to #40, and a ticket joined to the deploy.
            "deploy:widget-deploy/345": entry("Deploy rename", json!([
                {"fact": "join", "evidence": "pr:acme/widgets#40", "via": "item name"},
            ])),
            "ticket:1200": entry("Rename keys card", json!([
                {"fact": "join", "evidence": "deploy:widget-deploy/345", "via": "build metadata"},
            ])),
        }),
    );
    assert_eq!(unclaimed(home.path()), ["pr:acme/gadgets#2"]);
}

#[test]
fn a_branch_two_threads_name_stays_unclaimed() {
    let home = tempfile::tempdir().unwrap();
    start(home.path(), &["One", "--tag", "branch:shared"]);
    start(home.path(), &["Two", "--tag", "branch:shared"]);
    seed_facts(
        home.path(),
        json!({"pr:acme/widgets#7": entry("Shared", open_pr("shared"))}),
    );
    assert_eq!(unclaimed(home.path()), ["pr:acme/widgets#7"]);
}

#[test]
fn archived_threads_still_own_their_evidence() {
    let home = tempfile::tempdir().unwrap();
    let id = start(
        home.path(),
        &["Old work", "--evidence", "pr:acme/widgets#5"],
    );
    let dir = threads_dir(home.path());
    std::fs::create_dir_all(dir.join("archive")).unwrap();
    std::fs::rename(
        dir.join(format!("{id}.json")),
        dir.join("archive").join(format!("{id}.json")),
    )
    .unwrap();
    seed_facts(
        home.path(),
        json!({"pr:acme/widgets#5": entry("Old", open_pr("old"))}),
    );
    assert!(unclaimed(home.path()).is_empty());

    let other = start(home.path(), &["New work"]);
    thread(home.path())
        .args(["attach", &other, "pr:acme/widgets#5"])
        .assert()
        .failure()
        .stderr(contains("already belongs to thread old-work"));
}

#[test]
fn attach_gives_unclaimed_evidence_to_a_thread_and_logs_it() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), &["Fix typo"]);
    seed_facts(
        home.path(),
        json!({"pr:acme/widgets#30": entry("Quick typo fix", open_pr("typo"))}),
    );
    ok(common::feedr_in(home.path()).env("FEEDR_NOW", NOW).args([
        "thread",
        "attach",
        &id,
        "https://github.com/acme/widgets/pull/30",
    ]));
    assert!(unclaimed(home.path()).is_empty());
    let t = show(home.path(), &id);
    assert!(refs(&t).contains(&"pr:acme/widgets#30".to_string()));
    let last = t["log"].as_array().unwrap().last().unwrap();
    assert_eq!(last["kind"], "attach");
    assert_eq!(last["evidence"], "pr:acme/widgets#30");
    assert_eq!(last["by"], "me");
    assert_eq!(last["at"], NOW);

    // Attaching it again to the same thread changes nothing.
    ok(thread(home.path()).args(["attach", &id, "pr:acme/widgets#30"]));
    assert_eq!(
        show(home.path(), &id)["log"].as_array().unwrap().len(),
        t["log"].as_array().unwrap().len()
    );
}

#[test]
fn owned_evidence_is_refused_elsewhere_with_the_owner_named() {
    let home = tempfile::tempdir().unwrap();
    let a = start(
        home.path(),
        &["Add retry", "--evidence", "pr:acme/widgets#12"],
    );
    let b = start(home.path(), &["Rename keys", "--tag", "branch:rename"]);
    let c = start(home.path(), &["Something else"]);
    seed_facts(
        home.path(),
        json!({"pr:acme/widgets#40": entry("Rename", open_pr("rename"))}),
    );
    let before = show(home.path(), &c);

    for (args, owner) in [
        (
            vec!["attach", &c, "pr:acme/widgets#12"],
            format!("thread {a} (attached)"),
        ),
        (
            vec!["attach", &c, "pr:acme/widgets#40"],
            format!("thread {b} (branch rename)"),
        ),
        (
            vec![
                "report",
                &c,
                "--state",
                "agent-working",
                "--evidence",
                "pr:acme/widgets#12",
            ],
            format!("thread {a}"),
        ),
        (
            vec!["start", "Another", "--evidence", "pr:acme/widgets#12"],
            format!("thread {a}"),
        ),
    ] {
        thread(home.path())
            .args(&args)
            .assert()
            .failure()
            .stderr(contains(owner));
    }
    assert_eq!(show(home.path(), &c), before, "nothing written");
    assert!(!threads_dir(home.path()).join("another.json").exists());
}

#[test]
fn a_batch_cannot_give_one_pr_to_two_threads() {
    let home = tempfile::tempdir().unwrap();
    let a = start(home.path(), &["One"]);
    let b = start(home.path(), &["Two"]);
    let batch = json!([
        {"id": a, "state": "agent-working", "evidence": ["pr:acme/widgets#9"]},
        {"id": b, "state": "agent-working", "evidence": ["pr:acme/widgets#9"]},
    ]);
    thread(home.path())
        .args(["report", "--batch"])
        .write_stdin(batch.to_string())
        .assert()
        .failure()
        .stderr(contains(format!("already belongs to thread {a}")));
    assert!(!refs(&show(home.path(), &a)).contains(&"pr:acme/widgets#9".to_string()));
}

#[test]
fn a_session_may_sit_on_many_threads() {
    let home = tempfile::tempdir().unwrap();
    let a = start(home.path(), &["One"]);
    let b = start(home.path(), &["Two"]);
    // sess-1 started both; attaching it again elsewhere is fine too.
    ok(thread(home.path()).args(["attach", &a, "session:claude:sess-9"]));
    ok(thread(home.path()).args(["attach", &b, "session:claude:sess-9"]));
    assert!(refs(&show(home.path(), &b)).contains(&"session:claude:sess-9".to_string()));
}

#[test]
fn dismissed_evidence_stays_hidden_until_something_new_happens() {
    let home = tempfile::tempdir().unwrap();
    let typo = |requested: Value, mention: Option<&str>| {
        let mut facts = vec![
            json!({"fact": "pr", "state": "open", "draft": false}),
            json!({"fact": "review", "requested": requested}),
        ];
        if let Some(at) = mention {
            facts.push(json!({"fact": "mention", "at": at}));
        }
        json!({
            "pr:acme/widgets#30": entry("Quick typo fix", Value::Array(facts)),
            "pr:acme/widgets#31": entry("Other", open_pr("other")),
        })
    };
    seed_facts(home.path(), typo(json!(["@octo-reviewer"]), None));
    ok(thread(home.path()).args(["dismiss", "pr:acme/widgets#30"]));
    assert_eq!(unclaimed(home.path()), ["pr:acme/widgets#31"]);

    // A re-pull with nothing new: still hidden.
    seed_facts(home.path(), typo(json!(["@octo-reviewer"]), None));
    assert_eq!(unclaimed(home.path()), ["pr:acme/widgets#31"]);

    // A new review request brings it back, marked.
    seed_facts(
        home.path(),
        typo(json!(["@octo-reviewer", "@octo-lead"]), None),
    );
    let out = ok(thread(home.path()).args(["list", "--unclaimed", "--json"]));
    let v: Value = serde_json::from_str(&out).unwrap();
    let back = v
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["ref"] == "pr:acme/widgets#30")
        .expect("resurfaced");
    assert_eq!(back["resurfaced"], true);
    let text = ok(thread(home.path()).args(["list", "--unclaimed"]));
    assert!(
        text.contains("pr:acme/widgets#30  Quick typo fix  (new activity)"),
        "{text}"
    );

    // Dismissed again, it stays hidden until a new mention.
    ok(thread(home.path()).args(["dismiss", "pr:acme/widgets#30"]));
    assert_eq!(unclaimed(home.path()), ["pr:acme/widgets#31"]);
    seed_facts(
        home.path(),
        typo(
            json!(["@octo-reviewer", "@octo-lead"]),
            Some("2026-12-09T11:00:00+11:00"),
        ),
    );
    assert!(unclaimed(home.path()).contains(&"pr:acme/widgets#30".to_string()));
    ok(thread(home.path()).args(["dismiss", "pr:acme/widgets#30"]));
    assert_eq!(unclaimed(home.path()), ["pr:acme/widgets#31"]);
    // The same mention again is not new.
    seed_facts(
        home.path(),
        typo(json!(["@octo-reviewer"]), Some("2026-12-09T11:00:00+11:00")),
    );
    assert_eq!(unclaimed(home.path()), ["pr:acme/widgets#31"]);
}

#[test]
fn only_unclaimed_evidence_can_be_dismissed() {
    let home = tempfile::tempdir().unwrap();
    let id = start(
        home.path(),
        &["Add retry", "--evidence", "pr:acme/widgets#12"],
    );
    thread(home.path())
        .args(["dismiss", "pr:acme/widgets#12"])
        .assert()
        .failure()
        .stderr(contains(format!("belongs to thread {id}")));
    thread(home.path())
        .args(["dismiss", "session:claude:sess-1"])
        .assert()
        .failure()
        .stderr(contains("session"));
    thread(home.path())
        .args(["dismiss", "nonsense"])
        .assert()
        .failure()
        .stderr(contains("evidence must be"));
}

#[test]
fn the_ignore_list_is_not_read_as_a_thread() {
    let home = tempfile::tempdir().unwrap();
    start(home.path(), &["One"]);
    seed_facts(
        home.path(),
        json!({"pr:acme/widgets#30": entry("Typo", open_pr("typo"))}),
    );
    ok(thread(home.path()).args(["dismiss", "pr:acme/widgets#30"]));
    thread(home.path())
        .args(["list"])
        .assert()
        .success()
        .stderr("");
}

/// Evidence a thread owns by its branch, or by a join to evidence it owns,
/// counts as the thread's own: it forces the state, shows in the facts and
/// is re-pulled (SPEC §10.6).
#[test]
fn branch_owned_evidence_forces_the_state_and_shows_in_the_facts() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), &["Add retry", "--tag", "branch:add-retry"]);
    seed_facts(
        home.path(),
        json!({
            "pr:acme/widgets#12": entry("Add retry", json!([
                {"fact": "pr", "state": "open", "draft": false},
                {"fact": "branch", "name": "add-retry"},
                {"fact": "ci", "status": "red"},
            ])),
            "deploy:widget-release/41": {
                "source": "ci", "fetched_at": "2026-12-09T09:58:00+11:00",
                "facts": [
                    {"fact": "deploy", "result": "failed"},
                    {"fact": "join", "evidence": "pr:acme/widgets#12", "via": "build metadata"},
                ],
            },
        }),
    );
    let t = show(home.path(), &id);
    assert_eq!(t["state"], "waiting-on-me");
    assert_eq!(t["reasons"], json!(["ci-red"]));
    assert_eq!(t["unverified"], false);
    assert!(t["facts"]["pr:acme/widgets#12"].is_object(), "{t:#}");
    assert!(t["facts"]["deploy:widget-release/41"].is_object(), "{t:#}");
    assert_eq!(
        refs(&t),
        ["session:claude:sess-1"],
        "evidence lists attached only"
    );
    let text = ok(thread(home.path()).args(["show", &id]));
    assert!(text.contains("  ✗ CI red\n"), "{text}");
    assert!(
        text.contains("  ✗ deploy widget-release/41 failed\n"),
        "{text}"
    );
}

#[test]
fn pull_re_pulls_a_pr_the_thread_owns_by_its_branch() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), &["Add retry", "--tag", "branch:add-retry"]);
    seed_facts(
        home.path(),
        json!({"pr:acme/widgets#12": entry("Add retry", open_pr("add-retry"))}),
    );
    let gh_dir = home.path().join("gh");
    std::fs::create_dir_all(&gh_dir).unwrap();
    let reply = json!({"data": {"p0": {"pullRequest": null}}}).to_string();
    let gh = common::FakeHerdrBin::new(&gh_dir, &[("'api graphql'*", Some(&reply))]);
    ok(thread(home.path())
        .env("FEEDR_GH_BIN", &gh.path)
        .args(["pull", &id]));
    let calls = gh.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(
        calls[0].ends_with("-f o0=acme -f r0=widgets -F n0=12"),
        "{calls:?}"
    );
}

#[test]
fn a_thread_with_a_branch_tag_has_a_diff_and_needs_a_gate_to_be_done() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), &["Add retry", "--tag", "branch:add-retry"]);
    let mut me = common::feedr_in(home.path());
    me.env("FEEDR_NOW", NOW).arg("thread");
    ok(me.args(["confirm", &id]));
    let mut me = common::feedr_in(home.path());
    me.env("FEEDR_NOW", NOW)
        .args(["thread", "done", &id])
        .assert()
        .failure()
        .stderr(contains("has no passed gate"));
}

/// A ticket card's newest comment for me is new activity too (SPEC §10.6).
#[test]
fn a_dismissed_ticket_comes_back_on_a_new_comment_for_me() {
    let home = tempfile::tempdir().unwrap();
    let card = |comment_at: Option<&str>| {
        let mut facts = vec![json!({"fact": "section", "name": "Doing", "done": false})];
        if let Some(at) = comment_at {
            facts.push(json!({"fact": "comment-for-me", "by": "Sam", "at": at}));
        }
        json!({"ticket:1200": {
            "source": "tickets", "fetched_at": "2026-12-09T09:58:00+11:00",
            "title": "Fix the login loop", "facts": facts,
        }})
    };
    seed_facts(home.path(), card(Some("2026-12-08T09:00:00+11:00")));
    ok(thread(home.path()).args(["dismiss", "ticket:1200"]));
    assert!(unclaimed(home.path()).is_empty());
    seed_facts(home.path(), card(Some("2026-12-08T09:00:00+11:00")));
    assert!(
        unclaimed(home.path()).is_empty(),
        "same comment: still hidden"
    );
    seed_facts(home.path(), card(Some("2026-12-09T09:30:00+11:00")));
    assert_eq!(unclaimed(home.path()), ["ticket:1200"]);
}
