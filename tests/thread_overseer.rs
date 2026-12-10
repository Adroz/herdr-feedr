//! `feedr thread overseer ensure`: the managed overseer pane (SPEC §10.10),
//! against a fake `herdr` that records argv.

mod common;

use common::{FakeHerdrBin, FakeHerdrSocket};
use predicates::str::contains;
use std::path::Path;

fn write_config(home: &Path, toml: &str) {
    let dir = common::config_dir(home);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), toml).unwrap();
}

const NO_OVERSEER: &str =
    r#"{"result":{"panes":[{"pane_id":"w1:p1","label":null,"focused":true}]}}"#;
const CREATED: &str =
    r#"{"result":{"root_pane":{"pane_id":"w1:p5","tab_id":"w1:t3"},"type":"tab_created"}}"#;

/// `feedr thread overseer ensure` wired to the fakes, with `threads_dir`
/// as the threads dir.
fn ensure(home: &Path, herdr: &FakeHerdrBin, threads_dir: &Path) -> assert_cmd::assert::Assert {
    let socket = FakeHerdrSocket::start();
    common::feedr_in(home)
        .env("HERDR_BIN_PATH", &herdr.path)
        .env("HERDR_SOCKET_PATH", &socket.path)
        .env("FEEDR_THREADS_DIR", threads_dir)
        .args(["thread", "overseer", "ensure", "--wait", "0"])
        .assert()
}

#[test]
fn ensure_does_nothing_while_the_overseer_is_off() {
    let home = tempfile::tempdir().unwrap();
    let herdr = FakeHerdrBin::new(home.path(), &[]);
    ensure(home.path(), &herdr, home.path())
        .success()
        .stdout(contains("overseer is off"));
    assert!(herdr.calls().is_empty());
}

#[test]
fn ensure_opens_the_overseer_in_the_threads_dir_then_launches_it() {
    let home = tempfile::tempdir().unwrap();
    write_config(home.path(), "[threads]\noverseer = true\n");
    let threads = home.path().join("threads");
    std::fs::create_dir_all(&threads).unwrap();
    let herdr = FakeHerdrBin::new(
        home.path(),
        &[
            ("'pane list'*", Some(NO_OVERSEER)),
            ("'tab create'*", Some(CREATED)),
        ],
    );
    ensure(home.path(), &herdr, &threads)
        .success()
        .stdout(contains("opened overseer pane w1:p5 in a new tab"));
    assert_eq!(
        herdr.calls(),
        [
            "pane list".to_string(),
            format!(
                "tab create --no-focus --label feedr overseer --cwd {}",
                threads.display()
            ),
            "pane rename w1:p5 feedr overseer".to_string(),
            // The revive pass that types the launch line once the shell is idle.
            "pane list".to_string(),
        ]
    );
}

#[test]
fn ensure_opens_the_overseer_in_home_when_the_threads_dir_is_missing() {
    let home = tempfile::tempdir().unwrap();
    write_config(home.path(), "[threads]\noverseer = true\n");
    let herdr = FakeHerdrBin::new(
        home.path(),
        &[
            ("'pane list'*", Some(NO_OVERSEER)),
            ("'tab create'*", Some(CREATED)),
        ],
    );
    ensure(home.path(), &herdr, &home.path().join("no-such-dir")).success();
    assert!(herdr.calls().contains(&format!(
        "tab create --no-focus --label feedr overseer --cwd {}",
        home.path().display()
    )));
}

#[test]
fn ensure_leaves_a_present_overseer_alone() {
    let home = tempfile::tempdir().unwrap();
    write_config(home.path(), "[threads]\noverseer = true\n");
    let list = r#"{"result":{"panes":[{"pane_id":"w1:p1"},{"pane_id":"w2:p4","label":"feedr overseer","agent":"claude"}]}}"#;
    let herdr = FakeHerdrBin::new(home.path(), &[("'pane list'*", Some(list))]);
    ensure(home.path(), &herdr, home.path())
        .success()
        .stdout(contains("overseer present in w2:p4"));
    assert_eq!(herdr.calls(), ["pane list"]);
}

#[test]
fn reload_refreshes_the_skills_then_prompts_the_live_overseer() {
    let home = tempfile::tempdir().unwrap();
    let list =
        r#"{"result":{"panes":[{"pane_id":"w2:p4","label":"feedr overseer","agent":"claude"}]}}"#;
    let herdr = FakeHerdrBin::new(home.path(), &[("'pane list'*", Some(list))]);
    common::feedr_in(home.path())
        .env("HERDR_BIN_PATH", &herdr.path)
        .args(["thread", "overseer", "reload", "--timeout", "5000"])
        .assert()
        .success()
        .stdout(contains("reloaded overseer in pane w2:p4"));
    let skill = home.path().join(".agents/skills/feedr-overseer/SKILL.md");
    assert!(skill.is_file(), "the overseer skill is installed");
    let calls = herdr.calls();
    assert_eq!(calls[0], "pane list");
    assert!(
        calls[1].starts_with("agent prompt w2:p4 ")
            && calls[1].contains("feedr-overseer/SKILL.md")
            && calls[1].ends_with(" --wait --timeout 5000"),
        "{calls:?}"
    );
}

#[test]
fn reload_fails_when_herdr_refuses_the_prompt() {
    let home = tempfile::tempdir().unwrap();
    let list =
        r#"{"result":{"panes":[{"pane_id":"w2:p4","label":"feedr overseer","agent":"claude"}]}}"#;
    let herdr = FakeHerdrBin::new(
        home.path(),
        &[("'pane list'*", Some(list)), ("'agent prompt'*", None)],
    );
    common::feedr_in(home.path())
        .env("HERDR_BIN_PATH", &herdr.path)
        .args(["thread", "overseer", "reload"])
        .assert()
        .failure()
        .stderr(contains("overseer pane w2:p4 did not take the reload"));
}

#[test]
fn reload_without_an_overseer_says_to_run_ensure() {
    let home = tempfile::tempdir().unwrap();
    let herdr = FakeHerdrBin::new(home.path(), &[("'pane list'*", Some(NO_OVERSEER))]);
    common::feedr_in(home.path())
        .env("HERDR_BIN_PATH", &herdr.path)
        .args(["thread", "overseer", "reload"])
        .assert()
        .failure()
        .stderr(contains("run `feedr thread overseer ensure`"));
    assert_eq!(herdr.calls(), ["pane list"]);
}
