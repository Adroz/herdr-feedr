//! The plugin's shell wrappers (scripts/*.sh), each run against a fake
//! `herdr` that records argv, with the real `feedr` binary behind them.

mod common;

use assert_cmd::Command;
use common::{FakeHerdrBin, FakeHerdrSocket};
use predicates::str::contains;
use std::path::Path;

/// `herdr pane list` output, keys sorted the way herdr prints them.
fn pane_list(panes: &[(&str, &str, &str, bool)]) -> String {
    let entries: Vec<String> = panes
        .iter()
        .map(|(pane, tab, title, focused)| {
            format!(
                r#"{{"focused":{focused},"pane_id":"{pane}","tab_id":"{tab}","terminal_title_stripped":"{title}","workspace_id":"{}"}}"#,
                pane.split(':').next().unwrap()
            )
        })
        .collect();
    format!(r#"{{"result":{{"panes":[{}]}}}}"#, entries.join(","))
}

const OPENED: &str = r#"{"result":{"plugin_pane":{"pane":{"pane_id":"w1:p10"}}}}"#;

fn write_config(home: &Path, toml: &str) {
    let dir = common::config_dir(home);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), toml).unwrap();
}

/// `bash scripts/<name>` in a hermetic env wired to the fakes.
fn script(name: &str, home: &Path, herdr: &FakeHerdrBin, socket: &FakeHerdrSocket) -> Command {
    let mut cmd = Command::new("bash");
    common::hermetic(&mut cmd, home);
    cmd.arg(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("scripts")
            .join(name),
    )
    .env("HERDR_BIN_PATH", &herdr.path)
    .env("HERDR_SOCKET_PATH", &socket.path)
    .env("FEEDR_BIN_PATH", assert_cmd::cargo::cargo_bin("feedr"));
    cmd
}

#[test]
fn open_feedr_docks_through_feedr_on_the_configured_side_and_width() {
    let home = tempfile::tempdir().unwrap();
    write_config(home.path(), "[sidebar]\nside = \"right\"\nwidth = 0.25\n");
    let list = pane_list(&[
        ("w1:p2", "w1:t1", "zsh", false),
        ("w1:p1", "w1:t1", "vim", true),
    ]);
    let herdr = FakeHerdrBin::new(
        home.path(),
        &[
            ("'pane list'*", Some(&list)),
            ("'plugin pane open'*", Some(OPENED)),
        ],
    );
    let socket = FakeHerdrSocket::start();

    script("open-feedr.sh", home.path(), &herdr, &socket)
        .assert()
        .success();

    assert_eq!(
        herdr.calls(),
        [
            "pane list",
            "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
             --placement split --direction right --target-pane w1:p1",
            "pane resize --direction right --amount 0.25 --pane w1:p10",
            "pane layout --pane w1:p10",
        ]
    );
}

#[test]
fn open_feedr_focuses_the_sidebar_already_in_the_focused_tab() {
    let home = tempfile::tempdir().unwrap();
    let list = pane_list(&[
        ("w1:p8", "w1:t5", "feedr-sidebar", false),
        ("w1:p1", "w1:t1", "vim", true),
        ("w1:p3", "w1:t1", "feedr-sidebar", false),
    ]);
    let herdr = FakeHerdrBin::new(home.path(), &[("'pane list'*", Some(&list))]);
    let socket = FakeHerdrSocket::start();

    script("open-feedr.sh", home.path(), &herdr, &socket)
        .assert()
        .success();

    assert_eq!(herdr.calls(), ["pane list"], "nothing new opened");
    assert_eq!(socket.requests(), [r#"pane.focus {"pane_id":"w1:p3"}"#]);
}

/// A sidebar is per tab: one open in another tab is neither focused (that
/// would switch the visible tab) nor moved; the focused tab gets its own.
#[test]
fn open_feedr_docks_into_the_focused_tab_when_only_another_tab_has_a_sidebar() {
    let home = tempfile::tempdir().unwrap();
    write_config(home.path(), "[sidebar]\nside = \"right\"\n");
    let list = pane_list(&[
        ("w1:p8", "w1:t5", "feedr-sidebar", false),
        ("w2:p3", "w2:t4", "feedr-sidebar", false),
        ("w1:p1", "w1:t1", "vim", true),
    ]);
    let herdr = FakeHerdrBin::new(
        home.path(),
        &[
            ("'pane list'*", Some(&list)),
            ("'plugin pane open'*", Some(OPENED)),
        ],
    );
    let socket = FakeHerdrSocket::start();

    script("open-feedr.sh", home.path(), &herdr, &socket)
        .assert()
        .success();

    assert_eq!(
        herdr.calls(),
        [
            "pane list",
            "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
             --placement split --direction right --target-pane w1:p1",
            "pane resize --direction right --amount 0.18 --pane w1:p10",
            "pane layout --pane w1:p10",
        ]
    );
    assert!(
        socket.requests().is_empty(),
        "no other tab's sidebar focused"
    );
}

#[test]
fn toggle_feedr_closes_the_sidebar_in_the_focused_tab() {
    let home = tempfile::tempdir().unwrap();
    let list = pane_list(&[
        ("w1:p8", "w1:t5", "feedr-sidebar", false),
        ("w1:p1", "w1:t1", "vim", true),
        ("w1:p3", "w1:t1", "feedr-sidebar", false),
    ]);
    let herdr = FakeHerdrBin::new(home.path(), &[("'pane list'*", Some(&list))]);
    let socket = FakeHerdrSocket::start();

    script("toggle-feedr.sh", home.path(), &herdr, &socket)
        .assert()
        .success();

    assert_eq!(herdr.calls(), ["pane list", "plugin pane close w1:p3"]);
}

#[test]
fn toggle_feedr_opens_a_sidebar_in_the_focused_tab_when_only_another_tab_has_one() {
    let home = tempfile::tempdir().unwrap();
    write_config(home.path(), "[sidebar]\nside = \"right\"\n");
    let list = pane_list(&[
        ("w1:p8", "w1:t5", "feedr-sidebar", false),
        ("w1:p1", "w1:t1", "vim", true),
    ]);
    let herdr = FakeHerdrBin::new(
        home.path(),
        &[
            ("'pane list'*", Some(&list)),
            ("'plugin pane open'*", Some(OPENED)),
        ],
    );
    let socket = FakeHerdrSocket::start();

    script("toggle-feedr.sh", home.path(), &herdr, &socket)
        .assert()
        .success();

    assert_eq!(
        herdr.calls(),
        [
            "pane list",
            "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
             --placement split --direction right --target-pane w1:p1",
            "pane resize --direction right --amount 0.18 --pane w1:p10",
            "pane layout --pane w1:p10",
        ]
    );
}

#[test]
fn toggle_feedr_opens_a_docked_sidebar_when_none_is_open() {
    let home = tempfile::tempdir().unwrap();
    let list = pane_list(&[("w1:p1", "w1:t1", "vim", true)]);
    let herdr = FakeHerdrBin::new(
        home.path(),
        &[
            ("'pane list'*", Some(&list)),
            ("'plugin pane open'*", Some(OPENED)),
            ("'pane neighbor'*", None), // already at the left edge
        ],
    );
    let socket = FakeHerdrSocket::start();

    script("toggle-feedr.sh", home.path(), &herdr, &socket)
        .assert()
        .success();

    assert_eq!(
        herdr.calls(),
        [
            "pane list",
            "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
             --placement split --direction right --target-pane w1:p1",
            "pane neighbor --direction left --pane w1:p10",
            "pane resize --direction left --amount 0.18 --pane w1:p10",
            "pane layout --pane w1:p10",
        ]
    );
}

/// The hook reads the new tab from HERDR_TAB_ID, docks into it without
/// focus, and hands focus back to the pane the user was in.
#[test]
fn on_tab_created_docks_into_the_new_tab_and_restores_focus() {
    let home = tempfile::tempdir().unwrap();
    write_config(home.path(), "[sidebar]\nauto_dock = true\n");
    let list = pane_list(&[
        ("w1:p1", "w1:t1", "vim", true),
        ("w1:p9", "w1:t9", "zsh", false),
    ]);
    let herdr = FakeHerdrBin::new(
        home.path(),
        &[
            ("'pane list'*", Some(&list)),
            ("'plugin pane open'*", Some(OPENED)),
            ("'pane neighbor'*", None),
        ],
    );
    let socket = FakeHerdrSocket::start();

    script("on-tab-created.sh", home.path(), &herdr, &socket)
        .env("HERDR_TAB_ID", "w1:t9")
        .assert()
        .success()
        .stdout(contains("auto-docked"));

    assert_eq!(
        herdr.calls(),
        [
            "pane list",
            "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
             --placement split --direction right --target-pane w1:p9 --no-focus",
            "pane neighbor --direction left --pane w1:p10",
            "pane resize --direction left --amount 0.18 --pane w1:p10",
            "pane layout --pane w1:p10",
        ]
    );
    assert_eq!(socket.requests(), [r#"pane.focus {"pane_id":"w1:p1"}"#]);
}

#[test]
fn on_tab_created_falls_back_to_the_event_json_for_the_tab_id() {
    let home = tempfile::tempdir().unwrap();
    write_config(home.path(), "[sidebar]\nauto_dock = true\n");
    let list = pane_list(&[("w1:p9", "w1:t9", "feedr-sidebar", true)]);
    let herdr = FakeHerdrBin::new(home.path(), &[("'pane list'*", Some(&list))]);
    let socket = FakeHerdrSocket::start();

    script("on-tab-created.sh", home.path(), &herdr, &socket)
        .env(
            "HERDR_PLUGIN_EVENT_JSON",
            r#"{"event":"tab_created","data":{"tab_id":"w1:t9"}}"#,
        )
        .assert()
        .success()
        .stdout(contains("tab w1:t9 already has sidebar pane w1:p9"));

    assert_eq!(herdr.calls(), ["pane list"]);
}

/// In place: split a fresh sidebar off the old one, close the old, fit the
/// new one, then put each workspace's active tab back.
#[test]
fn reload_feedr_replaces_each_sidebar_in_place() {
    let home = tempfile::tempdir().unwrap();
    let list = pane_list(&[
        ("w1:p1", "w1:t1", "vim", true),
        ("w1:p3", "w1:t1", "feedr-sidebar", false),
    ]);
    let workspaces = r#"{"result":{"workspaces":[{"active_tab_id":"w1:t1","focused":true,"workspace_id":"w1"}]}}"#;
    let herdr = FakeHerdrBin::new(
        home.path(),
        &[
            ("'pane list'*", Some(&list)),
            ("'workspace list'*", Some(workspaces)),
            ("'plugin pane open'*", Some(OPENED)),
        ],
    );
    let socket = FakeHerdrSocket::start();

    script("reload-feedr.sh", home.path(), &herdr, &socket)
        .arg("--no-build")
        .assert()
        .success()
        .stdout(contains("ok     w1:t1: replaced w1:p3 with w1:p10"));

    assert_eq!(
        herdr.calls(),
        [
            "pane list",
            "workspace list",
            "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
             --placement split --direction right --target-pane w1:p3 --no-focus",
            "pane close w1:p3",
            "pane layout --pane w1:p10", // feedr fit-sidebar
            "tab focus w1:t1",
        ]
    );
}

/// Run on-startup.sh against a fake feedr with the revive lock at `lock`,
/// and return the feedr calls, sorted, once `want` have arrived (or 5 s).
fn on_startup_calls(home: &Path, lock: &Path, want: usize) -> Vec<String> {
    let herdr = FakeHerdrBin::new(home, &[]);
    let socket = FakeHerdrSocket::start();
    let bin_dir = home.join("feedr-bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let feedr = FakeHerdrBin::new(&bin_dir, &[]);

    script("on-startup.sh", home, &herdr, &socket)
        .env("FEEDR_BIN_PATH", &feedr.path)
        .env("FEEDR_REVIVE_LOCK", lock)
        .assert()
        .success();

    // The puller is backgrounded, so it may log after the script exits.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while feedr.calls().len() < want && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    feedr.calls()
}

#[test]
fn on_startup_starts_the_puller_in_the_background_then_revives_sidebars() {
    let home = tempfile::tempdir().unwrap();
    let lock = home.path().join("revive.lock");
    let mut calls = on_startup_calls(home.path(), &lock, 3);
    // The puller is backgrounded, so it can land anywhere; the rest run in
    // order: the overseer is ensured once restored panes are relaunched, so
    // a restored overseer shell counts as present.
    let foreground: Vec<&String> = calls.iter().filter(|c| *c != "thread puller").collect();
    assert_eq!(
        foreground,
        ["revive-sidebars --wait 300", "thread overseer ensure"]
    );
    calls.sort();
    assert_eq!(
        calls,
        [
            "revive-sidebars --wait 300",
            "thread overseer ensure",
            "thread puller"
        ]
    );
    assert!(!lock.exists(), "the lock is released when the script exits");
}

#[test]
fn on_startup_starts_the_puller_even_when_another_run_holds_the_revive_lock() {
    let home = tempfile::tempdir().unwrap();
    let lock = home.path().join("revive.lock");
    std::fs::create_dir_all(&lock).unwrap();
    // This test process is alive, so the lock is held.
    std::fs::write(lock.join("pid"), std::process::id().to_string()).unwrap();
    // revive-sidebars runs in the foreground, so had it run it would be
    // logged before the script exits.
    let calls = on_startup_calls(home.path(), &lock, 1);
    assert_eq!(calls, ["thread puller"]);
}
