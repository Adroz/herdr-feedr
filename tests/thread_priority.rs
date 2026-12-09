//! `feedr thread …` and the priorities list (SPEC §10.11).

mod common;

use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};

const NOW: &str = "2026-12-09T10:00:00+11:00";

const LIST: &str = "\
# Priorities

- [ ] {ship-v2} Ship v2 of the importer
- [x] {hire} Hire a second reviewer
- [ ] No slug on this one
Some prose that mentions {not-a-slug}.
";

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

fn err(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(!out.status.success(), "feedr should have failed");
    String::from_utf8(out.stderr).unwrap()
}

/// Write the priorities list and point `[threads] priorities_path` at it.
fn with_list(home: &Path, text: &str) -> PathBuf {
    let list = home.join("priorities.md");
    std::fs::write(&list, text).unwrap();
    let dir = common::config_dir(home);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        format!(
            "[threads]\npriorities_path = {:?}\n",
            list.display().to_string()
        ),
    )
    .unwrap();
    list
}

fn start(home: &Path, goal: &str, priority: Option<&str>) -> String {
    let mut cmd = thread(home);
    cmd.args(["start", goal]);
    if let Some(p) = priority {
        cmd.args(["--priority", p]);
    }
    ok(&mut cmd).trim().to_string()
}

fn show_json(home: &Path, id: &str) -> Value {
    serde_json::from_str(&ok(thread(home).args(["show", id, "--json"]))).unwrap()
}

#[test]
fn start_with_a_priority_links_the_thread_to_it() {
    let home = tempfile::tempdir().unwrap();
    with_list(home.path(), LIST);
    let id = start(home.path(), "Port the importer", Some("ship-v2"));
    let t = show_json(home.path(), &id);
    assert_eq!(t["priority"], "ship-v2");
    assert_eq!(t["tags"], serde_json::json!([]), "priority is not a tag");
}

#[test]
fn a_slug_not_in_the_list_is_refused_and_the_list_is_never_written() {
    let home = tempfile::tempdir().unwrap();
    let list = with_list(home.path(), LIST);
    let why =
        err(thread(home.path()).args(["start", "Port the importer", "--priority", "ship-v3"]));
    assert!(why.contains("ship-v3"), "{why}");
    assert!(
        why.contains("ship-v2, hire"),
        "names the known slugs: {why}"
    );
    assert_eq!(std::fs::read_to_string(&list).unwrap(), LIST);
    assert_eq!(
        ok(thread(home.path()).args(["list", "--json"])).trim(),
        "[]"
    );

    // Prose and items without a slug give no slugs.
    for slug in ["not-a-slug", "No"] {
        err(thread(home.path()).args(["start", "Other", "--priority", slug]));
    }
}

#[test]
fn a_priority_needs_a_priorities_list() {
    let home = tempfile::tempdir().unwrap();
    let why =
        err(thread(home.path()).args(["start", "Port the importer", "--priority", "ship-v2"]));
    assert!(why.contains("priorities_path"), "{why}");
}

#[test]
fn set_priority_changes_or_clears_the_link() {
    let home = tempfile::tempdir().unwrap();
    with_list(home.path(), LIST);
    let id = start(home.path(), "Port the importer", Some("ship-v2"));
    ok(thread(home.path()).args(["set", &id, "priority", "hire"]));
    assert_eq!(show_json(home.path(), &id)["priority"], "hire");

    err(thread(home.path()).args(["set", &id, "priority", "gone"]));
    err(thread(home.path()).args(["set", &id, "priority", "hire", "ship-v2"]));
    assert_eq!(show_json(home.path(), &id)["priority"], "hire");

    ok(thread(home.path()).args(["set", &id, "priority"]));
    assert_eq!(show_json(home.path(), &id)["priority"], Value::Null);
}

#[test]
fn list_priority_keeps_the_threads_serving_it() {
    let home = tempfile::tempdir().unwrap();
    with_list(home.path(), LIST);
    let a = start(home.path(), "Port the importer", Some("ship-v2"));
    let b = start(home.path(), "Write the interview loop", Some("hire"));
    let c = start(home.path(), "Tidy the build", None);
    ok(thread(home.path()).args(["set", &c, "tags", "ship-v2"]));

    let ids = |args: &[&str]| -> Vec<String> {
        let v: Value =
            serde_json::from_str(&ok(thread(home.path()).args(["list", "--json"]).args(args)))
                .unwrap();
        v.as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(
        ids(&["--priority", "ship-v2"]),
        std::slice::from_ref(&a),
        "a tag is not a priority"
    );
    assert_eq!(ids(&["--priority", "hire"]), [b]);
    // A slug since dropped from the list still filters.
    with_list(home.path(), "- [ ] {hire} Hire\n");
    assert_eq!(ids(&["--priority", "ship-v2"]), [a]);
}

#[test]
fn show_prints_the_priority_text_or_unknown_priority() {
    let home = tempfile::tempdir().unwrap();
    let list = with_list(home.path(), LIST);
    let id = start(home.path(), "Port the importer", Some("ship-v2"));
    let text = ok(thread(home.path()).args(["show", &id]));
    assert!(
        text.contains("priority: ship-v2 — Ship v2 of the importer\n"),
        "{text}"
    );

    std::fs::write(&list, "- [ ] {hire} Hire\n").unwrap();
    let text = ok(thread(home.path()).args(["show", &id]));
    assert!(
        text.contains("priority: ship-v2 — unknown priority\n"),
        "{text}"
    );

    std::fs::remove_file(&list).unwrap();
    let text = ok(thread(home.path()).args(["show", &id]));
    assert!(
        text.contains("priority: ship-v2 — unknown priority\n"),
        "{text}"
    );
}
