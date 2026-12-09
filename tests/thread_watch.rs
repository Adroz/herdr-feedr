//! `feedr thread watch` (SPEC §10.10): thread events as NDJSON on stdout,
//! driven by real `feedr thread` writes from other processes.
//!
//! herdr's `agent_status` side is unit-tested in `src/thread/watch.rs`
//! against the fake herdr socket, which integration tests can't reach.

mod common;

use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const NOW: &str = "2026-12-09T10:00:00+11:00";

/// A running `feedr thread watch`, read line by line on a thread so a test
/// can wait for the next event with a timeout.
struct Watch {
    child: Child,
    lines: mpsc::Receiver<String>,
}

impl Watch {
    fn start(home: &Path) -> Self {
        let mut cmd = Command::new(assert_cmd::cargo::cargo_bin("feedr"));
        common::hermetic_std(&mut cmd, home);
        let mut child = cmd
            .args(["thread", "watch"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines() {
                let Ok(line) = line else { return };
                if tx.send(line).is_err() {
                    return;
                }
            }
        });
        let mut w = Watch { child, lines };
        let first = w.next().expect("watch printed nothing");
        assert_eq!(first["event"], "watching", "{first}");
        w
    }

    /// The next event, or `None` after a few seconds of silence.
    fn next(&mut self) -> Option<Value> {
        let line = self.lines.recv_timeout(Duration::from_secs(10)).ok()?;
        Some(serde_json::from_str(&line).unwrap_or_else(|e| panic!("not JSON: {line:?}: {e}")))
    }

    /// Events until `n` have arrived (fails after a silence).
    fn take(&mut self, n: usize) -> Vec<Value> {
        (0..n)
            .map(|i| {
                self.next()
                    .unwrap_or_else(|| panic!("expected {n} events, got {i}"))
            })
            .collect()
    }

    /// No event arrives in a short while.
    fn quiet(&mut self) -> bool {
        self.lines
            .recv_timeout(Duration::from_millis(1500))
            .is_err()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn feedr(home: &Path, session: Option<&str>) -> assert_cmd::Command {
    let mut cmd = common::feedr_in(home);
    cmd.env("FEEDR_NOW", NOW).arg("thread");
    if let Some(s) = session {
        cmd.env("CLAUDE_CODE_SESSION_ID", s);
    }
    cmd
}

fn ok(cmd: &mut assert_cmd::Command) -> String {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "feedr failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn start(home: &Path, goal: &str) -> String {
    ok(feedr(home, Some("worker")).args(["start", goal]))
}

#[test]
fn watch_opens_with_the_threads_dir_and_the_findings_queue() {
    let home = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(assert_cmd::cargo::cargo_bin("feedr"));
    common::hermetic_std(&mut cmd, home.path());
    let dir = home.path().join("threads-here");
    let mut child = cmd
        .args(["thread", "watch"])
        .env("FEEDR_THREADS_DIR", &dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let _ = child.kill();
    let _ = child.wait();
    let first: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(first["event"], "watching");
    assert_eq!(first["threads_dir"], dir.to_str().unwrap());
    assert_eq!(
        first["findings_queue"],
        dir.join("findings.md").to_str().unwrap()
    );
}

#[test]
fn a_new_thread_streams_its_first_report() {
    let home = tempfile::tempdir().unwrap();
    let mut w = Watch::start(home.path());

    let id = start(home.path(), "Fix auth redirect loop");

    let ev = w.next().expect("no event for the new thread");
    assert_eq!(ev["event"], "report");
    assert_eq!(ev["thread"], id.as_str());
    assert_eq!(ev["state"], "agent-working");
    assert_eq!(ev["by"], "claude:worker");
    assert_eq!(ev["at"], NOW);
}

#[test]
fn a_ready_to_close_report_streams_a_report_then_the_claim() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Fix auth redirect loop");
    let mut w = Watch::start(home.path());

    ok(feedr(home.path(), Some("worker")).args([
        "report",
        &id,
        "--state",
        "ready-to-close",
        "--progress",
        "fix pushed",
    ]));

    let evs = w.take(2);
    assert_eq!(evs[0]["event"], "report");
    assert_eq!(evs[0]["state"], "ready-to-close");
    assert_eq!(evs[0]["progress"], "fix pushed");
    assert_eq!(evs[1]["event"], "ready_to_close");
    assert_eq!(evs[1]["thread"], id.as_str());
    assert_eq!(evs[1]["sessions"], serde_json::json!(["claude:worker"]));
}

#[test]
fn a_confirm_streams_a_confirm_event() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Fix auth redirect loop");
    let mut w = Watch::start(home.path());

    ok(feedr(home.path(), None).args(["confirm", &id]));

    let ev = w.next().expect("no confirm event");
    assert_eq!(ev["event"], "confirm");
    assert_eq!(ev["thread"], id.as_str());
    assert_eq!(ev["by"], "me");
}

#[test]
fn history_from_before_the_watch_is_not_replayed_and_notes_are_not_streamed() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), "Fix auth redirect loop");
    ok(feedr(home.path(), Some("worker")).args(["report", &id, "--state", "ready-to-close"]));
    let mut w = Watch::start(home.path());

    ok(feedr(home.path(), None).args(["note", &id, "looked at it"]));

    assert!(w.quiet(), "a note or old history was streamed");
}

#[test]
fn each_thread_of_a_batch_report_streams_on_its_own() {
    let home = tempfile::tempdir().unwrap();
    let a = start(home.path(), "Ship widget one");
    let b = start(home.path(), "Ship widget two");
    let mut w = Watch::start(home.path());

    let batch = format!(
        r#"[{{"id":"{a}","state":"ready-to-close"}},{{"id":"{b}","state":"ready-to-close"}}]"#
    );
    ok(feedr(home.path(), Some("worker"))
        .args(["report", "--batch"])
        .write_stdin(batch));

    let evs = w.take(4);
    let claims: Vec<&str> = evs
        .iter()
        .filter(|e| e["event"] == "ready_to_close")
        .map(|e| e["thread"].as_str().unwrap())
        .collect();
    let mut claims = claims;
    claims.sort();
    let mut want = vec![a.as_str(), b.as_str()];
    want.sort();
    assert_eq!(claims, want);
}
