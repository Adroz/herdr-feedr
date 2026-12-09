//! The done gate, confirm and done (SPEC §10.9), through the `feedr thread`
//! CLI.

mod common;

use assert_cmd::Command;
use predicates::str::contains;
use serde_json::{json, Value};
use std::path::Path;

const NOW: &str = "2026-12-09T10:00:00+11:00";

/// A hermetic `feedr thread …` with no session identity (so the author is
/// `me`).
fn me(home: &Path) -> Command {
    let mut cmd = common::feedr_in(home);
    cmd.env("FEEDR_NOW", NOW).arg("thread");
    cmd
}

/// As [`me`], as the session `claude:<session>`.
fn session(home: &Path, s: &str) -> Command {
    let mut cmd = me(home);
    cmd.env("CLAUDE_CODE_SESSION_ID", s);
    cmd
}

/// The working agent's session.
fn agent(home: &Path) -> Command {
    session(home, "worker")
}

/// The overseer's session, which records gate checks.
fn overseer(home: &Path) -> Command {
    session(home, "overseer")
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
    ok(agent(home).arg("start").args(args)).trim().to_string()
}

fn show(home: &Path, id: &str) -> Value {
    serde_json::from_str(&ok(me(home).args(["show", id, "--json"]))).unwrap()
}

fn report(home: &Path, id: &str, state: &str) {
    ok(agent(home).args(["report", id, "--state", state]));
}

/// Record one gate check as the overseer.
fn gate(home: &Path, id: &str, check: &str, outcome: &str, extra: &[&str]) {
    ok(overseer(home)
        .args(["gate", id, "--check", check, "--outcome", outcome])
        .args(extra));
}

fn pass(home: &Path, id: &str, check: &str, sha: &str) {
    gate(
        home,
        id,
        check,
        "pass",
        &["--sha", sha, "--report", "/r/pass.md"],
    );
}

fn fail(home: &Path, id: &str, check: &str) {
    gate(
        home,
        id,
        check,
        "fail",
        &["--sha", "abc1234", "--report", "/r/findings.md"],
    );
}

/// A thread with a PR, claiming ready to close.
fn ready_pr_thread(home: &Path) -> String {
    let id = start(home, &["Add retry", "--evidence", "pr:acme/widgets#12"]);
    report(home, &id, "ready-to-close");
    id
}

fn seed_head(home: &Path, sha: &str) {
    let dir = common::config_dir(home).join("threads");
    std::fs::create_dir_all(&dir).unwrap();
    let cache = json!({
        "sources": {"github": {"fetched_at": "2026-12-09T09:58:00+11:00"}},
        "entries": {"pr:acme/widgets#12": {
            "source": "github",
            "fetched_at": "2026-12-09T09:58:00+11:00",
            "facts": [
                {"fact": "pr", "state": "merged", "draft": false},
                {"fact": "head", "sha": sha},
            ],
        }},
    });
    std::fs::write(dir.join("facts.cache.json"), cache.to_string()).unwrap();
}

#[test]
fn gate_records_the_check_its_outcome_the_sha_and_the_report() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    gate(
        home.path(),
        &id,
        "fresh-eyes",
        "pass",
        &["--sha", "abc1234", "--report", "/r/fresh-eyes.md"],
    );
    gate(
        home.path(),
        &id,
        "verify",
        "fail",
        &["--diff-hash", "d1ff", "--report", "/r/verify.md"],
    );
    let t = show(home.path(), &id);
    let log = t["log"].as_array().unwrap();
    let gates: Vec<&Value> = log.iter().filter(|e| e["kind"] == "gate").collect();
    assert_eq!(gates.len(), 2, "{t}");
    assert_eq!(gates[0]["check"], "fresh-eyes");
    assert_eq!(gates[0]["outcome"], "pass");
    assert_eq!(gates[0]["sha"], "abc1234");
    assert_eq!(gates[0]["report"], "/r/fresh-eyes.md");
    assert_eq!(gates[0]["by"], "claude:overseer");
    assert_eq!(gates[0]["at"], NOW);
    assert_eq!(gates[1]["check"], "verify");
    assert_eq!(gates[1]["outcome"], "fail");
    assert_eq!(gates[1]["diff_hash"], "d1ff");
}

#[test]
fn a_running_check_reads_as_gating_until_it_finishes() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    gate(
        home.path(),
        &id,
        "fresh-eyes",
        "running",
        &["--sha", "abc1234"],
    );
    gate(home.path(), &id, "verify", "running", &["--sha", "abc1234"]);
    let t = show(home.path(), &id);
    assert_eq!(t["state"], "ready-to-close");
    assert_eq!(t["gate"]["status"], "gating", "{t}");

    // One check done, the other still running: still gating.
    pass(home.path(), &id, "fresh-eyes", "abc1234");
    assert_eq!(show(home.path(), &id)["gate"]["status"], "gating");

    pass(home.path(), &id, "verify", "abc1234");
    let t = show(home.path(), &id);
    assert_eq!(t["gate"]["status"], "passed", "{t}");
    assert_eq!(t["state"], "ready-to-close");
}

#[test]
fn a_thread_never_gated_has_no_gate() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    assert_eq!(show(home.path(), &id)["gate"], Value::Null);
}

#[test]
fn a_failed_check_returns_the_thread_to_agent_working() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    pass(home.path(), &id, "fresh-eyes", "abc1234");
    fail(home.path(), &id, "verify");
    let t = show(home.path(), &id);
    assert_eq!(t["claimed_state"], "ready-to-close");
    assert_eq!(t["state"], "agent-working", "{t}");
    assert_eq!(t["reasons"], json!([]));
    assert_eq!(t["gate"]["status"], "failed");
    assert_eq!(t["gate"]["failed_rounds"], 1);
}

#[test]
fn a_second_failed_round_forces_waiting_on_me_with_the_findings() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    fail(home.path(), &id, "fresh-eyes");
    // The agent fixes it and claims ready again: round 2.
    report(home.path(), &id, "agent-working");
    report(home.path(), &id, "ready-to-close");
    assert_eq!(show(home.path(), &id)["state"], "ready-to-close");
    fail(home.path(), &id, "fresh-eyes");
    let t = show(home.path(), &id);
    assert_eq!(t["state"], "waiting-on-me", "{t}");
    assert_eq!(t["reasons"], json!(["gate-failed-twice"]));
    assert_eq!(t["gate"]["failed_rounds"], 2);
    assert_eq!(t["gate"]["checks"][0]["report"], "/r/findings.md");
    let text = ok(me(home.path()).args(["show", &id]));
    assert!(text.contains("/r/findings.md"), "{text}");

    // A new report by the agent leaves the failed round behind.
    report(home.path(), &id, "agent-working");
    assert_eq!(show(home.path(), &id)["state"], "agent-working");
}

#[test]
fn a_pass_between_failed_rounds_starts_the_count_again() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    fail(home.path(), &id, "verify");
    report(home.path(), &id, "ready-to-close");
    pass(home.path(), &id, "verify", "abc1234");
    report(home.path(), &id, "ready-to-close");
    fail(home.path(), &id, "verify");
    let t = show(home.path(), &id);
    assert_eq!(t["state"], "agent-working", "{t}");
    assert_eq!(t["gate"]["failed_rounds"], 1);
}

#[test]
fn a_blocked_check_forces_waiting_on_me_and_is_not_a_round() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    fail(home.path(), &id, "verify");
    report(home.path(), &id, "ready-to-close");
    gate(
        home.path(),
        &id,
        "verify",
        "blocked",
        &["--sha", "abc1234", "--reason", "dev environment down"],
    );
    let t = show(home.path(), &id);
    assert_eq!(t["state"], "waiting-on-me", "{t}");
    assert_eq!(t["reasons"], json!(["gate-blocked"]));
    assert_eq!(t["gate"]["status"], "blocked");
    assert_eq!(t["gate"]["checks"][0]["reason"], "dev environment down");
    let text = ok(me(home.path()).args(["show", &id]));
    assert!(text.contains("dev environment down"), "{text}");

    // The blocked round didn't count: the next failure is only round 2.
    report(home.path(), &id, "ready-to-close");
    fail(home.path(), &id, "verify");
    let t = show(home.path(), &id);
    assert_eq!(t["gate"]["failed_rounds"], 2);
    assert_eq!(t["reasons"], json!(["gate-failed-twice"]));

    // Re-run after the block is fixed: the newest outcome per check counts.
    report(home.path(), &id, "ready-to-close");
    gate(
        home.path(),
        &id,
        "verify",
        "blocked",
        &["--sha", "abc1234", "--reason", "login missing"],
    );
    pass(home.path(), &id, "verify", "abc1234");
    let t = show(home.path(), &id);
    assert_eq!(t["state"], "ready-to-close", "{t}");
    assert_eq!(t["gate"]["status"], "passed");
}

#[test]
fn facts_that_force_waiting_on_me_win_over_a_failed_round() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    let dir = common::config_dir(home.path()).join("threads");
    let cache = json!({
        "sources": {"github": {"fetched_at": NOW}},
        "entries": {"pr:acme/widgets#12": {
            "source": "github", "fetched_at": NOW,
            "facts": [{"fact": "pr", "state": "open", "draft": false},
                      {"fact": "ci", "status": "red"}],
        }},
    });
    std::fs::write(dir.join("facts.cache.json"), cache.to_string()).unwrap();
    fail(home.path(), &id, "verify");
    let t = show(home.path(), &id);
    assert_eq!(t["state"], "waiting-on-me");
    assert_eq!(t["reasons"], json!(["ci-red"]));
}

#[test]
fn a_gate_check_must_say_what_it_checked_and_what_it_found() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    for (args, complaint) in [
        (
            vec!["--outcome", "pass", "--report", "/r"],
            "--sha or --diff-hash",
        ),
        (vec!["--outcome", "pass", "--sha", "abc1234"], "--report"),
        (vec!["--outcome", "fail", "--sha", "abc1234"], "--report"),
        (vec!["--outcome", "blocked", "--sha", "abc1234"], "--reason"),
    ] {
        overseer(home.path())
            .args(["gate", &id, "--check", "verify"])
            .args(&args)
            .assert()
            .failure()
            .stderr(contains(complaint));
    }
    overseer(home.path())
        .args(["gate", "no-such-thread", "--check", "verify"])
        .args(["--outcome", "running", "--sha", "abc1234"])
        .assert()
        .failure()
        .stderr(contains("no thread no-such-thread"));
    assert_eq!(show(home.path(), &id)["gate"], Value::Null);
}

#[test]
fn a_new_head_commit_makes_a_passed_gate_stale() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    pass(home.path(), &id, "fresh-eyes", "abc1234def");
    pass(home.path(), &id, "verify", "abc1234def");

    // The head the gate checked (GitHub gives the full SHA): not stale.
    seed_head(home.path(), "abc1234def567");
    let t = show(home.path(), &id);
    assert_eq!(t["stale"], json!([]), "{t}");

    seed_head(home.path(), "fed9876abc");
    let t = show(home.path(), &id);
    assert_eq!(t["state"], "ready-to-close");
    assert_eq!(t["stale"][0]["rule"], "gate-outdated", "{t}");
    assert_eq!(
        t["stale"][0]["why"],
        "gate passed on abc1234, head now fed9876"
    );
}

#[test]
fn a_changed_diff_hash_makes_a_passed_check_stale() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), &["Tidy the config loader"]);
    report(home.path(), &id, "ready-to-close");
    let by_hash = |outcome: &str, hash: &str| {
        gate(
            home.path(),
            &id,
            "verify",
            outcome,
            &["--diff-hash", hash, "--report", "/r/v.md"],
        )
    };
    by_hash("pass", "aaaa1111");
    gate(
        home.path(),
        &id,
        "fresh-eyes",
        "pass",
        &["--diff-hash", "bbbb2222", "--report", "/r/f.md"],
    );
    let t = show(home.path(), &id);
    assert_eq!(t["stale"][0]["rule"], "gate-outdated", "{t}");
    assert_eq!(t["stale"][0]["why"], "gate passed on an older diff");
    by_hash("pass", "bbbb2222");
    assert_eq!(show(home.path(), &id)["stale"], json!([]));
}

fn confirm(home: &Path, id: &str) {
    ok(me(home).args(["confirm", id]));
}

fn done_fails(home: &Path, id: &str, complaint: &str) {
    me(home)
        .args(["done", id])
        .assert()
        .failure()
        .stderr(contains(complaint));
    assert_ne!(show(home, id)["state"], "done");
}

#[test]
fn confirm_logs_my_confirm() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    confirm(home.path(), &id);
    let t = show(home.path(), &id);
    let last = t["log"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["kind"], "confirm");
    assert_eq!(last["by"], "me");
    assert_eq!(last["at"], NOW);
}

#[test]
fn the_working_session_cannot_confirm_its_own_thread() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    agent(home.path())
        .args(["confirm", &id])
        .assert()
        .failure()
        .stderr(contains("works on"));
    // Another session, such as the overseer passing on my confirm, can.
    ok(overseer(home.path()).args(["confirm", &id]));
}

#[test]
fn done_needs_a_passed_gate_and_a_confirm_on_a_thread_with_a_diff() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    done_fails(home.path(), &id, "no passed gate");

    gate(home.path(), &id, "verify", "running", &["--sha", "abc1234"]);
    done_fails(home.path(), &id, "gate is gating");

    fail(home.path(), &id, "verify");
    done_fails(home.path(), &id, "gate failed");

    report(home.path(), &id, "ready-to-close");
    pass(home.path(), &id, "fresh-eyes", "abc1234");
    pass(home.path(), &id, "verify", "abc1234");
    done_fails(home.path(), &id, "not confirmed");

    confirm(home.path(), &id);
    seed_head(home.path(), "fed9876abc");
    done_fails(home.path(), &id, "gate passed on abc1234, head now fed9876");

    seed_head(home.path(), "abc1234def");
    ok(me(home.path()).args(["done", &id]));
    let t = show(home.path(), &id);
    assert_eq!(t["state"], "done", "{t}");
    assert_eq!(t["claimed_state"], "done");
    assert_eq!(t["last_report"]["by"], "me");
    // The round that let it close stays its gate.
    assert_eq!(t["gate"]["status"], "passed");
    assert_eq!(t["gate"]["current"], true);

    // Done is final.
    agent(home.path())
        .args(["report", &id, "--state", "agent-working"])
        .assert()
        .failure()
        .stderr(contains("final"));
    me(home.path())
        .args(["done", &id])
        .assert()
        .failure()
        .stderr(contains("final"));
}

#[test]
fn a_report_after_the_confirm_voids_it() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    pass(home.path(), &id, "verify", "abc1234");
    confirm(home.path(), &id);
    report(home.path(), &id, "ready-to-close");
    done_fails(home.path(), &id, "no passed gate");
    pass(home.path(), &id, "verify", "abc1234");
    done_fails(home.path(), &id, "not confirmed");
    confirm(home.path(), &id);
    ok(me(home.path()).args(["done", &id]));
}

#[test]
fn a_thread_without_a_diff_needs_only_a_confirm() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), &["Answer the reviewer on the design doc"]);
    report(home.path(), &id, "ready-to-close");
    done_fails(home.path(), &id, "not confirmed");
    confirm(home.path(), &id);
    ok(me(home.path()).args(["done", &id]));
    assert_eq!(show(home.path(), &id)["state"], "done");
}

#[test]
fn a_gated_diff_hash_counts_as_a_diff() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), &["Tidy the config loader"]);
    report(home.path(), &id, "ready-to-close");
    gate(
        home.path(),
        &id,
        "fresh-eyes",
        "fail",
        &["--diff-hash", "aaaa1111", "--report", "/r/f.md"],
    );
    confirm(home.path(), &id);
    done_fails(home.path(), &id, "gate failed");
}

#[test]
fn confirm_and_gate_refuse_a_final_thread() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), &["Old idea"]);
    ok(me(home.path()).args(["park", &id, "--reason", "dropped"]));
    me(home.path())
        .args(["confirm", &id])
        .assert()
        .failure()
        .stderr(contains("final"));
    overseer(home.path())
        .args(["gate", &id, "--check", "verify", "--outcome", "running"])
        .args(["--sha", "abc1234"])
        .assert()
        .failure()
        .stderr(contains("final"));
}

/// Every verb that changes a thread's shown state reports pane tokens, so
/// herdr's agent list never shows the old state (SPEC §10.4).
#[test]
fn gate_confirm_done_and_attach_report_pane_tokens() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), &["Add retry"]);
    let socket = common::FakeHerdrSocket::with_results(&[(
        "agent.list",
        json!({"agents": [{"pane_id": "w1:p2", "agent": "claude",
            "agent_session": {"value": "worker"}, "agent_status": "idle"}]}),
    )]);
    let with_herdr = |mut cmd: Command| {
        cmd.env("HERDR_SOCKET_PATH", &socket.path);
        cmd
    };
    let metadata = || {
        socket
            .requests()
            .iter()
            .filter(|r| r.starts_with("pane.report_metadata"))
            .count()
    };
    let gated = start(home.path(), &["Gated one"]);
    let steps: Vec<Vec<&str>> = vec![
        vec!["attach", &id, "ticket:42"],
        vec![
            "gate",
            &gated,
            "--check",
            "fresh-eyes",
            "--outcome",
            "fail",
            "--sha",
            "abc",
            "--report",
            "/r.md",
        ],
        vec!["confirm", &id],
        vec!["done", &id],
    ];
    for (i, args) in steps.iter().enumerate() {
        let before = metadata();
        let cmd = if args[0] == "gate" {
            overseer(home.path())
        } else {
            me(home.path())
        };
        ok(with_herdr(cmd).args(args));
        assert!(
            metadata() > before,
            "step {i} ({}) reported no tokens",
            args[0]
        );
    }
}

/// Seed PR #12 as open, with `extra` facts.
fn seed_open_pr(home: &Path, extra: &[Value]) {
    let dir = common::config_dir(home).join("threads");
    std::fs::create_dir_all(&dir).unwrap();
    let mut facts = vec![
        json!({"fact": "pr", "state": "open", "draft": false}),
        json!({"fact": "head", "sha": "abc1234def"}),
    ];
    facts.extend(extra.iter().cloned());
    let cache = json!({
        "sources": {"github": {"fetched_at": NOW}},
        "entries": {"pr:acme/widgets#12": {
            "source": "github", "fetched_at": NOW, "facts": facts,
        }},
    });
    std::fs::write(dir.join("facts.cache.json"), cache.to_string()).unwrap();
}

#[test]
fn done_refuses_while_the_facts_force_waiting_on_me_and_names_why() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    pass(home.path(), &id, "fresh-eyes", "abc1234");
    pass(home.path(), &id, "verify", "abc1234");
    confirm(home.path(), &id);
    seed_open_pr(
        home.path(),
        &[
            json!({"fact": "ci", "status": "red"}),
            json!({"fact": "merge", "conflicted": true}),
        ],
    );
    done_fails(home.path(), &id, "CI red · conflicted");
    done_fails(home.path(), &id, "--force");

    // --force skips only the facts: it closes the thread.
    ok(me(home.path()).args(["done", &id, "--force"]));
    assert_eq!(show(home.path(), &id)["state"], "done");
}

#[test]
fn done_refuses_on_changes_requested() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    pass(home.path(), &id, "verify", "abc1234");
    confirm(home.path(), &id);
    seed_open_pr(
        home.path(),
        &[json!({"fact": "review", "decision": "changes-requested"})],
    );
    done_fails(home.path(), &id, "changes requested");
}

#[test]
fn done_force_still_needs_the_gate_and_the_confirm() {
    let home = tempfile::tempdir().unwrap();
    let id = ready_pr_thread(home.path());
    seed_open_pr(home.path(), &[json!({"fact": "ci", "status": "red"})]);
    let force_fails = |complaint: &str| {
        me(home.path())
            .args(["done", &id, "--force"])
            .assert()
            .failure()
            .stderr(contains(complaint));
    };
    force_fails("no passed gate");
    pass(home.path(), &id, "verify", "abc1234");
    force_fails("not confirmed");
    confirm(home.path(), &id);
    ok(me(home.path()).args(["done", &id, "--force"]));
}
