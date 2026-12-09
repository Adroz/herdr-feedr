//! The thread store (SPEC §10.1): one JSON file per thread in the threads
//! dir, archived threads in `archive/` beneath it.
//!
//! Every write holds one store-wide lock (`store.lock`, feedr's feed lock
//! module) from before the read until after the atomic rename: a batch
//! report writes many files, and an id must be unique across the live and
//! archive dirs. Readers don't lock. Nothing but the CLI writes these files.

use super::{Thread, Time};
use crate::config;
use crate::feed::lock::{self, FeedLock};
use crate::feed::write::write_atomic;
use anyhow::{anyhow, bail, Context, Result};
use std::path::{Path, PathBuf};

/// Overrides where the threads live (and `[threads] dir` in config.toml).
pub const DIR_ENV: &str = "FEEDR_THREADS_DIR";

/// The longest id [`slug`] makes, before any collision suffix.
const MAX_SLUG: usize = 32;
/// Words of the goal an id keeps.
const MAX_WORDS: usize = 5;

/// A thread file that didn't read: its id and why.
pub type Skipped = (String, anyhow::Error);

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Store { dir }
    }

    /// `FEEDR_THREADS_DIR` > `[threads] dir` > `<config dir>/threads`.
    pub fn from_env() -> Self {
        let config_dir = config::default_config_dir();
        let dir = std::env::var_os(DIR_ENV)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| config::load_threads_config(&config_dir).dir)
            .unwrap_or_else(|| config_dir.join("threads"));
        Store::new(dir)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn archive_dir(&self) -> PathBuf {
        self.dir.join("archive")
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    fn archive_path(&self, id: &str) -> PathBuf {
        self.archive_dir().join(format!("{id}.json"))
    }

    /// Take the store-wide write lock.
    pub fn lock(&self) -> Result<FeedLock> {
        Ok(lock::acquire(
            &self.dir.join("store"),
            lock::timeout_from_env(),
        )?)
    }

    /// Read thread `id`, live or archived.
    pub fn load(&self, id: &str) -> Result<Thread> {
        if !is_id(id) {
            bail!("no thread {id}");
        }
        for path in [self.path(id), self.archive_path(id)] {
            match std::fs::read_to_string(&path) {
                Ok(text) => {
                    return serde_json::from_str(&text)
                        .with_context(|| format!("cannot read thread file {}", path.display()))
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(anyhow!("cannot read {}: {e}", path.display())),
            }
        }
        bail!("no thread {id}")
    }

    /// Whether thread `id` sits in the archive.
    pub fn is_archived(&self, id: &str) -> bool {
        is_id(id) && self.archive_path(id).exists()
    }

    /// Write `thread` to the live dir. The caller holds [`Self::lock`]. An
    /// archived thread is refused: writing it would put a second copy in
    /// the live dir.
    pub fn save(&self, _lock: &FeedLock, thread: &Thread) -> Result<()> {
        if self.is_archived(&thread.id) {
            bail!(
                "thread {} is archived; archived threads don't change",
                thread.id
            );
        }
        let text = serde_json::to_string_pretty(thread)? + "\n";
        write_atomic(&self.path(&thread.id), &text)
    }

    /// Every live (not archived) thread, by id. A file that doesn't parse
    /// is warned about and skipped, so one bad file can't hide the rest.
    pub fn list_live(&self) -> Result<Vec<Thread>> {
        let (out, skipped) = self.load_live()?;
        for (id, e) in skipped {
            eprintln!("feedr: warning: skipping thread {id}: {e:#}");
        }
        Ok(out)
    }

    /// Every live thread that reads, and the id and error of each that
    /// doesn't, for callers that can't print to stderr (the threads pane).
    pub fn load_live(&self) -> Result<(Vec<Thread>, Vec<Skipped>)> {
        let mut out = Vec::new();
        let mut skipped = Vec::new();
        for id in ids_in(&self.dir)? {
            match self.load(&id) {
                Ok(t) => out.push(t),
                Err(e) => skipped.push((id, e)),
            }
        }
        Ok((out, skipped))
    }

    /// Every archived thread that reads, and the id and error of each that
    /// doesn't. Archived threads still own their evidence (SPEC §10.6).
    pub fn load_archived(&self) -> Result<(Vec<Thread>, Vec<Skipped>)> {
        let mut out = Vec::new();
        let mut skipped = Vec::new();
        for id in ids_in(&self.archive_dir())? {
            match self.load(&id) {
                Ok(t) => out.push(t),
                Err(e) => skipped.push((id, e)),
            }
        }
        Ok((out, skipped))
    }

    /// Every thread, live then archived; a file that doesn't read is
    /// warned about and skipped.
    pub fn list_all(&self) -> Result<Vec<Thread>> {
        let mut out = self.list_live()?;
        let (archived, skipped) = self.load_archived()?;
        for (id, e) in skipped {
            eprintln!("feedr: warning: skipping archived thread {id}: {e:#}");
        }
        out.extend(archived);
        Ok(out)
    }

    /// A new id for `goal`: its [`slug`], with `-2`, `-3`, … added when a
    /// live or archived thread already has it. The caller holds the lock.
    pub fn new_id(&self, _lock: &FeedLock, goal: &str) -> Result<String> {
        let mut taken = ids_in(&self.dir)?;
        taken.extend(ids_in(&self.archive_dir())?);
        let base = slug(goal);
        if !taken.contains(&base) {
            return Ok(base);
        }
        Ok((2..)
            .map(|n| format!("{base}-{n}"))
            .find(|id| !taken.contains(id))
            .expect("an unbounded range always has a free id"))
    }

    /// Move every live done or parked thread whose final report is `before`
    /// it into the archive, and return their ids. The caller holds the lock.
    pub fn archive_finished(
        &self,
        _lock: &FeedLock,
        before: impl Fn(Time) -> bool,
    ) -> Result<Vec<String>> {
        let mut moved = Vec::new();
        for t in self.list_live()? {
            let Some(at) = finished_at(&t) else { continue };
            if !before(at) {
                continue;
            }
            let to = self.archive_path(&t.id);
            std::fs::create_dir_all(self.archive_dir())?;
            std::fs::rename(self.path(&t.id), &to)
                .with_context(|| format!("cannot move thread {} to {}", t.id, to.display()))?;
            moved.push(t.id);
        }
        Ok(moved)
    }

    /// Live threads that hold `session` as evidence.
    #[allow(dead_code)] // for the hooks and liveness (SPEC §10.4-5)
    pub fn threads_for_session(&self, session: &crate::feed::AgentRef) -> Result<Vec<Thread>> {
        let ev = super::Evidence::Session(session.clone());
        Ok(self
            .list_live()?
            .into_iter()
            .filter(|t| t.evidence.iter().any(|a| a.evidence == ev))
            .collect())
    }
}

/// When a done or parked thread finished: the time of its final report.
pub fn finished_at(t: &Thread) -> Option<Time> {
    t.claim().filter(|c| c.state.is_final()).map(|c| c.at)
}

/// The ids of the thread files directly in `dir`; none when it's missing.
fn ids_in(dir: &Path) -> Result<Vec<String>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => bail!("cannot read {}: {e}", dir.display()),
    };
    let mut ids: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let id = name.strip_suffix(".json")?;
            is_id(id).then(|| id.to_string())
        })
        .collect();
    ids.sort();
    Ok(ids)
}

/// Ids are lower-case ASCII letters, digits and `-`, so they are safe as file
/// names and as herdr metadata token values.
fn is_id(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A short id from a goal: the first few words, lower-case ASCII, joined by
/// `-`, at most [`MAX_SLUG`] chars (cut at a word). `thread` when the goal
/// has no letters or digits.
pub fn slug(goal: &str) -> String {
    let words: Vec<String> = goal
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(MAX_WORDS)
        .map(str::to_ascii_lowercase)
        .collect();
    let mut out = String::new();
    for w in words {
        let extra = if out.is_empty() { w.len() } else { w.len() + 1 };
        if out.len() + extra > MAX_SLUG {
            if out.is_empty() {
                out = w[..MAX_SLUG].to_string();
            }
            break;
        }
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(&w);
    }
    if out.is_empty() {
        "thread".to_string()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slug_keeps_the_first_words_in_lower_case() {
        assert_eq!(
            slug("Fix the auth redirect loop in login"),
            "fix-the-auth-redirect-loop"
        );
        assert_eq!(slug("  Ship v2: the API!  "), "ship-v2-the-api");
    }

    #[test]
    fn a_slug_is_cut_at_a_word_to_stay_short() {
        let s = slug("Internationalisation of everything everywhere");
        assert_eq!(s, "internationalisation-of");
        assert!(s.len() <= MAX_SLUG);
        assert_eq!(slug(&"x".repeat(40)).len(), MAX_SLUG);
    }

    #[test]
    fn a_goal_with_no_ascii_words_gets_a_plain_id() {
        assert_eq!(slug("—!?"), "thread");
        assert_eq!(slug("Café déjà vu"), "caf-d-j-vu");
    }

    #[test]
    fn ids_never_hold_path_characters() {
        assert!(!is_id("../x"));
        assert!(!is_id("a/b"));
        assert!(!is_id(""));
        assert!(is_id("fix-auth-2"));
    }
}
