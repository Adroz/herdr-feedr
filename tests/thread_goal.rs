//! Goal changes (SPEC §10.1): `set goal` logs the old and new goal, and
//! `show` carries the first goal and whether the human has seen the change.

mod common;

use assert_cmd::Command;
use serde_json::Value;
use std::path::Path;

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

fn start(home: &Path, goal: &str) -> String {
    ok(thread(home)
        .env("CLAUDE_CODE_SESSION_ID", "sess-1")
        .args(["start", goal]))
    .trim()
    .to_string()
}

fn show_json(home: &Path, id: &str) -> Value {
    serde_json::from_str(&ok(thread(home).args(["show", id, "--json"]))).unwrap()
}

#[test]
fn a_thread_never_changed_has_its_goal_as_first_goal_and_nothing_unseen() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Uploads accept zip files");
    let t = show_json(home.path(), &id);
    assert_eq!(t["first_goal"], "Uploads accept zip files");
    assert_eq!(t["goal_change_unseen"], false);
}

#[test]
fn setting_the_goal_logs_the_old_and_new_goal_by_its_author() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Uploads accept zip files");
    ok(thread(home.path())
        .env("CLAUDE_CODE_SESSION_ID", "sess-1")
        .args(["set", &id, "goal", "Uploads accept zip and tar files"]));
    ok(thread(home.path()).args(["set", &id, "goal", "Uploads accept any archive"]));

    let t = show_json(home.path(), &id);
    assert_eq!(t["goal"], "Uploads accept any archive");
    assert_eq!(t["first_goal"], "Uploads accept zip files");
    assert_eq!(t["goal_change_unseen"], true);
    let goals: Vec<&Value> = t["log"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "goal")
        .collect();
    assert_eq!(goals.len(), 2);
    assert_eq!(goals[0]["from"], "Uploads accept zip files");
    assert_eq!(goals[0]["to"], "Uploads accept zip and tar files");
    assert_eq!(goals[0]["by"], "claude:sess-1");
    assert_eq!(goals[1]["by"], "me");

    let text = ok(thread(home.path()).args(["show", &id]));
    assert!(
        text.contains("first goal: Uploads accept zip files"),
        "{text}"
    );
    assert!(text.contains("goal changed, not seen yet"), "{text}");
}

#[test]
fn setting_the_same_goal_logs_nothing() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Uploads accept zip files");
    ok(thread(home.path()).args(["set", &id, "goal", "Uploads accept zip files"]));
    let t = show_json(home.path(), &id);
    assert_eq!(t["goal_change_unseen"], false);
    assert!(!t["log"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "goal"));
}

#[test]
fn seen_records_the_human_saw_the_change_once() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Uploads accept zip files");
    ok(thread(home.path()).args(["set", &id, "goal", "Uploads accept any archive"]));
    // As the pane runs it: an agent identity in the environment is ignored.
    ok(thread(home.path())
        .env("CLAUDE_CODE_SESSION_ID", "sess-1")
        .args(["seen", &id]));
    ok(thread(home.path()).args(["seen", &id]));

    let t = show_json(home.path(), &id);
    assert_eq!(t["goal_change_unseen"], false);
    assert_eq!(t["first_goal"], "Uploads accept zip files");
    let seen: Vec<&Value> = t["log"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "goal_seen")
        .collect();
    assert_eq!(seen.len(), 1, "a second seen writes nothing");
    assert_eq!(seen[0]["by"], "me");

    // A later change is unseen again.
    ok(thread(home.path()).args(["set", &id, "goal", "Uploads accept zip files only"]));
    assert_eq!(show_json(home.path(), &id)["goal_change_unseen"], true);
}

#[test]
fn a_final_thread_takes_no_goal_change() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Uploads accept zip files");
    ok(thread(home.path()).args(["park", &id, "--reason", "dropped"]));
    thread(home.path())
        .args(["set", &id, "goal", "Uploads accept any archive"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("final"));
}
