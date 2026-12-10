//! Skill ↔ CLI consistency (SPEC §5).
//!
//! herdr-file-viewer shipped a skill that told agents to pass a flag its
//! launcher never passed (#139). The skill is the only place an agent learns
//! this CLI's contract, so the two are tested against each other in both
//! directions: nothing documented may fail to parse, and nothing parseable may
//! go undocumented.

mod common;

const SKILL: &str = include_str!("../skills/herdr-feedr/SKILL.md");
const OVERSEER: &str = include_str!("../skills/feedr-overseer/SKILL.md");

/// Split a documented command line the way a shell would: honour double quotes,
/// drop a trailing `# comment`.
fn shell_split(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => in_quotes = !in_quotes,
            '#' if !in_quotes => break,
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
        let _ = chars.peek();
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

/// Every `feedr ...` line the skill tells an agent to run.
fn documented_invocations() -> Vec<Vec<String>> {
    invocations_in(SKILL)
}

fn invocations_in(skill: &str) -> Vec<Vec<String>> {
    skill
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("feedr "))
        .map(shell_split)
        .map(|args| args[1..].to_vec())
        .collect()
}

/// Clap's own complaints about a command line it can't parse.
const PARSE_ERRORS: [&str; 5] = [
    "unrecognized subcommand",
    "unexpected argument",
    "invalid value",
    "required arguments were not provided",
    "unexpected value",
];

#[test]
fn every_command_the_skill_documents_parses() {
    let invocations = documented_invocations();
    assert!(
        invocations.len() >= 8,
        "expected the skill to document the CLI; found {} lines",
        invocations.len()
    );
    let dir = tempfile::tempdir().unwrap();
    let feed = dir.path().join("feed.md");
    std::fs::write(&feed, "# Feed\n\n- [ ] Fix auth redirect loop\n").unwrap();

    for args in invocations {
        // The command may legitimately fail (no identity to resolve, say);
        // only a *parse* failure means the skill and the CLI disagree.
        let out = common::feedr_in(dir.path())
            .arg("--file")
            .arg(&feed)
            .args(&args)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        for complaint in PARSE_ERRORS {
            assert!(
                !stderr.contains(complaint),
                "skill documents `feedr {}`, which the CLI rejects: {stderr}",
                args.join(" ")
            );
        }
    }
}

#[test]
fn every_subcommand_is_documented_in_the_skill() {
    let home = tempfile::tempdir().unwrap();
    let help = common::feedr_in(home.path())
        .arg("--help")
        .output()
        .unwrap();
    let help = String::from_utf8_lossy(&help.stdout);
    let commands: Vec<String> = help
        .lines()
        .skip_while(|l| !l.starts_with("Commands:"))
        .skip(1)
        .take_while(|l| l.starts_with("  ") && !l.trim().is_empty())
        .filter_map(|l| l.split_whitespace().next().map(str::to_string))
        .filter(|c| c != "help")
        .collect();
    assert!(!commands.is_empty(), "could not read the command list");

    for command in commands {
        assert!(
            SKILL.contains(&format!("feedr {command}")),
            "`feedr {command}` exists but the skill never mentions it — an agent \
             can't be expected to know about a command that isn't written down"
        );
    }
}

#[test]
fn the_skill_stamp_matches_the_crate_and_the_plugin_manifest() {
    let crate_version = env!("CARGO_PKG_VERSION");

    let stamped = SKILL
        .split_once("Skill version ")
        .map(|(_, rest)| {
            rest.chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect::<String>()
        })
        .expect("the skill must carry a version stamp");
    assert_eq!(stamped, crate_version, "skill stamp vs Cargo.toml");

    let manifest =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/herdr-plugin.toml"))
            .expect("herdr-plugin.toml");
    let manifest_version = manifest
        .lines()
        .find_map(|l| l.strip_prefix("version = "))
        .map(|v| v.trim().trim_matches('"').to_string())
        .expect("herdr-plugin.toml must declare a version");
    assert_eq!(
        manifest_version, crate_version,
        "herdr-plugin.toml vs Cargo.toml"
    );
}

#[test]
fn the_skill_names_the_today_flag_the_cli_prints() {
    let dir = tempfile::tempdir().unwrap();
    let feed = dir.path().join("feed.md");
    std::fs::write(&feed, "# Feed\n\n- [ ] Fix auth @today\n").unwrap();
    let out = common::feedr_in(dir.path())
        .arg("--file")
        .arg(&feed)
        .arg("list")
        .output()
        .unwrap();
    let line = String::from_utf8(out.stdout).unwrap();
    let flag = line
        .trim_end()
        .strip_prefix("[ ] Fix auth  ")
        .unwrap_or_else(|| panic!("unexpected list line {line:?}"));
    assert!(
        SKILL.contains(&format!("`{flag}`")),
        "`feedr list` flags Today items with `{flag}`, but the skill never says so — \
         an agent can't prefer what it can't recognise"
    );
}

#[test]
fn every_command_the_overseer_skill_documents_parses() {
    let invocations = invocations_in(OVERSEER);
    for verb in ["watch", "list", "show", "gate", "done"] {
        assert!(
            invocations
                .iter()
                .any(|a| a.get(1).map(String::as_str) == Some(verb)),
            "the overseer skill never runs `feedr thread {verb}`"
        );
    }
    let home = tempfile::tempdir().unwrap();
    for args in invocations {
        // `watch` runs until killed, so each command gets a few seconds: a
        // parse failure exits at once.
        let mut cmd = std::process::Command::new(assert_cmd::cargo::cargo_bin("feedr"));
        common::hermetic_std(&mut cmd, home.path());
        let mut child = cmd
            .args(&args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = child.kill();
        let out = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        for complaint in PARSE_ERRORS {
            assert!(
                !stderr.contains(complaint),
                "the overseer skill documents `feedr {}`, which the CLI rejects: {stderr}",
                args.join(" ")
            );
        }
    }
}

#[test]
fn the_overseer_skill_carries_the_crate_version_stamp() {
    assert!(
        OVERSEER.contains(&format!("Skill version {} ", env!("CARGO_PKG_VERSION"))),
        "the overseer skill's stamp must match Cargo.toml"
    );
}

#[test]
fn the_overseer_skill_never_asks_an_agent_for_its_status() {
    for line in OVERSEER
        .lines()
        .filter(|l| l.contains("herdr agent prompt"))
    {
        let lower = line.to_lowercase();
        assert!(
            !lower.contains("status"),
            "the overseer prompts an agent about its status: {line}"
        );
    }
}

#[test]
fn the_overseer_verify_falls_back_to_run_not_a_no_recipe_pass() {
    assert!(
        !OVERSEER.contains("no recipe"),
        "a /verify with no recipe must not pass: fall back to the `run` skill, else block"
    );
    assert!(
        OVERSEER.contains("`run` skill"),
        "the overseer's verify step must name Claude Code's `run` skill as its fallback"
    );
}

/// The overseer skill's `## Close` section, up to the next `## `.
fn overseer_close() -> &'static str {
    let start = OVERSEER
        .find("\n## Close")
        .expect("the overseer skill has a Close section");
    let rest = &OVERSEER[start + 1..];
    // Search past this section's own `## ` for the next one.
    let after_heading = "## ".len();
    let end = rest[after_heading..]
        .find("\n## ")
        .map_or(rest.len(), |i| i + after_heading);
    &rest[..end]
}

/// The first line of `close` that runs a command starting with `needle`
/// and not containing `unless`, by its line number.
fn first_command(close: &str, needle: &str, unless: Option<&str>) -> usize {
    close
        .lines()
        .map(str::trim)
        .position(|l| l.starts_with(needle) && unless.is_none_or(|u| !l.contains(u)))
        .unwrap_or_else(|| panic!("Close never runs `{needle}`"))
}

/// The gate trial closed an agent's pane on a confirm that `done` then
/// refused. Close checks `done` before the retro, and closes the pane only
/// after `done` succeeded.
#[test]
fn the_overseer_close_checks_done_before_retro_and_runs_done_before_closing_the_pane() {
    let close = overseer_close();
    let dry_run = first_command(close, "feedr thread done --dry-run", None);
    let retro = first_command(close, "herdr agent prompt", None);
    let done = first_command(close, "feedr thread done ", Some("--dry-run"));
    let pane_close = first_command(close, "herdr pane close", None);
    assert!(
        dry_run < retro,
        "Close must run `feedr thread done --dry-run` before /retro"
    );
    assert!(
        retro < done && done < pane_close,
        "Close must run /retro, then `feedr thread done`, then `herdr pane close`"
    );
}

/// Confirming for the human makes the watch emit that `confirm` too: Close
/// must not run a second time on the overseer's own confirm.
#[test]
fn the_overseer_close_ignores_a_confirm_by_its_own_session() {
    let close = overseer_close();
    assert!(
        close.contains("Ignore a `confirm` event whose `by` is your own session"),
        "Close must say to ignore a confirm the overseer made itself"
    );
}

/// The pane id in the confirm event can be half an hour old by the close.
#[test]
fn the_overseer_close_looks_the_pane_up_again_before_closing_it() {
    let close = overseer_close();
    let lookup = first_command(close, "herdr agent list", None);
    let pane_close = first_command(close, "herdr pane close", None);
    assert!(
        lookup < pane_close,
        "Close must look the agent's pane up again before `herdr pane close`"
    );
}

/// One session can hold several threads: Close must not retro or close the
/// pane of a session still working on another open thread, and it looks the
/// pane up once, before the retro.
#[test]
fn the_overseer_close_checks_other_open_threads_and_the_pane_before_the_retro() {
    let close = overseer_close();
    let lookup = first_command(close, "herdr agent list", None);
    let others = first_command(close, "feedr thread list --json", None);
    let retro = first_command(close, "herdr agent prompt", None);
    assert!(
        lookup < retro && others < retro,
        "Close must look the pane up and check the session's other threads before /retro"
    );
    assert!(
        close.contains("skip the\n   retro, leave the pane open")
            || close.contains("skip the retro, leave the pane open"),
        "Close must keep the pane of a session with other open threads"
    );
}

/// A thread closed while its session had other open threads keeps its retro
/// for later, and the pane is checked again after the retro's long wait.
#[test]
fn the_overseer_close_keeps_deferred_retros_and_checks_again_before_closing() {
    let close = overseer_close();
    for must in [
        "deferred retro",
        "ends parked",
        "Run the\n   step 3 check again first",
    ] {
        assert!(close.contains(must), "Close must say: {must}");
    }
}

/// A push or a report during the retro opens a new round, and `done` then
/// refuses.
#[test]
fn the_overseer_retro_prompt_says_not_to_push_open_prs_or_report() {
    let close = overseer_close();
    let retro = close
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("herdr agent prompt") && l.contains("/retro"))
        .expect("Close types /retro");
    for must in ["Don't push", "open PRs", "feedr thread report"] {
        assert!(retro.contains(must), "the /retro prompt must say: {must}");
    }
}

/// A stack is gated on its top head, never by asking the human to merge
/// ungated code first.
#[test]
fn the_overseer_gates_a_stack_on_its_top_head_and_records_what_it_covers() {
    assert!(
        OVERSEER
            .lines()
            .any(|l| l.trim().starts_with("feedr thread gate") && l.contains("--covers")),
        "the skill must show a gate check that records --covers"
    );
    assert!(
        !OVERSEER.contains("merge or close all but one"),
        "never tell the human to merge code before it is gated"
    );
}
