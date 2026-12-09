//! Archive and report queries (SPEC §10.12), through the `feedr thread` CLI.

mod common;

use assert_cmd::Command;
use common::FakeHerdrBin;
use predicates::str::contains;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// A hermetic `feedr thread …` as the human (`me`) at `now`.
fn me_at(home: &Path, now: &str) -> Command {
    let mut cmd = common::feedr_in(home);
    cmd.env("FEEDR_NOW", now).arg("thread");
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

fn start(home: &Path, now: &str, args: &[&str]) -> String {
    ok(me_at(home, now).arg("start").args(args))
        .trim()
        .to_string()
}

/// A thread with no diff, confirmed and done at `now`.
fn done_thread(home: &Path, now: &str, goal: &str) -> String {
    let id = start(home, now, &[goal]);
    ok(me_at(home, now).args(["confirm", &id]));
    ok(me_at(home, now).args(["done", &id]));
    id
}

fn parked_thread(home: &Path, now: &str, goal: &str) -> String {
    let id = start(home, now, &[goal]);
    ok(me_at(home, now).args(["park", &id, "--reason", "not needed"]));
    id
}

fn list_json(home: &Path, now: &str, args: &[&str]) -> Vec<Value> {
    let out = ok(me_at(home, now).args(["list", "--json"]).args(args));
    serde_json::from_str::<Value>(&out)
        .unwrap()
        .as_array()
        .unwrap()
        .clone()
}

fn ids(rows: &[Value]) -> Vec<String> {
    let mut ids: Vec<String> = rows
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_string())
        .collect();
    ids.sort();
    ids
}

fn threads_dir(home: &Path) -> PathBuf {
    common::config_dir(home).join("threads")
}

const LATER: &str = "2026-12-20T10:00:00+11:00";

#[test]
fn archive_moves_done_and_parked_threads_finished_before_the_date() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let old_done = done_thread(h, "2026-12-01T10:00:00+11:00", "Old done");
    let old_parked = parked_thread(h, "2026-12-02T10:00:00+11:00", "Old parked");
    let new_done = done_thread(h, "2026-12-08T10:00:00+11:00", "New done");
    let open = start(h, "2026-12-01T10:00:00+11:00", &["Still open"]);

    let out = ok(me_at(h, LATER).args(["archive", "--done-before", "2026-12-08"]));
    let mut moved: Vec<&str> = out.lines().collect();
    moved.sort();
    assert_eq!(moved, [old_done.as_str(), old_parked.as_str()]);

    // Out of the view: the default list and the parked state filter.
    assert_eq!(ids(&list_json(h, LATER, &[])), [open.as_str()]);
    assert_eq!(
        ids(&list_json(
            h,
            LATER,
            &["--state", "parked", "--state", "done"]
        )),
        [new_done.as_str()]
    );
    // Still readable.
    let t: Value =
        serde_json::from_str(&ok(me_at(h, LATER).args(["show", &old_done, "--json"]))).unwrap();
    assert_eq!(t["state"], "done");
    assert_eq!(t["archived"], true);
    let t: Value =
        serde_json::from_str(&ok(me_at(h, LATER).args(["show", &open, "--json"]))).unwrap();
    assert_eq!(t["archived"], false);
}

#[test]
fn archive_needs_a_date() {
    let home = tempfile::tempdir().unwrap();
    me_at(home.path(), LATER)
        .args(["archive", "--done-before", "last week"])
        .assert()
        .failure()
        .stderr(contains("YYYY-MM-DD"));
}

#[test]
fn list_done_since_returns_done_threads_and_their_logs_archived_or_not() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let before = done_thread(h, "2026-12-01T10:00:00+11:00", "Done long ago");
    let archived = done_thread(h, "2026-12-03T10:00:00+11:00", "Done and archived");
    let live = done_thread(h, "2026-12-05T10:00:00+11:00", "Done lately");
    parked_thread(h, "2026-12-05T10:00:00+11:00", "Parked lately");
    start(h, "2026-12-05T10:00:00+11:00", &["Still open"]);
    ok(me_at(h, LATER).args(["archive", "--done-before", "2026-12-04"]));

    let rows = list_json(h, LATER, &["--done-since", "2026-12-03"]);
    assert_eq!(ids(&rows), [archived.clone(), live.clone()]);
    let a = rows.iter().find(|t| t["id"] == archived.as_str()).unwrap();
    assert_eq!(a["archived"], true);
    let kinds: Vec<&str> = a["log"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["report", "confirm", "report"]);
    assert!(!ids(&rows).contains(&before));
}

#[test]
fn list_archived_returns_only_archived_threads_in_any_state() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let done = done_thread(h, "2026-12-01T10:00:00+11:00", "Old done");
    let parked = parked_thread(h, "2026-12-01T10:00:00+11:00", "Old parked");
    start(h, "2026-12-01T10:00:00+11:00", &["Still open"]);
    ok(me_at(h, LATER).args(["archive", "--done-before", "2026-12-10"]));

    let rows = list_json(h, LATER, &["--archived"]);
    assert_eq!(ids(&rows), [done.clone(), parked.clone()]);
    assert!(rows
        .iter()
        .all(|t| t["archived"] == true && t["log"].is_array()));
    assert_eq!(
        ids(&list_json(h, LATER, &["--archived", "--state", "parked"])),
        [parked]
    );
    let text = ok(me_at(h, LATER).args(["list", "--archived"]));
    assert!(
        text.contains(&format!("{done}  [done]  Old done  (archived)")),
        "{text}"
    );
}

#[test]
fn an_id_stays_unique_against_archived_threads() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let old = done_thread(h, "2026-12-01T10:00:00+11:00", "Fix the login");
    ok(me_at(h, LATER).args(["archive", "--done-before", "2026-12-10"]));
    let new = start(h, LATER, &["Fix the login"]);
    assert_eq!(old, "fix-the-login");
    assert_eq!(new, "fix-the-login-2");
}

#[test]
fn an_archived_thread_takes_no_more_writes() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let id = done_thread(h, "2026-12-01T10:00:00+11:00", "Old done");
    ok(me_at(h, LATER).args(["archive", "--done-before", "2026-12-10"]));

    me_at(h, LATER)
        .args(["attach", &id, "pr:acme/widgets#7"])
        .assert()
        .failure()
        .stderr(contains(format!("thread {id} is archived")));
    me_at(h, LATER)
        .args(["note", &id, "one more thing"])
        .assert()
        .failure()
        .stderr(contains("archived"));
    assert!(
        !threads_dir(h).join(format!("{id}.json")).exists(),
        "no second copy in the live dir"
    );
}

/// Write the facts cache as the puller would: `entries` by evidence.
fn seed_facts(home: &Path, entries: Value) {
    let dir = threads_dir(home);
    std::fs::create_dir_all(&dir).unwrap();
    let cache = json!({
        "sources": {"github": {"fetched_at": "2026-12-19T09:58:00+11:00"}},
        "entries": entries,
    });
    std::fs::write(dir.join("facts.cache.json"), cache.to_string()).unwrap();
}

#[test]
fn archived_threads_keep_their_evidence_so_it_is_never_unclaimed() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let id = start(
        h,
        "2026-12-01T10:00:00+11:00",
        &["Ship it", "--evidence", "pr:acme/widgets#12"],
    );
    ok(me_at(h, "2026-12-01T10:00:00+11:00").args(["confirm", &id]));
    ok(me_at(h, "2026-12-01T10:00:00+11:00").args(["park", &id, "--reason", "dropped"]));
    ok(me_at(h, LATER).args(["archive", "--done-before", "2026-12-10"]));
    seed_facts(
        h,
        json!({
            "pr:acme/widgets#12": {
                "source": "github", "fetched_at": "2026-12-19T09:58:00+11:00",
                "title": "Ship it", "facts": [{"fact": "pr", "state": "merged", "draft": false}],
            },
            "pr:acme/widgets#13": {
                "source": "github", "fetched_at": "2026-12-19T09:58:00+11:00",
                "title": "Other", "facts": [{"fact": "pr", "state": "open", "draft": false}],
            },
        }),
    );
    let out = ok(me_at(h, LATER).args(["list", "--unclaimed"]));
    assert!(!out.contains("pr:acme/widgets#12"), "{out}");
    assert!(out.contains("pr:acme/widgets#13"), "{out}");

    let other = start(h, LATER, &["Another"]);
    me_at(h, LATER)
        .args(["attach", &other, "pr:acme/widgets#12"])
        .assert()
        .failure()
        .stderr(contains(format!("already belongs to thread {id}")));
}

#[test]
fn pull_refuses_an_archived_thread() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let id = start(
        h,
        "2026-12-01T10:00:00+11:00",
        &["Ship it", "--evidence", "pr:acme/widgets#12"],
    );
    ok(me_at(h, "2026-12-01T10:00:00+11:00").args(["park", &id, "--reason", "dropped"]));
    ok(me_at(h, LATER).args(["archive", "--done-before", "2026-12-10"]));
    let gh = fake_gh(h, &[]);
    me_at(h, LATER)
        .env("FEEDR_GH_BIN", &gh.path)
        .args(["pull", &id])
        .assert()
        .failure()
        .stderr(contains("archived"));
    assert!(gh.calls().is_empty(), "{:?}", gh.calls());
}

fn fake_gh(home: &Path, replies: &[(&str, Option<&str>)]) -> FakeHerdrBin {
    let dir = home.join("gh");
    std::fs::create_dir_all(&dir).unwrap();
    FakeHerdrBin::new(&dir, replies)
}

#[test]
fn the_puller_archives_threads_finished_more_than_14_days_ago() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let old_done = done_thread(h, "2026-12-05T09:00:00+11:00", "Done 15 days ago");
    let old_parked = parked_thread(h, "2026-12-05T09:00:00+11:00", "Parked 15 days ago");
    let recent = done_thread(h, "2026-12-07T10:00:00+11:00", "Done 13 days ago");
    let open = start(h, "2026-12-01T10:00:00+11:00", &["Open for weeks"]);
    let reply = json!({"data": {"search": {"nodes": []}}}).to_string();
    let gh = fake_gh(h, &[("'api graphql'*search*", Some(&reply))]);

    ok(me_at(h, LATER)
        .env("FEEDR_GH_BIN", &gh.path)
        .args(["puller", "--once"]));
    assert_eq!(
        ids(&list_json(h, LATER, &["--archived"])),
        [old_done, old_parked]
    );
    let mut live = ids(&list_json(
        h,
        LATER,
        &["--state", "done", "--state", "agent-working"],
    ));
    live.sort();
    assert_eq!(live, [recent, open]);
}

#[test]
fn the_backstop_runs_even_when_the_pull_fails() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let old = done_thread(h, "2026-12-01T09:00:00+11:00", "Done long ago");
    let gh = fake_gh(h, &[]);
    me_at(h, LATER)
        .env("FEEDR_GH_BIN", &gh.path)
        .args(["puller", "--once"])
        .assert()
        .failure();
    assert_eq!(ids(&list_json(h, LATER, &["--archived"])), [old]);
}
