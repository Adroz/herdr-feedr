//! `feedr thread hook session-start|stop` (SPEC §10.5): Claude Code hook
//! entry points. Each reads the hook's JSON on stdin and prints what Claude
//! Code reads back: context to add at session start, or a decision to block
//! a stop.

use super::store::Store;
use super::{clock, Author, ClaimedState, Entry, Evidence, Thread};
use crate::feed::AgentRef;
use anyhow::{anyhow, bail, Result};
use serde::Deserialize;
use serde_json::json;
use std::fmt::Write as _;
use std::path::PathBuf;

/// The thread a new session is started for: SessionStart attaches the
/// session to it before it looks the session up.
pub const THREAD_ENV: &str = "FEEDR_THREAD";

/// The agent kind Claude Code sessions are stamped with (as `feedr whoami`
/// resolves `CLAUDE_CODE_SESSION_ID`).
const KIND: &str = "claude";

/// The fields of the hook JSON feedr reads; the rest are ignored.
#[derive(Deserialize)]
struct HookInput {
    session_id: String,
    #[serde(default)]
    transcript_path: Option<PathBuf>,
    #[serde(default)]
    stop_hook_active: bool,
    /// SessionStart's `startup`, `resume`, `clear` or `compact`: only the
    /// wording depends on it.
    #[serde(default)]
    source: Option<String>,
}

fn read_input(input: impl std::io::Read) -> Result<HookInput> {
    let h: HookInput = serde_json::from_reader(input)
        .map_err(|e| anyhow!("a hook reads Claude Code's hook JSON on stdin: {e}"))?;
    if h.session_id.is_empty() {
        bail!("the hook JSON has an empty session_id");
    }
    Ok(h)
}

fn session(h: &HookInput) -> AgentRef {
    AgentRef {
        kind: KIND.to_string(),
        id: h.session_id.clone(),
    }
}

/// The open (not done or parked) threads that hold `session`.
fn open_threads(store: &Store, session: &AgentRef) -> Result<Vec<Thread>> {
    Ok(store
        .threads_for_session(session)?
        .into_iter()
        .filter(|t| t.claim().is_some_and(|c| !c.state.is_final()))
        .collect())
}

pub fn session_start(store: &Store, input: impl std::io::Read) -> Result<()> {
    let h = read_input(input)?;
    let me = session(&h);
    if let Some(id) = std::env::var(THREAD_ENV).ok().filter(|v| !v.is_empty()) {
        attach(store, &id, &me)?;
    }
    let threads = open_threads(store, &me)?;
    let text = if !threads.is_empty() {
        context(&threads)
    } else {
        let in_pane = match super::current_pane() {
            Some(pane) => pane_thread(store, &pane)?,
            None => None,
        };
        match in_pane {
            Some(t) => pane_context(&t, &me, h.source.as_deref()),
            None => NO_THREAD.to_string(),
        }
    };
    let out = json!({
        "hookSpecificOutput": {
            "hookEventName": "SessionStart",
            "additionalContext": text,
        }
    });
    println!("{out}");
    Ok(())
}

/// What a session on no thread, in a pane with no open thread, is told.
const NO_THREAD: &str = "This session is on no work thread. If it is a piece of work with an \
     outcome, start a thread now: `feedr thread start \"<one-sentence outcome>\"`; a quick \
     question needs none.";

/// The open thread whose newest attached session ran in herdr pane `pane`;
/// of several, the one whose session was attached last.
fn pane_thread(store: &Store, pane: &str) -> Result<Option<Thread>> {
    Ok(store
        .list_live()?
        .into_iter()
        .filter(|t| t.claim().is_some_and(|c| !c.state.is_final()))
        .filter_map(|t| {
            let s = t.newest_session()?;
            let at = s.attached_at;
            (s.pane.as_deref() == Some(pane)).then_some((at, t))
        })
        .max_by(|(a, x), (b, y)| a.cmp(b).then(y.id.cmp(&x.id)))
        .map(|(_, t)| t))
}

/// What a new session in a pane whose last thread is `t` is told: ask the
/// user whether to continue that thread or park it.
fn pane_context(t: &Thread, me: &AgentRef, source: Option<&str>) -> String {
    // pane_thread keeps only threads with a claim.
    let state = t.claim().map(|c| c.state.to_string()).unwrap_or_default();
    let when = match source {
        Some("clear") => " before /clear",
        Some("compact") => " before the compaction",
        Some("resume") => " before this session resumed",
        _ => "",
    };
    let id = &t.id;
    format!(
        "This pane's last work thread{when} was {id} ({state}, goal \"{goal}\"), and this \
         session is not on it. Before any work, ask the user one line: continue it, or park \
         it? Continue: `feedr thread attach {id} session:{me}`. New work: `feedr thread park \
         {id} --reason \"cleared for new work\"`, then `feedr thread start \"<one-sentence \
         outcome>\"` for the new goal.",
        goal = t.goal,
    )
}

/// Attach `session` to thread `id`, as an `attach` log entry by the session.
fn attach(store: &Store, id: &str, session: &AgentRef) -> Result<()> {
    let now = clock::now()?;
    let lock = store.lock()?;
    let mut t = store.load(id)?;
    t.ensure_open()?;
    let ev = Evidence::Session(session.clone());
    if t.evidence.iter().any(|a| a.evidence == ev) {
        return Ok(());
    }
    let by = Author::Session(session.clone());
    t.attach(ev.clone(), now, &by);
    t.record_pane(session, super::current_pane().as_deref());
    t.push(now, &by, Entry::Attach { evidence: ev });
    store.save(&lock, &t)
}

/// What a resumed session is told about its threads.
fn context(threads: &[Thread]) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "This session works on {} (feedr work threads). Continue it; don't \
         start a new thread for the same goal. Report every state change with \
         `feedr thread report <id> --state …`.",
        if threads.len() == 1 {
            "this thread".to_string()
        } else {
            format!("these {} threads", threads.len())
        }
    );
    for t in threads {
        let _ = writeln!(out, "\nthread {}: {}", t.id, t.goal);
        if let Some(c) = t.claim() {
            let _ = write!(
                out,
                "last report ({} by {}): {}",
                c.at.to_rfc3339(),
                c.by,
                c.state
            );
            if let Some(w) = &c.waiting_on {
                let _ = write!(out, ", waiting on {w}");
            }
            out.push('\n');
            if let Some(p) = &c.progress {
                let _ = writeln!(out, "progress: {p}");
            }
            if let Some(n) = &c.next {
                let _ = writeln!(out, "next: {n}");
            }
        }
    }
    out
}

/// Outward actions when `[threads.hooks] outward_actions` is not set:
/// pushes, PR opens and PR comments. Deploy commands differ per user, so
/// they are added in config.
pub const DEFAULT_OUTWARD_ACTIONS: &[&str] =
    &["git push", "gh pr create", "gh pr comment", "gh pr review"];

/// Commands that count as a report: each writes a `report` log entry.
const REPORT_COMMANDS: &[&str] = &[
    "feedr thread report",
    "feedr thread start",
    "feedr thread park",
];

pub fn stop(store: &Store, input: impl std::io::Read) -> Result<()> {
    let h = read_input(input)?;
    // Claude Code sets this when the session is already going on because a
    // Stop hook blocked it. Blocking again could loop for ever, so the
    // first block is the only one.
    if h.stop_hook_active {
        return Ok(());
    }
    let me = session(&h);
    let threads = open_threads(store, &me)?;
    let actions = match &h.transcript_path {
        Some(path) => {
            let patterns = outward_patterns();
            match std::fs::read_to_string(path) {
                Ok(text) => outward_after_last_report(&text, &patterns),
                Err(e) => {
                    eprintln!(
                        "feedr: warning: cannot read transcript {}: {e}",
                        path.display()
                    );
                    Vec::new()
                }
            }
        }
        None => Vec::new(),
    };
    let mut reasons = Vec::new();
    if !actions.is_empty() {
        let ran: Vec<String> = actions.iter().map(|c| format!("  {c}")).collect();
        let ran = ran.join("\n");
        if threads.is_empty() {
            reasons.push(format!(
                "You ran outward actions, and this session is on no work thread:\n{ran}\n\
                 Start one so the work shows up: `feedr thread start \"<goal>\" \
                 --evidence pr:owner/repo#N[,…]` (it reports agent-working; report \
                 the real state next)."
            ));
        } else {
            let ids: Vec<&str> = threads.iter().map(|t| t.id.as_str()).collect();
            reasons.push(format!(
                "You ran outward actions after your last `feedr thread report`:\n{ran}\n\
                 Report them on {}: `feedr thread report <id> --state <state> \
                 --evidence pr:owner/repo#N[,…]`.",
                ids.join(", ")
            ));
        }
    }
    let author = Author::Session(me);
    for t in &threads {
        if let Some(c) = t.claim() {
            if c.state == ClaimedState::AgentWorking && c.by == author {
                reasons.push(format!(
                    "Your last report on thread {} claims agent-working, but you are \
                     stopping. Report its new state: `feedr thread report {} --state \
                     waiting-on-me|waiting-on-others|ready-to-close`, or park it with \
                     `feedr thread park {} --reason <why>`.",
                    t.id, t.id, t.id
                ));
            }
        }
    }
    if !reasons.is_empty() {
        println!(
            "{}",
            json!({ "decision": "block", "reason": reasons.join("\n\n") })
        );
    }
    Ok(())
}

fn outward_patterns() -> Vec<String> {
    crate::config::load_threads_config(&crate::config::default_config_dir())
        .hooks
        .outward_actions
        .unwrap_or_else(|| {
            DEFAULT_OUTWARD_ACTIONS
                .iter()
                .map(|s| s.to_string())
                .collect()
        })
}

/// The Bash commands in a Claude Code transcript (JSONL) that match an
/// outward-action pattern and come after the last report command that
/// succeeded, each once, in first-seen order. A command whose tool result
/// is an error counts as not run.
fn outward_after_last_report(transcript: &str, patterns: &[String]) -> Vec<String> {
    let mut commands: Vec<(String, String)> = Vec::new(); // (tool_use id, command)
    let mut failed = std::collections::HashSet::new();
    for line in transcript.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(content) = v["message"]["content"].as_array() else {
            continue;
        };
        for c in content {
            match c["type"].as_str() {
                Some("tool_use") if c["name"] == "Bash" => {
                    if let Some(cmd) = c["input"]["command"].as_str() {
                        let id = c["id"].as_str().unwrap_or_default().to_string();
                        commands.push((id, cmd.to_string()));
                    }
                }
                Some("tool_result") if c["is_error"] == true => {
                    if let Some(id) = c["tool_use_id"].as_str() {
                        failed.insert(id.to_string());
                    }
                }
                _ => {}
            }
        }
    }
    let ran: Vec<&String> = commands
        .iter()
        .filter(|(id, _)| id.is_empty() || !failed.contains(id))
        .map(|(_, cmd)| cmd)
        .collect();
    let start = ran
        .iter()
        .rposition(|cmd| REPORT_COMMANDS.iter().any(|p| matches(cmd, p)))
        .map_or(0, |i| i + 1);
    let mut seen = std::collections::HashSet::new();
    ran[start..]
        .iter()
        .filter(|cmd| patterns.iter().any(|p| matches(cmd, p)))
        .map(|cmd| shorten(cmd))
        .filter(|cmd| seen.insert(cmd.clone()))
        .collect()
}

/// Does shell command `cmd` run `pattern`? A pattern is words: it matches
/// when one simple command in `cmd` (split at `&&`, `||`, `;`, `|` and new
/// lines outside quotes) starts with the pattern's first word, by file
/// name, and holds the rest as whole words in order. Quoted text is one
/// word. So `git push` matches `cd x && git -C x push`, but not
/// `git commit -m "a push; git push"`. Leading `VAR=value` assignments are
/// skipped.
fn matches(cmd: &str, pattern: &str) -> bool {
    let want: Vec<&str> = pattern.split_whitespace().collect();
    let Some((first, rest)) = want.split_first() else {
        return false;
    };
    simple_commands(cmd).into_iter().any(|words| {
        let words: Vec<&str> = words
            .iter()
            .map(String::as_str)
            .skip_while(|w| is_assignment(w))
            .collect();
        let Some((prog, args)) = words.split_first() else {
            return false;
        };
        if prog.rsplit('/').next() != Some(*first) {
            return false;
        }
        let mut args = args.iter();
        rest.iter().all(|w| args.any(|a| a == w))
    })
}

/// Split `cmd` into simple commands, each a list of words, as a shell
/// would at its simplest: quotes (`'…'`, `"…"`) and `\` keep separators and
/// spaces in a word and are removed; `\n`, `;`, `|` and `&` outside quotes
/// end a command. Not a full shell parser: enough to tell a command from
/// its arguments.
fn simple_commands(cmd: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = cmd.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                word.extend(chars.by_ref().take_while(|&c| c != '\''));
            }
            '"' => {
                in_word = true;
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => word.extend(chars.next()),
                        c => word.push(c),
                    }
                }
            }
            '\\' => {
                in_word = true;
                word.extend(chars.next());
            }
            c if c.is_whitespace() || matches!(c, ';' | '|' | '&') => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
                if c != ' ' && c != '\t' && !words.is_empty() {
                    out.push(std::mem::take(&mut words));
                }
            }
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    if !words.is_empty() {
        out.push(words);
    }
    out
}

/// A command as the block reason lists it: its first line, cut to
/// [`MAX_SHOWN`] chars, with `…` when anything was left out.
fn shorten(cmd: &str) -> String {
    let cmd = cmd.trim();
    let first = cmd.lines().next().unwrap_or_default();
    let mut out: String = first.chars().take(MAX_SHOWN).collect();
    if out.len() < cmd.len() {
        out.push('…');
    }
    out
}

/// The longest command a block reason quotes.
const MAX_SHOWN: usize = 120;

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_command_is_quoted_by_its_first_line_and_cut() {
        assert_eq!(shorten("  git push  "), "git push");
        assert_eq!(
            shorten("git push && cat <<X\nbody\nX"),
            "git push && cat <<X…"
        );
        let long = format!("git push {}", "x".repeat(200));
        assert_eq!(shorten(&long).chars().count(), MAX_SHOWN + 1);
    }

    #[test]
    fn a_pattern_matches_whole_words_in_order_in_one_simple_command() {
        assert!(matches("git push", "git push"));
        assert!(matches("cd repo && git -C repo push -u origin", "git push"));
        assert!(matches("FORCE=1 /usr/bin/git push", "git push"));
        assert!(matches("gh pr create --fill", "gh pr create"));
        assert!(!matches("git commit -m \"push later\"", "git push"));
        assert!(!matches("echo git push", "git push"));
        assert!(!matches("gh pr view 12", "gh pr comment"));
        assert!(!matches("git log | grep push", "git push"));
        assert!(!matches("git push", ""));
    }

    #[test]
    fn words_inside_quotes_are_one_argument_and_never_a_command() {
        assert!(!matches("git commit -m \"a push b\"", "git push"));
        assert!(!matches("git commit -m 'a push b'", "git push"));
        assert!(!matches("git commit -m \"wip; git push\"", "git push"));
        assert!(!matches("echo 'x && git push'", "git push"));
        assert!(matches("git commit -m 'a; b' && git push", "git push"));
        assert!(matches("\"git\" push", "git push"));
        assert!(matches("git push origin \"my branch\"", "git push"));
    }
}
