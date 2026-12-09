pub mod app;
pub mod auto_close;
pub mod clipboard;
#[cfg(test)]
mod clipboard_e2e;
pub mod clock;
pub mod dock;
#[cfg(test)]
pub mod driver;
#[cfg(test)]
pub mod fake_socket;
pub mod input;
pub mod modal;
#[cfg(test)]
mod reload_tests;
pub mod selection;
pub mod socket;
pub mod stack;
#[cfg(test)]
pub mod test_util;
pub mod theme;
pub mod threads;
pub mod view;
pub mod viewer;
pub mod watch;

use crate::config::SidebarConfig;
use anyhow::{bail, Result};
use app::App;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event,
};
use crossterm::tty::IsTty;
use ratatui::backend::Backend;
use ratatui::Terminal;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

/// Events pushed by background threads (file watcher: Task 11; socket
/// subscriber: Task 12).
#[derive(Debug, PartialEq)]
pub enum AppEvent {
    FeedChanged,
    /// Full agent resync (`agent.list`).
    Agents(Vec<socket::AgentInfo>),
    /// One pane's agent status, pushed by herdr.
    AgentStatus {
        pane_id: String,
        status: socket::AgentStatus,
    },
    /// A tab's layout changed (`layout.updated`): the panes now in it.
    /// Drives sidebar auto-close (`auto_close.rs`).
    Layout {
        tab_id: String,
        pane_ids: Vec<String>,
    },
    /// A new `events.subscribe` stream is up. Pushes from before it (a
    /// replaced stream's unread frames, a reconnect gap) may be lost.
    Subscribed,
    SocketDown,
    /// A thread file changed (SPEC §10.2). Coalesced: the threads panel
    /// reloads at most once per loop step.
    ThreadsChanged,
    /// The facts cache changed (SPEC §10.3). Handled as `ThreadsChanged`.
    FactsChanged,
}

/// Carried-forward acceptance criterion (Tasks 1-2 review): a feed that
/// exists but can't be read (bad permissions, invalid UTF-8, ...) must fail
/// loudly — never render as a silent, empty sidebar. Missing file is fine
/// (it just means no items yet); every other read error bails before the
/// terminal is ever touched.
fn check_feed_readable(path: &Path) -> Result<()> {
    match std::fs::read_to_string(path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => bail!("cannot read {}: {e}", path.display()),
    }
}

pub fn run(feed_path: PathBuf, cfg: SidebarConfig) -> Result<()> {
    // Carried-forward acceptance criterion (Tasks 1-2 review): outside a tty
    // this must be a clean error, not ratatui's internal panic — so check
    // before ratatui::init() ever runs.
    if !std::io::stdout().is_tty() {
        bail!("feedr sidebar requires an interactive terminal");
    }
    check_feed_readable(&feed_path)?;

    let (tx, rx) = mpsc::channel::<AppEvent>();
    let _watcher = watch::spawn(&feed_path, tx.clone())
        .map_err(|e| anyhow::anyhow!("cannot watch {}: {e}", feed_path.display()))?;
    // The threads panel can be stacked above the feed (SPEC §10.13). It
    // reads and watches the threads dir only once it is first shown.
    let store = crate::thread::store::Store::from_env();
    socket::spawn_event_thread(socket::socket_path_from_env(), tx.clone());
    let mut app = App::new(
        feed_path,
        cfg,
        Box::new(socket::UnixSocketClient::from_env()),
    );
    let config_dir = crate::config::default_config_dir();
    let placement = crate::config::load_threads_config(&config_dir).placement();
    let mut panel = threads::ThreadsPanel::new(store).deferred(tx.clone());
    panel.priorities_path = crate::thread::priorities::configured_path();
    app.threads = Some(panel);
    app.stack = Some(stack::Stack::load(
        placement == crate::config::Placement::Stacked,
        config_dir.join(stack::STATE_FILE),
    ));
    run_app(app, rx, dock::PANE_TITLE_MARKER)
}

/// Run `app` in this terminal until it quits, with `title` as the pane's
/// terminal title (how dock, revive and auto-close find feedr panes).
pub fn run_app(mut app: App, rx: mpsc::Receiver<AppEvent>, title: &'static str) -> Result<()> {
    app.reload();
    // Seed initial agent statuses synchronously (via the same Herdr trait
    // the rest of the app uses) so glyphs aren't blank for the ~seconds it
    // takes spawn_event_thread's background subscriber to land its first
    // resync; on failure (herdr absent) this is a no-op — the background
    // thread's own SocketDown/degrade path still applies.
    if let Ok(agents) = app.herdr.list_agents() {
        app.on_event(AppEvent::Agents(agents));
    }

    let mut terminal = ratatui::init();
    let _ = reinit_terminal_commands_titled(&mut std::io::stdout(), title);
    let res = event_loop(&mut terminal, &mut app, &rx, &mut CrosstermHost);
    let _ = teardown_terminal_commands(&mut std::io::stdout());
    ratatui::restore();
    res
}

/// Re-assert terminal output state that an external program (e.g. $EDITOR,
/// during the resume path in `event_loop`) is free to clobber while it holds
/// the tty: mouse capture, bracketed paste and the dock pane-title marker.
/// Writes to `w` so the exact command bytes can be asserted in tests without
/// a live terminal.
/// Both startup (`run`) and every editor-resume go through this one helper,
/// so the two paths can't drift out of sync again.
fn reinit_terminal_commands<W: std::io::Write>(w: &mut W) -> std::io::Result<()> {
    reinit_terminal_commands_titled(w, dock::PANE_TITLE_MARKER)
}

/// As `reinit_terminal_commands`, with `title` in place of the feed
/// sidebar's marker (the threads pane sets its own).
fn reinit_terminal_commands_titled<W: std::io::Write>(
    w: &mut W,
    title: &str,
) -> std::io::Result<()> {
    crossterm::execute!(w, EnableMouseCapture, EnableBracketedPaste)?;
    crossterm::execute!(w, crossterm::terminal::SetTitle(title))?;
    Ok(())
}

/// Undo `reinit_terminal_commands`' input modes before handing the tty back
/// (to the shell on exit, or to $EDITOR), so neither inherits mouse capture
/// or bracketed paste.
fn teardown_terminal_commands<W: std::io::Write>(w: &mut W) -> std::io::Result<()> {
    crossterm::execute!(w, DisableBracketedPaste, DisableMouseCapture)
}

/// Run $EDITOR (may carry args, e.g. "code -w") on the feed file.
pub fn spawn_editor(editor: &str, path: &Path) -> Result<()> {
    let mut parts = editor.split_whitespace();
    let bin = parts
        .next()
        .ok_or_else(|| anyhow::anyhow!("$EDITOR is empty"))?;
    let status = std::process::Command::new(bin)
        .args(parts)
        .arg(path)
        .status()?;
    if !status.success() {
        anyhow::bail!("editor exited with {status}");
    }
    Ok(())
}

/// Drain every queued event without blocking. `FeedChanged` is coalesced —
/// a burst (e.g. an atomic rename plus a watcher dedup miss) sets a flag
/// instead of reloading per event; the caller reloads at most once per tick,
/// after the drain. Every other event kind is still applied immediately, in
/// order, via `App::on_event`.
fn drain_events(app: &mut App, rx: &mpsc::Receiver<AppEvent>) -> bool {
    let mut feed_changed = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, AppEvent::FeedChanged) {
            feed_changed = true;
        } else {
            app.on_event(ev);
        }
    }
    feed_changed
}

/// What the loop needs from the outside world besides herdr and the feed:
/// terminal input, and suspending the terminal to run $EDITOR. Production
/// uses crossterm and the real tty; the headless test driver scripts both.
pub trait Host<B: Backend> {
    /// Wait up to `timeout` for the next terminal event.
    fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>>;
    /// Hand the tty to `editor` on `path`, then take it back.
    fn run_editor(&mut self, terminal: &mut Terminal<B>, editor: &str, path: &Path) -> Result<()>;
}

struct CrosstermHost;

impl Host<ratatui::backend::CrosstermBackend<std::io::Stdout>> for CrosstermHost {
    fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>> {
        Ok(if event::poll(timeout)? {
            Some(event::read()?)
        } else {
            None
        })
    }

    fn run_editor(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        editor: &str,
        path: &Path,
    ) -> Result<()> {
        let _ = teardown_terminal_commands(&mut std::io::stdout());
        ratatui::restore();
        let result = spawn_editor(editor, path);
        *terminal = ratatui::init();
        let _ = reinit_terminal_commands(&mut std::io::stdout());
        result
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Exit,
}

/// How long one step waits for terminal input before looping again (so
/// pushed herdr events and clock-driven work still get serviced).
const POLL_TIMEOUT: Duration = Duration::from_millis(100);

/// Start the threads panel once it is shown (stacked and shown, or the
/// threads pane), then reload it if a file changed and push pane tokens.
fn refresh_threads(app: &mut App) {
    let shown = app.stack.as_ref().is_none_or(|s| s.shown);
    let Some(panel) = app.threads.as_mut() else {
        return;
    };
    if shown {
        panel.start();
    }
    let now = app.clock.wall();
    panel.reload_if_dirty(now);
    panel.sync_tokens(app.herdr.as_mut(), now);
}

/// One turn of the sidebar's event loop: apply pushed events (reloading at
/// most once), run a requested editor, handle at most one terminal event,
/// then redraw. The real run loop and the headless test driver both call
/// this, so tests exercise exactly the production path.
pub fn step<B, H>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    rx: &mpsc::Receiver<AppEvent>,
    host: &mut H,
) -> Result<Flow>
where
    B: Backend,
    B::Error: Send + Sync + 'static,
    H: Host<B>,
{
    if drain_events(app, rx) {
        app.reload();
    }
    app.tick();
    if let Some(path) = app.take_editor_request() {
        let editor = app.editor_cmd.clone().unwrap_or_default();
        if let Err(e) = host.run_editor(terminal, &editor, &path) {
            app.status_msg = Some(format!("editor: {e}"));
        }
        app.reload(); // editor's save wins (spec §6, accepted for v1)
    }
    refresh_threads(app);
    if let Some(ev) = host.next_event(POLL_TIMEOUT)? {
        let size = terminal.size()?;
        if app.modal_active() {
            app.handle_modal_event(ev, (size.width, size.height));
        } else {
            stack::handle_event(
                app,
                &ev,
                ratatui::layout::Rect::new(0, 0, size.width, size.height),
            );
        }
    }
    // Again, so a panel `t` just showed is read before it is drawn.
    refresh_threads(app);
    terminal.draw(|f| draw(f, app))?;
    Ok(if app.should_quit {
        Flow::Exit
    } else {
        Flow::Continue
    })
}

/// Draw the feed, the threads panel, or both stacked (`stack::draw`).
fn draw(f: &mut ratatui::Frame, app: &mut App) {
    stack::draw(f, app);
}

fn event_loop<B, H>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    rx: &mpsc::Receiver<AppEvent>,
    host: &mut H,
) -> Result<()>
where
    B: Backend,
    B::Error: Send + Sync + 'static,
    H: Host<B>,
{
    terminal.draw(|f| draw(f, app))?;
    while step(terminal, app, rx, host)? == Flow::Continue {}
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bug this guards: an editor invoked from the sidebar (the `e` key)
    /// is free to clobber the terminal title, and `find_sidebar_pane`'s exact
    /// match against `dock::PANE_TITLE_MARKER` then fails on the next
    /// `--dock`, opening a duplicate pane. Both the startup path (`run`) and
    /// the editor-resume path in `event_loop` must re-assert the same two
    /// commands after regaining the tty, so this locks the shared helper's
    /// exact output rather than one call site.
    #[test]
    fn reinit_terminal_commands_re_enables_mouse_capture_and_pane_title() {
        let mut buf: Vec<u8> = Vec::new();
        reinit_terminal_commands(&mut buf).unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(
            out.contains("\x1B[?1000h"),
            "must re-enable mouse capture, got: {out:?}"
        );
        let want_title = format!("\x1B]0;{}\x07", dock::PANE_TITLE_MARKER);
        assert!(
            out.contains(&want_title),
            "must re-assert the dock pane-title marker, got: {out:?}"
        );
    }

    /// Bracketed paste makes a terminal paste arrive as one `Event::Paste`
    /// instead of keystrokes (whose newlines would act as Enter). Setup and
    /// every editor-resume enable it; teardown (exit and editor-suspend)
    /// turns it and mouse capture back off so the shell/editor isn't left
    /// with them.
    #[test]
    fn terminal_setup_enables_and_teardown_disables_bracketed_paste() {
        let mut up: Vec<u8> = Vec::new();
        reinit_terminal_commands(&mut up).unwrap();
        let up = String::from_utf8(up).unwrap();
        assert!(up.contains("\x1B[?2004h"), "setup got: {up:?}");

        let mut down: Vec<u8> = Vec::new();
        teardown_terminal_commands(&mut down).unwrap();
        let down = String::from_utf8(down).unwrap();
        assert!(down.contains("\x1B[?2004l"), "teardown got: {down:?}");
        assert!(down.contains("\x1B[?1000l"), "teardown got: {down:?}");
    }

    #[test]
    fn check_feed_readable_treats_missing_file_as_ok() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check_feed_readable(&dir.path().join("nope.md")).is_ok());
    }

    #[test]
    fn check_feed_readable_bails_on_valid_utf8_present_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("feed.md");
        std::fs::write(&path, "- [ ] A\n").unwrap();
        assert!(check_feed_readable(&path).is_ok());
    }

    #[test]
    fn check_feed_readable_bails_loudly_on_invalid_utf8() {
        // Matches tests/cli.rs's unreadable_feed_errors_instead_of_clobbering:
        // invalid UTF-8 fails the same way permission-denied would, without
        // depending on how the test process's uid interacts with chmod.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("feed.md");
        std::fs::write(&path, [0xFF, 0xFE, 0x00, 0x41]).unwrap();
        let err = check_feed_readable(&path).unwrap_err();
        assert!(err.to_string().contains("cannot read"), "got: {err}");
    }

    #[test]
    fn spawn_editor_runs_the_command_with_args() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("feed.md");
        std::fs::write(&target, "- [ ] A\n").unwrap();
        let script = dir.path().join("fake-editor.sh");
        std::fs::write(&script, "#!/bin/sh\necho \"- [ ] From editor\" >> \"$1\"\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        // $EDITOR values may carry args ("code -w"); split on whitespace.
        super::spawn_editor(&format!("{} ", script.display()), &target).unwrap();
        assert!(std::fs::read_to_string(&target)
            .unwrap()
            .contains("From editor"));
        assert!(super::spawn_editor("/nonexistent-editor-binary", &target).is_err());
    }

    #[test]
    fn drain_events_coalesces_feed_changed_and_applies_others_immediately() {
        use crate::config::{Side, SidebarConfig};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("feed.md");
        std::fs::write(&path, "- [ ] A\n").unwrap();
        let cfg = SidebarConfig {
            side: Side::Left,
            width: 0.18,
            max_width: 46,
            auto_dock: false,
            auto_close: true,
            quit_herdr_when_last: true,
        };
        let mut app = App::new(path.clone(), cfg, Box::new(socket::FakeHerdr::default()));
        app.reload();
        let initial_rows = app.rows.len();

        let (tx, rx) = mpsc::channel();
        tx.send(AppEvent::FeedChanged).unwrap();
        tx.send(AppEvent::Agents(vec![socket::AgentInfo {
            pane_id: "w1:p1".into(),
            kind: "claude".into(),
            session_id: "abc".into(),
            status: socket::AgentStatus::Working,
        }]))
        .unwrap();
        tx.send(AppEvent::FeedChanged).unwrap();
        tx.send(AppEvent::FeedChanged).unwrap();

        // The burst these three FeedChanged events describe: the file
        // changed on disk while they queued up.
        std::fs::write(&path, "- [ ] A\n- [ ] B\n").unwrap();

        let changed = drain_events(&mut app, &rx);
        assert!(changed, "a queued FeedChanged must be reported");
        // Non-FeedChanged events are applied immediately during the drain.
        assert!(app.statuses.contains_key("abc"));
        // Draining alone must never reload: three coalesced FeedChanged
        // events collapse into one flag, not three reloads (or even one
        // reload before the caller decides to).
        assert_eq!(
            app.rows.len(),
            initial_rows,
            "drain_events must not reload on its own"
        );

        app.reload();
        assert_eq!(
            app.rows.len(),
            initial_rows + 1,
            "the caller's single post-drain reload picks up the whole burst"
        );
    }
}
