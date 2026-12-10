//! The managed overseer pane (SPEC §10.10): with `[threads] overseer = true`,
//! `feedr thread overseer ensure` keeps one pane labelled `feedr overseer`
//! open, and a herdr restart relaunches it (`dock::revive_sidebars`).

use crate::tui::dock::Runner;
use crate::tui::socket::{find_string_field, result_entries};
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::Path;

/// The overseer pane's herdr label. herdr's session file keeps a pane's
/// label across a restart, so this is how a restored overseer is found.
pub const LABEL: &str = "feedr overseer";

/// What a new overseer is asked to do.
pub const START_PROMPT: &str = "You are the work-threads overseer. Use the feedr-overseer skill: \
run `feedr thread watch` and follow its events.";

/// What a resumed overseer is asked to do: its watch died with the old
/// herdr server.
pub const RESTART_PROMPT: &str = "herdr restarted, so your `feedr thread watch` stopped. \
Read the feedr-overseer skill again, then start `feedr thread watch` again and follow its events.";

/// The line typed into an overseer pane's shell: `command` with the start
/// prompt, or, with a session to resume, `command --resume <id>` with the
/// restart prompt. `exec`, so the pane closes when the agent exits.
pub fn launch_line(command: &str, resume: Option<&str>) -> String {
    match resume {
        Some(id) => format!(
            " exec {command} --resume {} {}",
            quote(id),
            quote(RESTART_PROMPT)
        ),
        None => format!(" exec {command} {}", quote(START_PROMPT)),
    }
}

/// The session id to resume in a restored overseer pane: the one herdr kept
/// in the pane's `agent_session`, when it belongs to the agent `command`
/// runs (its program's file name).
pub fn resume_id<'a>(pane: &'a Value, command: &str) -> Option<&'a str> {
    let session = pane.get("agent_session")?;
    let program = command.split_whitespace().next()?;
    let program = Path::new(program).file_name()?.to_str()?;
    (session.get("agent")?.as_str()? == program)
        .then(|| session.get("value")?.as_str())
        .flatten()
        .filter(|id| !id.is_empty())
}

/// Single-quote `s` for a POSIX shell.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// What a running overseer is asked to do by `feedr thread overseer reload`.
pub const RELOAD_PROMPT: &str = "feedr was updated. Read the feedr-overseer skill again \
(~/.agents/skills/feedr-overseer/SKILL.md), then stop your `feedr thread watch` and start it again, \
since the feedr binary may have changed. Reply in one line with what changed.";

/// The overseer panes herdr has an agent in.
fn live_overseers(runner: &mut dyn Runner) -> Result<Vec<String>> {
    let list = runner.run(&["pane", "list"])?;
    let v: Value = serde_json::from_str(&list).context("unreadable `herdr pane list` output")?;
    Ok(result_entries(v.get("result").unwrap_or(&v))
        .into_iter()
        .filter(|e| e.get("label").and_then(Value::as_str) == Some(LABEL))
        .filter(|e| e.get("agent").is_some_and(|a| !a.is_null()))
        .filter_map(|e| Some(e.get("pane_id")?.as_str()?.to_string()))
        .collect())
}

/// Tell the running overseer to read its skill again and restart its
/// watch, through `herdr agent prompt --wait` (herdr refuses a blocked
/// agent). Returns the pane prompted. The caller refreshes the installed
/// skills first.
pub fn reload(runner: &mut dyn Runner, timeout_ms: u64) -> Result<String> {
    let Some(pane_id) = live_overseers(runner)?.into_iter().next() else {
        anyhow::bail!(
            "no live overseer: no pane labelled `{LABEL}` has an agent in it; \
             run `feedr thread overseer ensure` first"
        );
    };
    prompt_reload(runner, &pane_id, timeout_ms)?;
    Ok(pane_id)
}

/// `herdr agent prompt <pane> <reload prompt> --wait --timeout <ms>`.
fn prompt_reload(runner: &mut dyn Runner, pane_id: &str, timeout_ms: u64) -> Result<()> {
    let timeout = timeout_ms.to_string();
    runner
        .run(&[
            "agent",
            "prompt",
            pane_id,
            RELOAD_PROMPT,
            "--wait",
            "--timeout",
            &timeout,
        ])
        .map_err(|e| anyhow::anyhow!("overseer pane {pane_id} did not take the reload: {e}"))?;
    Ok(())
}

/// One row of the process table: pid, parent pid, command line.
pub type Proc = (u32, u32, String);

/// True when a `feedr thread watch` process runs below `root` (the
/// overseer pane's shell pid) in `procs`. Only a process whose program is
/// `feedr` with the arguments `thread watch` counts: an agent whose prompt
/// mentions the watch, or the shell that launched it, doesn't.
pub fn watch_below(procs: &[Proc], root: u32) -> bool {
    let parent: std::collections::HashMap<u32, u32> =
        procs.iter().map(|(pid, ppid, _)| (*pid, *ppid)).collect();
    let below_root = |mut pid: u32| {
        for _ in 0..procs.len() {
            if pid == root {
                return true;
            }
            match parent.get(&pid) {
                Some(&p) if p != pid && p != 0 => pid = p,
                _ => return false,
            }
        }
        false
    };
    procs.iter().any(|(pid, _, args)| {
        let mut words = args.split_whitespace();
        let is_feedr = words
            .next()
            .and_then(|p| Path::new(p).file_name())
            .is_some_and(|n| n == "feedr");
        is_feedr
            && words.next() == Some("thread")
            && words.next() == Some("watch")
            && below_root(*pid)
    })
}

/// [`watch_below`] over this machine's process table (`ps`). When `ps`
/// can't run, a watch is assumed, so nothing is prompted on a guess.
pub fn watch_running_below(root: u32) -> bool {
    let Ok(out) = std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid=,args="])
        .output()
    else {
        return true;
    };
    let procs: Vec<Proc> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut it = l.trim_start().splitn(2, char::is_whitespace);
            let pid = it.next()?.parse().ok()?;
            let rest = it.next()?.trim_start();
            let mut it = rest.splitn(2, char::is_whitespace);
            let ppid = it.next()?.parse().ok()?;
            Some((pid, ppid, it.next().unwrap_or("").trim_start().to_string()))
        })
        .collect();
    watch_below(&procs, root)
}

/// What `ensure` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ensured {
    /// Panes labelled `feedr overseer` already exist; nothing was opened.
    Present(Vec<String>),
    /// An idle overseer had lost its watch, and was sent the reload prompt.
    Reloaded(String),
    /// No overseer pane existed: a new tab was opened, its pane labelled.
    /// The agent is launched into it by the revive pass.
    Opened(String),
}

impl std::fmt::Display for Ensured {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ensured::Present(panes) => write!(f, "overseer present in {}", panes.join(", ")),
            Ensured::Reloaded(pane) => {
                write!(
                    f,
                    "overseer in {pane} had no watch running: sent the reload prompt"
                )
            }
            Ensured::Opened(pane) => write!(f, "opened overseer pane {pane} in a new tab"),
        }
    }
}

/// Make sure one overseer pane exists, following its watch.
///
/// With a pane labelled `feedr overseer` (running or a restored shell),
/// nothing is opened. When that pane's agent is idle or done and
/// `watch_running` says no `feedr thread watch` process runs below the
/// pane's shell (its `shell_pid` from `pane process-info`), the
/// overseer lost its watch: herdr resumed the session itself after a
/// restart (`resume_agents_on_restore`). It then gets the reload prompt
/// through `herdr agent prompt --wait`. A live handoff keeps the watch, so
/// it is left alone, as is a working or blocked agent.
///
/// With no such pane, open a tab labelled `feedr overseer` in `cwd`
/// without focusing it, and label its pane the same. The pane is left a
/// bare shell: the caller launches the agent into it the way a restored
/// one is (`revive_sidebars`).
pub fn ensure(
    runner: &mut dyn Runner,
    cwd: &Path,
    watch_running: &mut dyn FnMut(u32) -> bool,
    timeout_ms: u64,
) -> Result<Ensured> {
    let list = runner.run(&["pane", "list"])?;
    let v: Value = serde_json::from_str(&list).context("unreadable `herdr pane list` output")?;
    let overseers: Vec<&Value> = result_entries(v.get("result").unwrap_or(&v))
        .into_iter()
        .filter(|e| e.get("label").and_then(Value::as_str) == Some(LABEL))
        .collect();
    if !overseers.is_empty() {
        let present: Vec<String> = overseers
            .iter()
            .filter_map(|e| Some(e.get("pane_id")?.as_str()?.to_string()))
            .collect();
        let settled = overseers.iter().find(|e| {
            e.get("agent").is_some_and(|a| !a.is_null())
                && matches!(
                    e.get("agent_status").and_then(Value::as_str),
                    Some("idle" | "done")
                )
        });
        if let Some(pane_id) = settled.and_then(|e| e.get("pane_id")?.as_str()) {
            let shell_pid = runner
                .run(&["pane", "process-info", "--pane", pane_id])
                .ok()
                .and_then(|out| serde_json::from_str::<Value>(&out).ok())
                .and_then(|v| v.pointer("/result/process_info/shell_pid")?.as_u64())
                .and_then(|pid| u32::try_from(pid).ok());
            // No shell pid: the watch can't be checked, so nothing is sent.
            if shell_pid.is_some_and(|pid| !watch_running(pid)) {
                prompt_reload(runner, pane_id, timeout_ms)?;
                return Ok(Ensured::Reloaded(pane_id.to_string()));
            }
        }
        return Ok(Ensured::Present(present));
    }
    let cwd = cwd.to_string_lossy();
    let out = runner.run(&[
        "tab",
        "create",
        "--no-focus",
        "--label",
        LABEL,
        "--cwd",
        &cwd,
    ])?;
    let created: Value = serde_json::from_str(&out).unwrap_or(Value::Null);
    let pane_id = created
        .pointer("/result/root_pane/pane_id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| find_string_field(&created, "pane_id"))
        .context("no pane id in `herdr tab create` output")?;
    // The tab label names the tab; revive finds the pane by its own label.
    runner.run(&["pane", "rename", &pane_id, LABEL])?;
    Ok(Ensured::Opened(pane_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Records each `herdr` call and answers from a script.
    struct FakeRunner {
        calls: Vec<String>,
        replies: VecDeque<String>,
    }

    impl Runner for FakeRunner {
        fn run(&mut self, args: &[&str]) -> Result<String> {
            self.calls.push(args.join(" "));
            Ok(self.replies.pop_front().unwrap_or_default())
        }
    }

    fn runner(replies: &[&str]) -> FakeRunner {
        FakeRunner {
            calls: Vec::new(),
            replies: replies.iter().map(|r| r.to_string()).collect(),
        }
    }

    /// herdr 0.9.3's `tab create` answer (verified live).
    const CREATED: &str = r#"{"id":"cli:tab:create","result":{"root_pane":{"focused":false,"pane_id":"w1:p3","tab_id":"w1:t2"},"tab":{"focused":false,"label":"feedr overseer","tab_id":"w1:t2"},"type":"tab_created"}}"#;

    #[test]
    fn ensure_opens_an_unfocused_labelled_tab_when_no_overseer_exists() {
        let list = r#"{"result":{"panes":[
            {"pane_id":"w1:p1","label":null,"focused":true},
            {"pane_id":"w1:p2","label":"feedr"}]}}"#;
        let mut r = runner(&[list, CREATED, "{}"]);
        let got = ensure(&mut r, Path::new("/home/me/threads"), &mut |_| false, 1000).unwrap();
        assert_eq!(got, Ensured::Opened("w1:p3".into()));
        assert_eq!(
            r.calls,
            [
                "pane list",
                "tab create --no-focus --label feedr overseer --cwd /home/me/threads",
                "pane rename w1:p3 feedr overseer",
            ]
        );
    }

    /// `pane list` holding one overseer pane, `pane`'s fields spliced in.
    fn with_overseer(fields: &str) -> String {
        format!(
            r#"{{"result":{{"panes":[{{"pane_id":"w1:p1"}},{{"pane_id":"w2:p7","label":"feedr overseer",{fields}}}]}}}}"#
        )
    }

    /// `ensure` over `list`, with a watch process running or not.
    /// The overseer pane's process info: its shell is pid 40.
    const SHELL_40: &str = r#"{"result":{"process_info":{"shell_pid":40,"foreground_processes":[{"name":"claude","pid":40}]}}}"#;

    fn ensure_with(list: &str, watch_running: bool) -> (Ensured, Vec<String>) {
        let mut r = runner(&[list, SHELL_40]);
        let mut probed = None;
        let got = ensure(
            &mut r,
            Path::new("/home/me"),
            &mut |pid| {
                probed = Some(pid);
                watch_running
            },
            5000,
        )
        .unwrap();
        if r.calls.len() > 1 {
            assert_eq!(
                probed,
                Some(40),
                "the watch is looked for under the pane's shell"
            );
        }
        (got, r.calls)
    }

    #[test]
    fn ensure_does_nothing_when_an_overseer_pane_exists() {
        // A working overseer, an idle one whose watch is alive (a live
        // handoff), and a restored shell waiting for its relaunch.
        for (fields, watch) in [
            (r#""agent":"claude","agent_status":"working""#, false),
            (r#""agent":"claude","agent_status":"blocked""#, false),
            (r#""agent":"claude","agent_status":"idle""#, true),
            (r#""agent":null"#, false),
        ] {
            let (got, calls) = ensure_with(&with_overseer(fields), watch);
            assert_eq!(got, Ensured::Present(vec!["w2:p7".into()]), "{fields}");
            assert!(
                !calls.iter().any(|c| c.starts_with("agent prompt")),
                "{fields}"
            );
        }
    }

    #[test]
    fn ensure_reloads_an_idle_overseer_whose_watch_is_gone() {
        // herdr resumed the session itself after a restart: the agent sits
        // idle and no `feedr thread watch` survived the old server.
        for status in ["idle", "done"] {
            let list = with_overseer(&format!(r#""agent":"claude","agent_status":"{status}""#));
            let (got, calls) = ensure_with(&list, false);
            assert_eq!(got, Ensured::Reloaded("w2:p7".into()));
            assert_eq!(
                calls,
                [
                    "pane list".to_string(),
                    "pane process-info --pane w2:p7".to_string(),
                    format!("agent prompt w2:p7 {RELOAD_PROMPT} --wait --timeout 5000"),
                ]
            );
        }
    }

    /// A FakeRunner whose `agent prompt` call fails as herdr's CLI does.
    struct FailingPrompt(FakeRunner, &'static str);

    impl Runner for FailingPrompt {
        fn run(&mut self, args: &[&str]) -> Result<String> {
            let out = self.0.run(args)?;
            if args.starts_with(&["agent", "prompt"]) {
                anyhow::bail!("herdr agent prompt failed: {}", self.1);
            }
            Ok(out)
        }
    }

    const LIVE: &str = r#"{"result":{"panes":[
        {"pane_id":"w1:p1","label":null},
        {"pane_id":"w2:p7","label":"feedr overseer","agent":"claude"}]}}"#;

    #[test]
    fn reload_prompts_the_live_overseer_and_waits_for_it() {
        let mut r = runner(&[LIVE, r#"{"result":{"type":"agent_prompted"}}"#]);
        assert_eq!(reload(&mut r, 300_000).unwrap(), "w2:p7");
        assert_eq!(
            r.calls,
            [
                "pane list".to_string(),
                format!("agent prompt w2:p7 {RELOAD_PROMPT} --wait --timeout 300000"),
            ]
        );
        assert!(RELOAD_PROMPT.contains("~/.agents/skills/feedr-overseer/SKILL.md"));
        assert!(RELOAD_PROMPT.contains("feedr thread watch"));
    }

    #[test]
    fn reload_fails_and_says_to_ensure_without_a_live_overseer() {
        // No overseer pane, or only a restored shell with no agent in it.
        for list in [
            r#"{"result":{"panes":[{"pane_id":"w1:p1"}]}}"#,
            r#"{"result":{"panes":[{"pane_id":"w2:p7","label":"feedr overseer","agent":null}]}}"#,
        ] {
            let mut r = runner(&[list]);
            let e = reload(&mut r, 1000).unwrap_err().to_string();
            assert!(e.contains("feedr thread overseer ensure"), "{e}");
            assert_eq!(r.calls, ["pane list"], "nothing is prompted");
        }
    }

    #[test]
    fn reload_reports_a_blocked_or_timed_out_overseer() {
        for code in ["agent_blocked", "timeout"] {
            let mut r = FailingPrompt(runner(&[LIVE]), code);
            let e = reload(&mut r, 1000).unwrap_err().to_string();
            assert!(e.contains("w2:p7") && e.contains(code), "{e}");
        }
    }

    #[test]
    fn only_a_feedr_thread_watch_below_the_pane_counts() {
        let procs = |rows: &[(u32, u32, &str)]| -> Vec<Proc> {
            rows.iter()
                .map(|(p, pp, a)| (*p, *pp, a.to_string()))
                .collect()
        };
        // The pane's shell (40) is the agent; its prompt and its tool shell
        // mention the watch, but no watch runs.
        let mentions = procs(&[
            (
                40,
                1,
                "claude Use the feedr-overseer skill and follow feedr thread watch.",
            ),
            (41, 40, "/bin/zsh -c eval 'feedr thread watch'"),
        ]);
        assert!(!watch_below(&mentions, 40));
        // The watch itself, two levels down.
        let mut running = mentions.clone();
        running.push((42, 41, "/usr/local/bin/feedr thread watch".into()));
        assert!(watch_below(&running, 40));
        // Another session's watch, not below this pane.
        let elsewhere = procs(&[(40, 1, "claude"), (90, 2, "feedr thread watch")]);
        assert!(!watch_below(&elsewhere, 40));
    }

    #[test]
    fn ensure_fails_without_opening_anything_when_herdr_cannot_list_panes() {
        let mut r = runner(&["not json"]);
        assert!(ensure(&mut r, Path::new("/home/me"), &mut |_| false, 1000).is_err());
        assert_eq!(r.calls, ["pane list"]);
    }
}
