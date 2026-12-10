//! `feedr thread hook session-start|stop`: the Claude Code hooks (SPEC §10.5).

mod common;

use assert_cmd::Command;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const NOW: &str = "2026-12-09T10:00:00+11:00";

fn thread(home: &Path) -> Command {
    let mut cmd = common::feedr_in(home);
    cmd.env("FEEDR_NOW", NOW).arg("thread");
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

/// Start a thread as `claude:<session>`; returns its id.
fn start(home: &Path, session: &str, goal: &str) -> String {
    ok(thread(home)
        .env("CLAUDE_CODE_SESSION_ID", session)
        .args(["start", goal]))
    .trim()
    .to_string()
}

fn report(home: &Path, session: &str, id: &str, state: &str) {
    let mut cmd = thread(home);
    cmd.env("CLAUDE_CODE_SESSION_ID", session)
        .args(["report", id, "--state", state]);
    if state == "waiting-on-others" {
        cmd.args(["--waiting-on", "reviewer"]);
    }
    ok(&mut cmd);
}

fn show_json(home: &Path, id: &str) -> Value {
    serde_json::from_str(&ok(thread(home).args(["show", id, "--json"]))).unwrap()
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/transcripts")
        .join(name)
}

/// Run `feedr thread hook <which>` with `input` as the hook JSON on stdin.
fn hook(home: &Path, which: &str, input: Value) -> Command {
    let mut cmd = thread(home);
    cmd.args(["hook", which]).write_stdin(input.to_string());
    cmd
}

fn session_start_input(session: &str, source: &str) -> Value {
    json!({
        "session_id": session,
        "transcript_path": "/nonexistent/transcript.jsonl",
        "cwd": "/work",
        "hook_event_name": "SessionStart",
        "source": source,
    })
}

/// The context a SessionStart hook adds, or None when it printed nothing.
fn injected(stdout: &str) -> Option<String> {
    if stdout.trim().is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(stdout).expect("SessionStart prints JSON");
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "SessionStart");
    Some(
        v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .to_string(),
    )
}

#[test]
fn session_start_tells_a_resumed_session_its_thread() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "sess-1", "Fix the auth redirect loop");
    ok(thread(home.path())
        .env("CLAUDE_CODE_SESSION_ID", "sess-1")
        .args(["report", &id, "--state", "agent-working"])
        .args([
            "--progress",
            "found the cookie bug",
            "--next",
            "write the fix",
        ]));

    let out = ok(&mut hook(
        home.path(),
        "session-start",
        session_start_input("sess-1", "resume"),
    ));
    let ctx = injected(&out).expect("context injected");
    assert!(ctx.contains("fix-the-auth-redirect-loop"), "{ctx}");
    assert!(ctx.contains("Fix the auth redirect loop"), "{ctx}");
    assert!(ctx.contains("agent-working"), "{ctx}");
    assert!(ctx.contains("found the cookie bug"), "{ctx}");
    assert!(ctx.contains("write the fix"), "{ctx}");
    assert!(ctx.contains("feedr thread report"), "{ctx}");
}

#[test]
fn session_start_injects_nothing_for_a_session_with_no_thread() {
    let home = tempfile::tempdir().unwrap();
    start(home.path(), "sess-other", "Someone else's work");
    let out = ok(&mut hook(
        home.path(),
        "session-start",
        session_start_input("sess-1", "startup"),
    ));
    assert_eq!(injected(&out), None);
}

#[test]
fn feedr_thread_attaches_the_new_session_before_the_lookup() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "sess-1", "Ship the widget export");

    let out = ok(hook(
        home.path(),
        "session-start",
        session_start_input("sess-2", "startup"),
    )
    .env("FEEDR_THREAD", &id));
    let ctx = injected(&out).expect("context injected");
    assert!(ctx.contains(&id), "{ctx}");

    let t = show_json(home.path(), &id);
    let refs: Vec<&str> = t["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["ref"].as_str().unwrap())
        .collect();
    assert!(refs.contains(&"session:claude:sess-2"), "{refs:?}");
    let last = t["log"].as_array().unwrap().last().unwrap();
    assert_eq!(last["kind"], "attach");
    assert_eq!(last["by"], "claude:sess-2");
}

#[test]
fn feedr_thread_naming_no_thread_fails_the_hook() {
    let home = tempfile::tempdir().unwrap();
    hook(
        home.path(),
        "session-start",
        session_start_input("sess-2", "startup"),
    )
    .env("FEEDR_THREAD", "no-such-thread")
    .assert()
    .failure()
    .stderr(predicates::str::contains("no thread no-such-thread"));
}

#[test]
fn session_start_leaves_out_parked_threads() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "sess-1", "Old work");
    ok(thread(home.path()).args(["park", &id, "--reason", "dropped"]));
    let out = ok(&mut hook(
        home.path(),
        "session-start",
        session_start_input("sess-1", "resume"),
    ));
    assert_eq!(injected(&out), None);
}

fn stop_input(session: &str, transcript: &str, active: bool) -> Value {
    json!({
        "session_id": session,
        "transcript_path": fixture(transcript),
        "cwd": "/work",
        "hook_event_name": "Stop",
        "stop_hook_active": active,
    })
}

/// The reason a Stop hook blocked with, or None when it let the stop go.
fn blocked(stdout: &str) -> Option<String> {
    if stdout.trim().is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(stdout).expect("Stop prints JSON");
    assert_eq!(v["decision"], "block");
    Some(v["reason"].as_str().unwrap().to_string())
}

fn run_stop(home: &Path, session: &str, transcript: &str) -> Option<String> {
    blocked(&ok(&mut hook(
        home,
        "stop",
        stop_input(session, transcript, false),
    )))
}

#[test]
fn a_quick_question_with_no_thread_stops_freely() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(
        run_stop(home.path(), "sess-1", "quick-question.jsonl"),
        None
    );
}

#[test]
fn a_push_after_the_last_report_blocks_the_stop() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "sess-1", "Fix the redirect loop");
    report(home.path(), "sess-1", &id, "waiting-on-others");
    let why = run_stop(home.path(), "sess-1", "push-after-report.jsonl").expect("blocked");
    assert!(why.contains("git push -u origin HEAD"), "{why}");
    assert!(why.contains(&id), "{why}");
    assert!(why.contains("feedr thread report"), "{why}");
    // `git commit -m "push …"` and `gh pr view` are not outward actions.
    assert!(!why.contains("git commit"), "{why}");
    assert!(!why.contains("gh pr view"), "{why}");
}

#[test]
fn a_report_after_the_push_lets_the_stop_go() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "sess-1", "Fix the redirect loop");
    report(home.path(), "sess-1", &id, "waiting-on-others");
    assert_eq!(
        run_stop(home.path(), "sess-1", "report-after-push.jsonl"),
        None
    );
}

#[test]
fn a_report_that_failed_does_not_count() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "sess-1", "Fix the redirect loop");
    report(home.path(), "sess-1", &id, "waiting-on-others");
    let why =
        run_stop(home.path(), "sess-1", "failed-report-after-comment.jsonl").expect("blocked");
    assert!(why.contains("gh pr comment 12"), "{why}");
}

#[test]
fn an_outward_action_with_no_thread_asks_for_one() {
    let home = tempfile::tempdir().unwrap();
    let why = run_stop(home.path(), "sess-1", "push-only.jsonl").expect("blocked");
    assert!(why.contains("git push -u origin HEAD"), "{why}");
    assert!(why.contains("feedr thread start"), "{why}");
}

#[test]
fn a_last_report_of_agent_working_blocks_until_a_new_state() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "sess-1", "Fix the redirect loop");
    let why = run_stop(home.path(), "sess-1", "quick-question.jsonl").expect("blocked");
    assert!(why.contains(&id), "{why}");
    assert!(why.contains("agent-working"), "{why}");

    report(home.path(), "sess-1", &id, "ready-to-close");
    assert_eq!(
        run_stop(home.path(), "sess-1", "quick-question.jsonl"),
        None
    );
}

#[test]
fn agent_working_claimed_by_another_session_does_not_block() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "sess-1", "Fix the redirect loop");
    ok(hook(
        home.path(),
        "session-start",
        session_start_input("sess-2", "startup"),
    )
    .env("FEEDR_THREAD", &id));
    assert_eq!(
        run_stop(home.path(), "sess-2", "quick-question.jsonl"),
        None
    );
}

#[test]
fn a_stop_already_continued_by_the_hook_is_let_go() {
    let home = tempfile::tempdir().unwrap();
    start(home.path(), "sess-1", "Fix the redirect loop");
    let out = ok(&mut hook(
        home.path(),
        "stop",
        stop_input("sess-1", "push-after-report.jsonl", true),
    ));
    assert_eq!(blocked(&out), None);
}

#[test]
fn outward_action_patterns_come_from_config() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "sess-1", "Fix the redirect loop");
    report(home.path(), "sess-1", &id, "waiting-on-others");
    assert_eq!(
        run_stop(home.path(), "sess-1", "deploy-after-report.jsonl"),
        None
    );

    let dir = common::config_dir(home.path());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        "[threads.hooks]\noutward_actions = [\"git push\", \"deploy-tool run\"]\n",
    )
    .unwrap();
    let why = run_stop(home.path(), "sess-1", "deploy-after-report.jsonl").expect("blocked");
    assert!(why.contains("deploy-tool run widgets"), "{why}");
}

#[test]
fn the_stop_hook_lists_each_outward_command_once_in_first_seen_order() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "sess-1", "Ship the redirect fix");
    report(home.path(), "sess-1", &id, "waiting-on-others");
    let why = run_stop(home.path(), "sess-1", "push-and-pr-repeated.jsonl").expect("blocked");
    let both = "git push -u origin HEAD && gh pr create --fill";
    assert_eq!(why.matches(both).count(), 1, "{why}");
    assert_eq!(why.matches("gh pr comment 12").count(), 1, "{why}");
    assert!(
        why.find(both).unwrap() < why.find("gh pr comment 12").unwrap(),
        "{why}"
    );
}

#[test]
fn the_stop_hook_shows_the_evidence_list_syntax() {
    let home = tempfile::tempdir().unwrap();
    let why = run_stop(home.path(), "sess-1", "push-only.jsonl").expect("blocked");
    assert!(why.contains("--evidence pr:owner/repo#N[,…]"), "{why}");
    let id = start(home.path(), "sess-1", "Fix the redirect loop");
    report(home.path(), "sess-1", &id, "waiting-on-others");
    let why = run_stop(home.path(), "sess-1", "push-after-report.jsonl").expect("blocked");
    assert!(why.contains("--evidence pr:owner/repo#N[,…]"), "{why}");
}
