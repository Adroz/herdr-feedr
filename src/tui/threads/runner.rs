//! What the threads pane's keys run outside the pane (SPEC §10.2): `feedr
//! thread <verb>` commands, and the browser. Production spawns processes in
//! the background so the pane never waits; tests record what would run.

use std::process::{Command, Stdio};

pub trait ThreadRunner {
    /// Run `feedr <args>` in the background, as the key's CLI command.
    fn feedr(&mut self, args: &[&str]);
    /// Open `url` in the browser.
    fn open_url(&mut self, url: &str);
}

/// Spawns real processes, and reaps each on a thread of its own.
pub struct ProcessRunner;

fn spawn(mut cmd: Command) {
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Ok(mut child) = child {
        std::thread::spawn(move || child.wait());
    }
}

/// A key is the human acting: drop what would make the command resolve an
/// agent as its author (an `attach` is then logged by `me`), whatever the
/// pane's own environment holds.
fn as_human(mut cmd: Command) -> Command {
    for var in ["FEEDR_AGENT", "HERDR_ENV", "CLAUDE_CODE_SESSION_ID"] {
        cmd.env_remove(var);
    }
    cmd
}

impl ThreadRunner for ProcessRunner {
    fn feedr(&mut self, args: &[&str]) {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let mut cmd = Command::new(exe);
        cmd.args(args);
        spawn(as_human(cmd));
    }

    fn open_url(&mut self, url: &str) {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let mut cmd = Command::new(opener);
        cmd.arg(url);
        spawn(cmd);
    }
}

/// Records each run as one line: `feedr thread pull x`, `open <url>`.
#[cfg(test)]
#[derive(Clone, Default)]
pub struct RecordingRunner(pub std::rc::Rc<std::cell::RefCell<Vec<String>>>);

#[cfg(test)]
impl ThreadRunner for RecordingRunner {
    fn feedr(&mut self, args: &[&str]) {
        self.0
            .borrow_mut()
            .push(format!("feedr {}", args.join(" ")));
    }

    fn open_url(&mut self, url: &str) {
        self.0.borrow_mut().push(format!("open {url}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_runs_its_command_as_the_human_not_an_agent() {
        let mut cmd = Command::new("feedr");
        cmd.env("FEEDR_AGENT", "claude:x");
        let cmd = as_human(cmd);
        let removed: Vec<String> = cmd
            .get_envs()
            .filter(|(_, v)| v.is_none())
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        for var in ["FEEDR_AGENT", "HERDR_ENV", "CLAUDE_CODE_SESSION_ID"] {
            assert!(removed.contains(&var.to_string()), "{var} kept");
        }
    }
}
