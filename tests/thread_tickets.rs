//! Ticket-board facts (SPEC §10.8), through the `feedr thread` CLI with a
//! seeded facts cache, or a puller run against a fake keychain and `curl`.

mod common;

use assert_cmd::Command;
use common::FakeHerdrBin;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// A Wednesday.
const NOW: &str = "2026-12-09T10:00:00+11:00";

fn thread(home: &Path) -> Command {
    let mut cmd = common::feedr_in(home);
    cmd.env("FEEDR_NOW", NOW)
        .env("CLAUDE_CODE_SESSION_ID", "sess-1")
        .arg("thread");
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

fn start(home: &Path, args: &[&str]) -> String {
    ok(thread(home).arg("start").args(args)).trim().to_string()
}

fn show(home: &Path, id: &str) -> Value {
    serde_json::from_str(&ok(thread(home).args(["show", id, "--json"]))).unwrap()
}

fn threads_dir(home: &Path) -> PathBuf {
    common::config_dir(home).join("threads")
}

fn cache(home: &Path) -> Value {
    serde_json::from_str(
        &std::fs::read_to_string(threads_dir(home).join("facts.cache.json")).unwrap(),
    )
    .unwrap()
}

/// Write the facts cache as the puller would: `entries` by evidence.
fn seed_facts(home: &Path, entries: Value) {
    let dir = threads_dir(home);
    std::fs::create_dir_all(&dir).unwrap();
    let cache = json!({
        "sources": {"tickets": {"fetched_at": "2026-12-09T09:58:00+11:00"}},
        "entries": entries,
    });
    std::fs::write(dir.join("facts.cache.json"), cache.to_string()).unwrap();
}

fn ticket_entry(facts: Value) -> Value {
    json!({"source": "tickets", "fetched_at": "2026-12-09T09:58:00+11:00", "facts": facts})
}

#[test]
fn a_ticket_comment_for_me_forces_waiting_on_me() {
    let home = tempfile::tempdir().unwrap();
    let id = start(home.path(), &["Add retry", "--evidence", "ticket:1200"]);
    seed_facts(
        home.path(),
        json!({"ticket:1200": ticket_entry(json!([
            {"fact": "section", "name": "In review", "done": false},
            {"fact": "comment-for-me", "by": "Ben Lead", "at": "2026-12-09T09:30:00+11:00"},
        ]))}),
    );
    let t = show(home.path(), &id);
    assert_eq!(t["claimed_state"], "agent-working");
    assert_eq!(t["state"], "waiting-on-me");
    assert_eq!(t["reasons"], json!(["ticket-comment"]));
    assert_eq!(t["unverified"], false);
    let text = ok(thread(home.path()).args(["show", &id]));
    assert!(text.contains("forced by: ticket-comment"), "{text}");
    assert!(text.contains("  · ticket:1200 in In review\n"), "{text}");
    assert!(
        text.contains("  ✗ ticket:1200 comment from Ben Lead\n"),
        "{text}"
    );

    // Once I answer, the puller drops the fact and the claim stands.
    seed_facts(
        home.path(),
        json!({"ticket:1200": ticket_entry(json!([
            {"fact": "section", "name": "In review", "done": false},
        ]))}),
    );
    assert_eq!(show(home.path(), &id)["state"], "agent-working");
}

#[test]
fn stale_rule_2_ready_to_close_with_a_card_outside_a_done_section() {
    let home = tempfile::tempdir().unwrap();
    let id = start(
        home.path(),
        &[
            "Ship it",
            "--state",
            "ready-to-close",
            "--evidence",
            "ticket:1200",
        ],
    );
    seed_facts(
        home.path(),
        json!({"ticket:1200": ticket_entry(json!([
            {"fact": "section", "name": "In review", "done": false},
        ]))}),
    );
    let t = show(home.path(), &id);
    assert_eq!(
        t["state"], "ready-to-close",
        "stale never changes the state"
    );
    assert_eq!(
        t["stale"],
        json!([{"rule": "ready-but-unfinished", "why": "says ready, ticket:1200 in In review"}])
    );

    seed_facts(
        home.path(),
        json!({"ticket:1200": ticket_entry(json!([
            {"fact": "section", "name": "Done", "done": true},
        ]))}),
    );
    let t = show(home.path(), &id);
    assert_eq!(t["stale"], json!([]));
    let text = ok(thread(home.path()).args(["show", &id]));
    assert!(text.contains("  ✓ ticket:1200 in Done\n"), "{text}");
}

/// A fake executable in its own dir under `home`.
fn fake(home: &Path, name: &str, replies: &[(&str, Option<&str>)]) -> FakeHerdrBin {
    let dir = home.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    FakeHerdrBin::new(&dir, replies)
}

/// A `gh` whose search finds no PRs and whose lookups find none, so the
/// GitHub pull works.
fn quiet_gh(home: &Path) -> FakeHerdrBin {
    let none = json!({"data": {"search": {"nodes": []}}}).to_string();
    let missing = json!({"data": {}}).to_string();
    fake(
        home,
        "gh",
        &[
            ("'api graphql'*pullRequest*", Some(&missing)),
            ("'api graphql'*search*", Some(&none)),
        ],
    )
}

fn write_config(home: &Path, toml: &str) {
    let cfg = common::config_dir(home);
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("config.toml"), toml).unwrap();
}

#[test]
fn without_a_token_ticket_evidence_is_unverified_and_nothing_fails() {
    let home = tempfile::tempdir().unwrap();
    let only = start(home.path(), &["Card only", "--evidence", "ticket:1200"]);
    let both = start(
        home.path(),
        &[
            "Card and PR",
            "--evidence",
            "ticket:1300",
            "--evidence",
            "pr:acme/widgets#4",
        ],
    );
    let gh = quiet_gh(home.path());
    let curl = fake(home.path(), "curl", &[]);

    // No [threads.tickets] at all.
    ok(thread(home.path())
        .env("FEEDR_GH_BIN", &gh.path)
        .env("FEEDR_CURL_BIN", &curl.path)
        .args(["puller", "--once"]));
    let c = cache(home.path());
    assert_eq!(
        c["sources"]["tickets"],
        json!({"unverified": "no ticket-board config"})
    );
    let t = show(home.path(), &only);
    assert_eq!(t["unverified"], true, "nothing checks a card-only thread");
    assert_eq!(t["state"], "agent-working");
    let text = ok(thread(home.path()).args(["show", &only]));
    assert!(
        text.contains("unverified: nothing can check its evidence\n"),
        "{text}"
    );
    assert!(
        text.contains("  · ticket:1200 unverified: no ticket-board config\n"),
        "{text}"
    );
    assert_eq!(
        show(home.path(), &both)["unverified"],
        false,
        "the PR checks it"
    );

    // Configured, but the keychain has no token (the fake `security` fails).
    write_config(
        home.path(),
        "[threads.tickets]\napi = \"https://board.example.com/api/1.0\"\n\
         token_service = \"board-token\"\ntoken_account = \"me\"\n",
    );
    let security = fake(home.path(), "security", &[("*", None)]);
    ok(thread(home.path())
        .env("FEEDR_GH_BIN", &gh.path)
        .env("FEEDR_CURL_BIN", &curl.path)
        .env("FEEDR_SECURITY_BIN", &security.path)
        .args(["puller", "--once"]));
    assert_eq!(
        security.calls(),
        ["find-generic-password -a me -s board-token -w"]
    );
    assert_eq!(
        cache(home.path())["sources"]["tickets"],
        json!({"unverified": "no token in the keychain"})
    );
    assert!(
        curl.calls().is_empty(),
        "nothing is fetched without a token"
    );
    assert_eq!(show(home.path(), &only)["unverified"], true);
}

/// A fake `curl` that logs its argv and its stdin (where the token goes),
/// and answers by URL: `replies` are (case pattern, JSON) pairs, each
/// followed by the HTTP status line `curl -w` adds.
fn fake_curl(home: &Path, replies: &[(&str, Value)]) -> (PathBuf, PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let dir = home.join("curl");
    std::fs::create_dir_all(&dir).unwrap();
    let (argv, stdin) = (dir.join("argv.log"), dir.join("stdin.log"));
    let mut arms = String::new();
    for (i, (pattern, reply)) in replies.iter().enumerate() {
        let file = dir.join(format!("reply-{i}"));
        std::fs::write(&file, reply.to_string()).unwrap();
        arms.push_str(&format!("  {pattern}) cat '{}' ;;\n", file.display()));
    }
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncat >> '{}'\ncase \"$*\" in\n{arms}  *) echo 'not json' ;;\nesac\nprintf '\\n200\\n'\n",
        argv.display(),
        stdin.display()
    );
    let path = dir.join("curl");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    (path, argv, stdin)
}

#[test]
fn the_puller_reads_each_card_with_the_keychain_token() {
    let home = tempfile::tempdir().unwrap();
    write_config(
        home.path(),
        "[threads.tickets]\napi = \"https://board.example.com/api/1.0/\"\n\
         project = \"900\"\ndone_sections = [\"Done\"]\nme = \"42\"\n\
         token_service = \"board-token\"\ntoken_account = \"me\"\n",
    );
    let id = start(home.path(), &["Add retry", "--evidence", "ticket:1200"]);
    let task = json!({"data": {
        "name": "Add a retry", "permalink_url": "https://board.example.com/0/900/1200",
        "completed": false, "modified_at": "2026-12-08T23:00:00.000Z",
        "memberships": [{"project": {"gid": "900"}, "section": {"gid": "903", "name": "In review"}}],
    }});
    let stories = json!({"data": [
        {"resource_subtype": "comment_added", "created_at": "2026-12-08T22:30:00.000Z",
         "created_by": {"gid": "78", "name": "Ben Lead"}},
    ]});
    let (curl, argv, stdin) = fake_curl(
        home.path(),
        &[
            ("*/tasks/1200/stories\\?*", stories),
            ("*/tasks/1200\\?*", task),
        ],
    );
    let security = fake(
        home.path(),
        "security",
        &[("*board-token*", Some("s3cret-token\n"))],
    );
    ok(thread(home.path())
        .env("FEEDR_GH_BIN", &quiet_gh(home.path()).path)
        .env("FEEDR_CURL_BIN", &curl)
        .env("FEEDR_SECURITY_BIN", &security.path)
        .args(["puller", "--once"]));

    let calls = std::fs::read_to_string(&argv).unwrap();
    assert!(
        !calls.contains("s3cret"),
        "the token is never on argv: {calls}"
    );
    let urls: Vec<&str> = calls
        .lines()
        .map(|l| l.rsplit(' ').next().unwrap())
        .collect();
    assert_eq!(urls.len(), 2, "{calls}");
    assert!(urls[0].starts_with("https://board.example.com/api/1.0/tasks/1200?opt_fields="));
    assert!(urls[1].starts_with("https://board.example.com/api/1.0/tasks/1200/stories?"));
    assert_eq!(
        std::fs::read_to_string(&stdin).unwrap(),
        "header = \"Authorization: Bearer s3cret-token\"\n".repeat(2)
    );

    let c = cache(home.path());
    assert_eq!(c["sources"]["tickets"], json!({"fetched_at": NOW}));
    let t = show(home.path(), &id);
    assert_eq!(t["state"], "waiting-on-me");
    assert_eq!(t["reasons"], json!(["ticket-comment"]));
    assert_eq!(t["facts"]["ticket:1200"]["title"], "Add a retry");
    assert_eq!(
        t["facts"]["ticket:1200"]["facts"][0],
        json!({"fact": "section", "name": "In review", "done": false})
    );
}

#[test]
fn a_card_the_board_refuses_is_recorded_and_the_rest_are_kept() {
    let home = tempfile::tempdir().unwrap();
    write_config(
        home.path(),
        "[threads.tickets]\napi = \"https://board.example.com/api/1.0\"\n\
         token_service = \"board-token\"\ntoken_account = \"me\"\n",
    );
    start(home.path(), &["Good card", "--evidence", "ticket:1200"]);
    start(home.path(), &["Gone card", "--evidence", "ticket:1299"]);
    let task = json!({"data": {"name": "A card", "memberships": []}});
    let err = json!({"errors": [{"message": "Not a recognized ID: 1299"}]});
    let (curl, _, _) = fake_curl(
        home.path(),
        &[
            ("*/tasks/1200/stories\\?*", json!({"data": []})),
            ("*/tasks/1200\\?*", task),
            ("*/tasks/1299*", err),
        ],
    );
    let security = fake(home.path(), "security", &[("*", Some("tok\n"))]);
    let out = thread(home.path())
        .env("FEEDR_GH_BIN", &quiet_gh(home.path()).path)
        .env("FEEDR_CURL_BIN", &curl)
        .env("FEEDR_SECURITY_BIN", &security.path)
        .args(["puller", "--once"])
        .output()
        .unwrap();
    assert!(out.status.success(), "a ticket error doesn't fail the pull");
    assert!(String::from_utf8_lossy(&out.stderr).contains("Not a recognized ID: 1299"));
    let c = cache(home.path());
    assert!(c["entries"]["ticket:1200"].is_object());
    assert!(c["entries"]["ticket:1299"].is_null());
    assert_eq!(c["sources"]["tickets"]["fetched_at"], NOW);
    assert!(c["sources"]["tickets"]["error"]
        .as_str()
        .unwrap()
        .contains("ticket 1299: Not a recognized ID: 1299"));
}

/// `thread pull` re-pulls a thread's cards too (SPEC §10.3).
#[test]
fn pull_re_pulls_the_threads_cards() {
    let home = tempfile::tempdir().unwrap();
    write_config(
        home.path(),
        "[threads.tickets]\napi = \"https://board.example.com/api/1.0\"\n\
         project = \"900\"\ntoken_service = \"board-token\"\ntoken_account = \"me\"\n",
    );
    let id = start(home.path(), &["Add retry", "--evidence", "ticket:1200"]);
    let task = json!({"data": {
        "name": "Add a retry", "completed": false,
        "memberships": [{"project": {"gid": "900"}, "section": {"gid": "903", "name": "In review"}}],
    }});
    let (curl, argv, _) = fake_curl(
        home.path(),
        &[
            ("*/tasks/1200/stories\\?*", json!({"data": []})),
            ("*/tasks/1200\\?*", task),
        ],
    );
    let security = fake(
        home.path(),
        "security",
        &[("*board-token*", Some("s3cret-token\n"))],
    );
    let out = ok(thread(home.path())
        .env("FEEDR_CURL_BIN", &curl)
        .env("FEEDR_SECURITY_BIN", &security.path)
        .args(["pull", &id]));
    assert_eq!(out, "add-retry: pulled 1 ticket\n");
    assert_eq!(std::fs::read_to_string(&argv).unwrap().lines().count(), 2);
    let text = ok(thread(home.path()).args(["show", &id]));
    assert!(text.contains("  · ticket:1200 in In review\n"), "{text}");
}
