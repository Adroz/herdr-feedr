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

impl ThreadRunner for ProcessRunner {
    fn feedr(&mut self, args: &[&str]) {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let mut cmd = Command::new(exe);
        cmd.args(args);
        spawn(cmd);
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
