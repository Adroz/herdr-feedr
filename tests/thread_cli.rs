//! `feedr thread …`: the thread store and its verbs (SPEC §10.1).

mod common;

use assert_cmd::Command;
use predicates::str::contains;
use serde_json::Value;
use std::path::Path;

const NOW: &str = "2026-12-09T10:00:00+11:00";

/// A hermetic `feedr thread …` with `home` as HOME, the clock fixed at
/// [`NOW`] and no session identity.
fn thread(home: &Path) -> Command {
    let mut cmd = common::feedr_in(home);
    cmd.env("FEEDR_NOW", NOW).arg("thread");
    cmd
}

/// As [`thread`], with `claude:<session>` as the resolved identity.
fn agent(home: &Path, session: &str) -> Command {
    let mut cmd = thread(home);
    cmd.env("CLAUDE_CODE_SESSION_ID", session);
    cmd
}

fn start(home: &Path, goal: &str) -> String {
    let out = agent(home, "sess-1")
        .args(["start", goal])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "start failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn show_json(home: &Path, id: &str) -> Value {
    let out = thread(home).args(["show", id, "--json"]).output().unwrap();
    assert!(
        out.status.success(),
        "show failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn start_prints_a_slug_id_from_the_goal() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Fix the auth redirect loop!");
    assert_eq!(id, "fix-the-auth-redirect-loop");

    let t = show_json(home.path(), &id);
    assert_eq!(t["id"], "fix-the-auth-redirect-loop");
    assert_eq!(t["goal"], "Fix the auth redirect loop!");
    assert_eq!(t["state"], "agent-working");
    assert_eq!(t["claimed_state"], "agent-working");
    assert_eq!(t["last_report"]["at"], NOW);
    assert_eq!(t["last_report"]["by"], "claude:sess-1");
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

fn threads_dir(home: &Path) -> std::path::PathBuf {
    common::config_dir(home).join("threads")
}

#[test]
fn a_goal_already_taken_gets_a_suffix_even_by_an_archived_thread() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(start(home.path(), "Ship v2"), "ship-v2");
    assert_eq!(start(home.path(), "Ship v2"), "ship-v2-2");

    let archive = threads_dir(home.path()).join("archive");
    std::fs::create_dir_all(&archive).unwrap();
    std::fs::write(archive.join("old-work.json"), "{}").unwrap();
    assert_eq!(start(home.path(), "Old work"), "old-work-2");
}

#[test]
fn a_report_is_stamped_and_the_newest_one_sets_the_state() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Fix auth");
    ok(agent(home.path(), "sess-2")
        .env("FEEDR_NOW", "2026-12-09T11:30:00+11:00")
        .args([
            "report",
            &id,
            "--state",
            "waiting-on-others",
            "--waiting-on",
            "review from @octo-reviewer",
            "--progress",
            "PR open, CI green",
            "--next",
            "address review",
        ]));
    ok(agent(home.path(), "sess-2")
        .env("FEEDR_NOW", "2026-12-09T12:00:00+11:00")
        .args([
            "report",
            &id,
            "--state",
            "agent-working",
            "--next",
            "rebase",
        ]));

    let t = show_json(home.path(), &id);
    assert_eq!(t["state"], "agent-working");
    assert_eq!(
        t["waiting_on"],
        Value::Null,
        "waiting on goes with the state"
    );
    assert_eq!(
        t["progress"], "PR open, CI green",
        "kept from an earlier report"
    );
    assert_eq!(t["next"], "rebase");
    assert_eq!(t["last_report"]["at"], "2026-12-09T12:00:00+11:00");
    assert_eq!(t["last_report"]["by"], "claude:sess-2");
    let log = t["log"].as_array().unwrap();
    assert_eq!(log.len(), 3, "start's report and two more: {log:?}");
    assert_eq!(log[1]["kind"], "report");
    assert_eq!(log[1]["state"], "waiting-on-others");
    assert_eq!(log[1]["at"], "2026-12-09T11:30:00+11:00");
    assert_eq!(t["reasons"], serde_json::json!([]));
    assert_eq!(t["stale"], serde_json::json!([]));
}

#[test]
fn a_report_attaches_its_evidence_and_the_reporting_session() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Fix auth");
    ok(agent(home.path(), "sess-2").args([
        "report",
        &id,
        "--state",
        "ready-to-close",
        "--evidence",
        "https://github.com/acme/widgets/pull/12",
        "--evidence",
        "ticket:1200",
    ]));

    let t = show_json(home.path(), &id);
    let refs: Vec<&str> = t["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["ref"].as_str().unwrap())
        .collect();
    assert_eq!(
        refs,
        [
            "session:claude:sess-1",
            "session:claude:sess-2",
            "pr:acme/widgets#12",
            "ticket:1200"
        ]
    );
    assert_eq!(t["evidence"][2]["attached_by"], "claude:sess-2");
    assert_eq!(t["evidence"][2]["attached_at"], NOW);
    assert_eq!(
        t["log"][1]["evidence"],
        serde_json::json!(["pr:acme/widgets#12", "ticket:1200"])
    );
}

#[test]
fn a_report_with_bad_input_writes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Fix auth");
    for (args, complaint) in [
        (
            vec!["--state", "agent-working", "--evidence", "pr:widgets"],
            "evidence must be",
        ),
        (vec!["--state", "waiting-on-others"], "needs --waiting-on"),
        (vec!["--state", "parked"], "feedr thread park"),
        (vec!["--state", "done"], "feedr thread done"),
    ] {
        agent(home.path(), "sess-1")
            .args(["report", &id])
            .args(&args)
            .assert()
            .failure()
            .stderr(contains(complaint));
    }
    agent(home.path(), "sess-1")
        .args(["report", "no-such-thread", "--state", "agent-working"])
        .assert()
        .failure()
        .stderr(contains("no thread no-such-thread"));
    assert_eq!(
        show_json(home.path(), &id)["log"].as_array().unwrap().len(),
        1
    );
}

#[test]
fn a_report_needs_a_session_but_a_note_falls_back_to_me() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Fix auth");
    thread(home.path())
        .args(["report", &id, "--state", "agent-working"])
        .assert()
        .failure()
        .stderr(contains("CLAUDE_CODE_SESSION_ID"));
    ok(thread(home.path()).args(["note", &id, "pinged the reviewer"]));

    let t = show_json(home.path(), &id);
    let note = &t["log"][1];
    assert_eq!(note["kind"], "note");
    assert_eq!(note["by"], "me");
    assert_eq!(note["text"], "pinged the reviewer");
    assert_eq!(
        t["last_report"]["by"], "claude:sess-1",
        "a note is not a report"
    );
}

#[test]
fn one_batch_report_covers_many_threads_and_attaches_the_session_to_each() {
    let home = tempfile::tempdir().unwrap();
    let a = start(home.path(), "Item one");
    let b = start(home.path(), "Item two");
    let entries = format!(
        r#"[
          {{"id": "{a}", "state": "ready-to-close", "evidence": ["pr:acme/widgets#1"]}},
          {{"id": "{b}", "state": "waiting-on-others", "waiting_on": "CI", "progress": "pushed"}}
        ]"#
    );
    let out = ok(agent(home.path(), "batch-9")
        .args(["report", "--batch"])
        .write_stdin(entries));
    assert_eq!(out, format!("{a}\n{b}\n"));

    let ta = show_json(home.path(), &a);
    let tb = show_json(home.path(), &b);
    assert_eq!(ta["state"], "ready-to-close");
    assert_eq!(tb["state"], "waiting-on-others");
    assert_eq!(tb["waiting_on"], "CI");
    for t in [&ta, &tb] {
        assert!(
            t["evidence"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["ref"] == "session:claude:batch-9"),
            "{t}"
        );
        assert_eq!(t["last_report"]["by"], "claude:batch-9");
    }
}

#[test]
fn a_batch_with_one_bad_entry_writes_none_of_it() {
    let home = tempfile::tempdir().unwrap();
    let a = start(home.path(), "Item one");
    let entries = format!(
        r#"[{{"id": "{a}", "state": "ready-to-close"}}, {{"id": "missing", "state": "agent-working"}}]"#
    );
    agent(home.path(), "batch-9")
        .args(["report", "--batch"])
        .write_stdin(entries)
        .assert()
        .failure()
        .stderr(contains("no thread missing"));
    assert_eq!(show_json(home.path(), &a)["state"], "agent-working");

    agent(home.path(), "batch-9")
        .args(["report", "--batch"])
        .write_stdin(r#"[{"id": "x", "state": "agent-working", "colour": "red"}]"#)
        .assert()
        .failure()
        .stderr(contains("unknown field"));
}

#[test]
fn a_batch_that_names_a_thread_twice_writes_none_of_it() {
    let home = tempfile::tempdir().unwrap();
    let a = start(home.path(), "Item one");
    let entries = format!(
        r#"[{{"id": "{a}", "state": "agent-working", "progress": "first"}},
            {{"id": "{a}", "state": "waiting-on-me", "progress": "second"}}]"#
    );
    agent(home.path(), "batch-9")
        .args(["report", "--batch"])
        .write_stdin(entries)
        .assert()
        .failure()
        .stderr(contains(format!("names thread {a} twice")));
    let t = show_json(home.path(), &a);
    assert_eq!(t["log"].as_array().unwrap().len(), 1, "{t}");
}

#[test]
fn set_changes_fields_but_never_the_id() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Fix auth");
    ok(thread(home.path()).args(["set", &id, "goal", "Fix", "the", "login", "loop"]));
    ok(thread(home.path()).args(["set", &id, "tags", "batch:2026-12-08", "infra"]));
    ok(thread(home.path()).args(["set", &id, "scratch-dir", "/work/scratch/auth"]));

    let t = show_json(home.path(), &id);
    assert_eq!(t["id"], "fix-auth");
    assert_eq!(t["goal"], "Fix the login loop");
    assert_eq!(t["tags"], serde_json::json!(["batch:2026-12-08", "infra"]));
    assert_eq!(t["scratch_dir"], "/work/scratch/auth");
    assert_eq!(t["priority"], Value::Null);

    ok(thread(home.path()).args(["set", &id, "tags"]));
    assert_eq!(show_json(home.path(), &id)["tags"], serde_json::json!([]));
}

#[test]
fn a_parked_thread_keeps_its_log_and_takes_no_more_reports() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Fix auth");
    thread(home.path())
        .args(["park", &id])
        .assert()
        .failure()
        .stderr(contains("--reason"));
    ok(thread(home.path()).args(["park", &id, "--reason", "superseded by the new login"]));

    let t = show_json(home.path(), &id);
    assert_eq!(t["state"], "parked");
    assert_eq!(t["park_reason"], "superseded by the new login");
    assert_eq!(t["log"].as_array().unwrap().len(), 2);

    agent(home.path(), "sess-1")
        .args(["report", &id, "--state", "agent-working"])
        .assert()
        .failure()
        .stderr(contains("final"));
    thread(home.path())
        .args(["park", &id, "--reason", "again"])
        .assert()
        .failure()
        .stderr(contains("final"));
    ok(thread(home.path()).args(["note", &id, "notes still land"]));
}

#[test]
fn show_prints_the_whole_log() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Fix auth");
    ok(agent(home.path(), "sess-1").args([
        "report",
        &id,
        "--state",
        "waiting-on-me",
        "--progress",
        "needs a decision",
    ]));
    ok(thread(home.path()).args(["note", &id, "decided: keep the old flow"]));

    let out = ok(thread(home.path()).args(["show", &id]));
    assert!(
        out.starts_with("fix-auth — Fix auth\nstate: waiting-on-me\n"),
        "{out}"
    );
    assert!(out.contains("progress: needs a decision"), "{out}");
    assert!(
        out.contains(&format!("{NOW} claude:sess-1 report agent-working")),
        "{out}"
    );
    assert!(
        out.contains("claude:sess-1 report waiting-on-me · progress: needs a decision"),
        "{out}"
    );
    assert!(out.contains("me note: decided: keep the old flow"), "{out}");
}

#[test]
fn list_prints_open_threads_and_filters() {
    let home = tempfile::tempdir().unwrap();
    let a = start(home.path(), "Item one");
    let b = start(home.path(), "Item two");
    ok(thread(home.path()).args(["park", &b, "--reason", "dropped"]));
    ok(thread(home.path()).args(["set", &a, "tags", "batch:x"]));

    let out = ok(thread(home.path()).arg("list"));
    assert!(out.contains("item-one  [agent-working]  Item one"), "{out}");
    assert!(out.contains("item-two  [parked]  Item two"), "{out}");

    let parked: Value = serde_json::from_str(&ok(
        thread(home.path()).args(["list", "--json", "--state", "parked"])
    ))
    .unwrap();
    assert_eq!(parked.as_array().unwrap().len(), 1);
    assert_eq!(parked[0]["id"], "item-two");
    assert!(parked[0]["log"].is_array());

    let tagged: Value = serde_json::from_str(&ok(
        thread(home.path()).args(["list", "--json", "--tag", "batch:x"])
    ))
    .unwrap();
    assert_eq!(tagged.as_array().unwrap().len(), 1);
    assert_eq!(tagged[0]["id"], "item-one");

    let none: Value = serde_json::from_str(&ok(
        thread(tempfile::tempdir().unwrap().path()).args(["list", "--json"])
    ))
    .unwrap();
    assert_eq!(none, serde_json::json!([]));
}

#[test]
fn the_store_is_one_file_per_thread_and_the_dir_can_be_moved() {
    let home = tempfile::tempdir().unwrap();
    start(home.path(), "Item one");
    start(home.path(), "Item two");
    let mut files: Vec<String> = std::fs::read_dir(threads_dir(home.path()))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| !n.ends_with(".lock"))
        .collect();
    files.sort();
    assert_eq!(files, ["item-one.json", "item-two.json"]);

    let elsewhere = tempfile::tempdir().unwrap();
    let id = {
        let out = agent(home.path(), "s")
            .env("FEEDR_THREADS_DIR", elsewhere.path())
            .args(["start", "Moved"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    assert!(elsewhere.path().join(format!("{id}.json")).exists());
    thread(home.path())
        .args(["show", &id])
        .assert()
        .failure()
        .stderr(contains("no thread moved"));
}

#[test]
fn concurrent_writers_lose_no_entries() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Busy thread");
    const N: usize = 32;
    let outputs = common::feedr_parallel(home.path(), N, |i| {
        let mut args = vec!["thread".to_string()];
        if i % 2 == 0 {
            args.extend([
                "report".into(),
                id.clone(),
                "--state".into(),
                "agent-working".into(),
                "--agent".into(),
                format!("claude:p{i}"),
            ]);
        } else {
            args.extend(["note".into(), id.clone(), format!("note {i}")]);
        }
        args
    });
    for (i, out) in outputs.iter().enumerate() {
        assert!(
            out.status.success(),
            "writer {i} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let t = show_json(home.path(), &id);
    assert_eq!(t["log"].as_array().unwrap().len(), N + 1, "{t}");
    assert_eq!(t["evidence"].as_array().unwrap().len(), 1 + N / 2);
}

#[test]
fn the_feed_file_flag_is_ignored() {
    let home = tempfile::tempdir().unwrap();
    let feed = home.path().join("feed.md");
    ok(common::feedr_in(home.path()).env("FEEDR_NOW", NOW).args([
        "--file",
        feed.to_str().unwrap(),
        "thread",
        "start",
        "Goal",
    ]));
    assert!(!feed.exists());
}

#[test]
fn a_bad_clock_override_is_an_error() {
    let home = tempfile::tempdir().unwrap();
    thread(home.path())
        .env("FEEDR_NOW", "tuesday")
        .args(["start", "Goal"])
        .assert()
        .failure()
        .stderr(contains("FEEDR_NOW"));
}

/// Without herdr's agent list, goto can't tell a live session from a gone
/// one, so it resumes nothing: a second `--resume` on a live session would
/// run it twice.
#[test]
fn goto_without_herdrs_agent_list_refuses_to_resume_and_names_the_resume_command() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Add retry");
    let gone = home.path().join("no-herdr.sock");
    thread(home.path())
        .env("HERDR_SOCKET_PATH", &gone)
        .args(["goto", &id])
        .assert()
        .failure()
        .stderr(contains("herdr's agent list is unavailable"))
        .stderr(contains("resume manually: claude --resume sess-1"));
}

#[test]
fn goto_on_a_thread_with_no_session_says_so() {
    let home = tempfile::tempdir().unwrap();
    let id = ok(thread(home.path()).args(["start", "Plan the week"]));
    thread(home.path())
        .args(["goto", id.trim()])
        .assert()
        .failure()
        .stderr(contains("thread plan-the-week has no session to go to"));
}

#[test]
fn goto_is_listed_in_help() {
    let home = tempfile::tempdir().unwrap();
    thread(home.path())
        .arg("--help")
        .assert()
        .success()
        .stdout(contains("goto"));
}

fn evidence_refs(t: &Value) -> Vec<String> {
    t["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["ref"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn every_evidence_flag_takes_a_comma_separated_list() {
    let home = tempfile::tempdir().unwrap();
    let id = ok(agent(home.path(), "sess-1").args([
        "start",
        "Ship the widgets",
        "--evidence",
        "pr:acme/widgets#81,pr:acme/widgets#82",
    ]))
    .trim()
    .to_string();
    ok(agent(home.path(), "sess-1").args([
        "report",
        &id,
        "--state",
        "agent-working",
        "--evidence",
        " ticket:1200 , ,https://github.com/acme/widgets/pull/83,",
        "--evidence",
        "ticket:1201",
    ]));
    ok(agent(home.path(), "sess-1").args([
        "attach",
        &id,
        "pr:acme/widgets#84, deploy:web/9",
        "ticket:1202",
    ]));

    assert_eq!(
        evidence_refs(&show_json(home.path(), &id)),
        [
            "session:claude:sess-1",
            "pr:acme/widgets#81",
            "pr:acme/widgets#82",
            "ticket:1200",
            "pr:acme/widgets#83",
            "ticket:1201",
            "pr:acme/widgets#84",
            "deploy:web/9",
            "ticket:1202",
        ]
    );
}
