use crate::tui::AppEvent;
use anyhow::{Context, Result};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use std::path::Path;
use std::sync::mpsc;

/// Watch the feed for external changes. Returns the watcher — the caller must
/// keep it alive (dropping it stops the watch). Watches the parent directory,
/// not the file: save_atomic replaces the file via rename, which kills
/// per-file watches on most platforms.
pub fn spawn(feed_path: &Path, tx: mpsc::Sender<AppEvent>) -> Result<RecommendedWatcher> {
    let dir = feed_path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let file_name = feed_path
        .file_name()
        .context("feed path has no file name")?
        .to_os_string();
    spawn_dir(
        &dir,
        move |p| p.file_name() == Some(file_name.as_os_str()),
        || AppEvent::FeedChanged,
        tx,
    )
}

/// Watch `dir` (not its subdirs, created if missing) and send `event()`
/// for every change to a path `matches` accepts. The caller keeps the
/// returned watcher alive. The threads pane watches the threads dir with it.
pub fn spawn_dir(
    dir: &Path,
    matches: impl Fn(&Path) -> bool + Send + 'static,
    event: fn() -> AppEvent,
    tx: mpsc::Sender<AppEvent>,
) -> Result<RecommendedWatcher> {
    std::fs::create_dir_all(dir)?;
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res {
            if ev.paths.iter().any(|p| matches(p)) {
                // Receiver gone = app quit; nothing to do.
                let _ = tx.send(event());
            }
        }
    })?;
    watcher.watch(dir, RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn watcher_reports_atomic_save() {
        let dir = tempfile::tempdir().unwrap();
        let feed = dir.path().join("feed.md");
        std::fs::write(&feed, "- [ ] A\n").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let _watcher = spawn(&feed, tx).unwrap();
        std::thread::sleep(Duration::from_millis(300)); // let the watch settle
                                                        // The write path the whole app uses — temp file + rename:
        crate::feed::write::save_atomic(&crate::feed::parse::parse("- [x] A\n"), &feed).unwrap();
        let ev = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("expected a FeedChanged event");
        assert!(matches!(ev, crate::tui::AppEvent::FeedChanged));
    }

    #[test]
    fn watcher_ignores_sibling_files() {
        let dir = tempfile::tempdir().unwrap();
        let feed = dir.path().join("feed.md");
        std::fs::write(&feed, "- [ ] A\n").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let _watcher = spawn(&feed, tx).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        // macOS FSEvents replays events that predate the watch — the tempdir
        // creation and the initial feed.md write above both arrive here, and
        // both legitimately match. Drain them so the assertion judges only
        // what the sibling write produces.
        while rx.try_recv().is_ok() {}
        std::fs::write(dir.path().join("other.txt"), "noise").unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_err());
    }

    #[test]
    fn a_dir_watch_reports_matching_files_only() {
        let dir = tempfile::tempdir().unwrap();
        let threads = dir.path().join("threads");
        let (tx, rx) = std::sync::mpsc::channel();
        let _watcher = spawn_dir(
            &threads,
            |p| p.extension().is_some_and(|e| e == "json"),
            || AppEvent::ThreadsChanged,
            tx,
        )
        .unwrap();
        assert!(threads.is_dir(), "a missing dir is created");
        std::thread::sleep(Duration::from_millis(300));
        while rx.try_recv().is_ok() {}
        std::fs::write(threads.join("store.lock"), "").unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());
        crate::feed::write::write_atomic(&threads.join("fix-auth.json"), "{}").unwrap();
        let ev = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("expected a ThreadsChanged event");
        assert_eq!(ev, AppEvent::ThreadsChanged);
    }
}
