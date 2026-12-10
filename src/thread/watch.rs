//! `feedr thread watch` (SPEC §10.10): thread events and herdr agent
//! status changes as NDJSON on stdout, for the overseer.
//!
//! Thread events come from the threads dir: each change is diffed against
//! the log entries already seen, so only entries written after the watch
//! started stream. Agent events come from feedr's herdr event thread
//! (`socket::spawn_event_thread`), diffed against the last status seen per
//! pane. Nothing here asks an agent anything.

use super::store::Store;
use super::{ClaimedState, Entry, Thread};
use crate::tui::socket::{self, AgentInfo, AgentStatus};
use crate::tui::AppEvent;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

/// How often the threads dir is re-read with no change reported, in case
/// the file watcher missed one.
const RESCAN: Duration = Duration::from_secs(2);

/// What the watch has seen so far, and the diffs that turn new state into
/// events.
#[derive(Default)]
pub struct Watcher {
    /// Log entries seen per thread id.
    seen: HashMap<String, usize>,
    /// The live threads, for mapping sessions to threads.
    threads: Vec<Thread>,
    /// herdr's agents by pane id.
    agents: HashMap<String, AgentInfo>,
    /// `seen` holds a good read. Until it does, the next good read is
    /// history, not news. `Default` leaves it false: see [`Watcher::start`].
    primed: bool,
}

impl Watcher {
    /// A watcher that counts everything in `threads` as already seen.
    pub fn new(threads: Vec<Thread>) -> Self {
        Watcher {
            seen: threads
                .iter()
                .map(|t| (t.id.clone(), t.log.len()))
                .collect(),
            threads,
            agents: HashMap::new(),
            primed: true,
        }
    }

    /// A watcher for the threads the watch found at its start, or, when
    /// that read failed, one that takes the first good read as history.
    pub fn start(threads: Option<Vec<Thread>>) -> Self {
        threads.map_or_else(Self::default, Self::new)
    }

    /// The events for every log entry written since the last call.
    pub fn on_threads(&mut self, mut threads: Vec<Thread>) -> Vec<Value> {
        threads.sort_by(|a, b| a.id.cmp(&b.id));
        if !self.primed {
            *self = Watcher {
                agents: std::mem::take(&mut self.agents),
                ..Watcher::new(threads)
            };
            return Vec::new();
        }
        let mut out = Vec::new();
        // A thread missing from this read (half-written, or moved to the
        // archive) keeps its count, so it never replays if it reads again.
        // The counts outlive archived threads: one small entry each.
        let mut seen = self.seen.clone();
        for t in &threads {
            let from = self.seen.get(&t.id).copied().unwrap_or(0);
            // A log never shrinks; if it did, the file was replaced, and
            // replaying it would repeat old claims.
            let from = if from > t.log.len() {
                t.log.len()
            } else {
                from
            };
            for entry in t.log[from..].iter().filter_map(|e| e.known()) {
                out.extend(self.thread_events(t, entry));
            }
            seen.insert(t.id.clone(), t.log.len());
        }
        self.seen = seen;
        self.threads = threads;
        out
    }

    fn thread_events(&self, t: &Thread, s: &super::Stamped) -> Vec<Value> {
        let head = |event: &str| {
            json!({
                "event": event,
                "thread": t.id,
                "at": s.at,
                "by": s.by,
            })
        };
        match &s.entry {
            Entry::Report { state, .. } => {
                let mut report = serde_json::to_value(s).unwrap_or_default();
                if let Value::Object(m) = &mut report {
                    m.remove("kind");
                    m.insert("event".into(), "report".into());
                    m.insert("thread".into(), t.id.clone().into());
                }
                let mut v = vec![report];
                if *state == ClaimedState::ReadyToClose {
                    let mut claim = head("ready_to_close");
                    self.add_sessions(t, &mut claim);
                    v.push(claim);
                }
                v
            }
            Entry::Confirm => {
                let mut confirm = head("confirm");
                self.add_sessions(t, &mut confirm);
                vec![confirm]
            }
            _ => Vec::new(),
        }
    }

    /// The thread's attached sessions, newest first, and the live panes
    /// herdr has for them, so the overseer knows where to prompt.
    fn add_sessions(&self, t: &Thread, v: &mut Value) {
        let sessions = t.sessions();
        let mut agents: Vec<&AgentInfo> = self
            .agents
            .values()
            .filter(|a| sessions.iter().any(|s| *s == a.session()))
            .collect();
        agents.sort_by(|a, b| a.pane_id.cmp(&b.pane_id));
        v["sessions"] = sessions.iter().map(|s| s.to_string()).collect();
        v["agents"] = agents
            .into_iter()
            .map(|a| {
                json!({
                    "session": a.session().to_string(),
                    "pane_id": a.pane_id,
                    "status": a.status.as_str(),
                })
            })
            .collect();
    }

    /// The threads that hold `a`'s session as evidence.
    fn threads_of(&self, a: &AgentInfo) -> Vec<String> {
        self.threads
            .iter()
            .filter(|t| t.sessions().iter().any(|s| *s == a.session()))
            .map(|t| t.id.clone())
            .collect()
    }

    fn status_event(&self, a: &AgentInfo, previous: Option<AgentStatus>) -> Value {
        json!({
            "event": "agent_status",
            "pane_id": a.pane_id,
            "session": a.session().to_string(),
            "status": a.status.as_str(),
            "previous": previous.map(AgentStatus::as_str),
            "threads": self.threads_of(a),
        })
    }

    /// A full agent list from herdr: an event for each agent whose status
    /// is new or changed, and `agent_gone` for each that left.
    pub fn on_agents(&mut self, agents: Vec<AgentInfo>) -> Vec<Value> {
        let mut out = Vec::new();
        let mut next = HashMap::new();
        let mut sorted = agents;
        sorted.sort_by(|a, b| a.pane_id.cmp(&b.pane_id));
        for a in sorted {
            let prev = self.agents.get(&a.pane_id);
            let same_agent = prev.is_some_and(|p| p.session_id == a.session_id);
            if !same_agent || prev.map(|p| p.status) != Some(a.status) {
                let previous = prev.filter(|_| same_agent).map(|p| p.status);
                out.push(self.status_event(&a, previous));
            }
            next.insert(a.pane_id.clone(), a);
        }
        let mut gone: Vec<&AgentInfo> = self
            .agents
            .values()
            .filter(|a| {
                next.get(&a.pane_id)
                    .is_none_or(|n| n.session_id != a.session_id)
            })
            .collect();
        gone.sort_by(|a, b| a.pane_id.cmp(&b.pane_id));
        for a in gone {
            out.push(json!({
                "event": "agent_gone",
                "pane_id": a.pane_id,
                "session": a.session().to_string(),
                "threads": self.threads_of(a),
            }));
        }
        self.agents = next;
        out
    }

    /// One pane's status, pushed by herdr. A pane not in the last agent
    /// list is left to the next resync.
    pub fn on_status(&mut self, pane_id: &str, status: AgentStatus) -> Vec<Value> {
        let Some(a) = self.agents.get(pane_id) else {
            return Vec::new();
        };
        if a.status == status {
            return Vec::new();
        }
        let previous = a.status;
        let mut a = a.clone();
        a.status = status;
        let ev = self.status_event(&a, Some(previous));
        self.agents.insert(pane_id.to_string(), a);
        vec![ev]
    }
}

/// Where retro findings queue up: `[threads] findings_queue`, else
/// `findings.md` in the threads dir.
pub fn findings_queue(store: &Store) -> PathBuf {
    crate::config::load_threads_config(&crate::config::default_config_dir())
        .findings_queue
        .unwrap_or_else(|| store.dir().join("findings.md"))
}

/// Run the watch until stdout closes.
pub fn run(store: &Store) -> Result<()> {
    let (tx, rx) = mpsc::channel();
    // Watch first, then read the baseline, so no write falls between.
    let _watcher = crate::tui::watch::spawn_dir(
        store.dir(),
        |p| p.extension().is_some_and(|e| e == "json"),
        || AppEvent::ThreadsChanged,
        tx.clone(),
    )?;
    socket::spawn_event_thread(socket::socket_path_from_env(), tx);
    let mut watcher = Watcher::start(read_threads(store));
    let mut out = std::io::stdout().lock();
    let hello = json!({
        "event": "watching",
        "threads_dir": store.dir(),
        "findings_queue": findings_queue(store),
    });
    if emit(&mut out, &[hello]).is_err() {
        return Ok(());
    }
    pump(store, &rx, &mut out, &mut watcher, RESCAN);
    Ok(())
}

/// Every live thread that reads; the rest are skipped quietly, as the
/// threads pane skips them (a half-written file reads next time). `None`
/// when the threads dir itself can't be read: that is no news, not an
/// empty dir.
fn read_threads(store: &Store) -> Option<Vec<Thread>> {
    store.load_live().ok().map(|(t, _)| t)
}

/// Turn app events into NDJSON lines until the channel closes or a write
/// fails (the reader went away).
fn pump(
    store: &Store,
    rx: &Receiver<AppEvent>,
    out: &mut dyn Write,
    watcher: &mut Watcher,
    rescan: Duration,
) {
    loop {
        let events = match rx.recv_timeout(rescan) {
            Ok(AppEvent::ThreadsChanged) | Err(RecvTimeoutError::Timeout) => {
                read_threads(store).map_or_else(Vec::new, |ts| watcher.on_threads(ts))
            }
            Ok(AppEvent::Agents(agents)) => watcher.on_agents(agents),
            Ok(AppEvent::AgentStatus { pane_id, status }) => watcher.on_status(&pane_id, status),
            Ok(_) => Vec::new(),
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if emit(out, &events).is_err() {
            return;
        }
    }
}

fn emit(out: &mut dyn Write, events: &[Value]) -> std::io::Result<()> {
    for ev in events {
        writeln!(out, "{ev}")?;
        out.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::fake_socket::FakeHerdrSocket;

    fn agent(pane: &str, session: &str, status: AgentStatus) -> AgentInfo {
        AgentInfo {
            pane_id: pane.into(),
            kind: "claude".into(),
            session_id: session.into(),
            status,
        }
    }

    fn thread_with_session(id: &str, session: &str) -> Thread {
        let now: super::super::Time = "2026-12-09T10:00:00+11:00".parse().unwrap();
        let mut t = Thread::new(id.into(), "goal".into(), now);
        let by = super::super::Author::Session(crate::feed::AgentRef {
            kind: "claude".into(),
            id: session.into(),
        });
        t.attach(
            super::super::Evidence::Session(crate::feed::AgentRef {
                kind: "claude".into(),
                id: session.into(),
            }),
            now,
            &by,
        );
        t
    }

    #[test]
    fn the_first_agent_list_streams_every_agent_with_its_threads() {
        let mut w = Watcher::new(vec![thread_with_session("fix-auth", "abc")]);

        let evs = w.on_agents(vec![
            agent("w1:p7", "abc", AgentStatus::Working),
            agent("w1:p8", "xyz", AgentStatus::Idle),
        ]);

        assert_eq!(
            evs,
            vec![
                json!({"event": "agent_status", "pane_id": "w1:p7", "session": "claude:abc",
                       "status": "working", "previous": null, "threads": ["fix-auth"]}),
                json!({"event": "agent_status", "pane_id": "w1:p8", "session": "claude:xyz",
                       "status": "idle", "previous": null, "threads": []}),
            ]
        );
    }

    #[test]
    fn a_resync_streams_only_changes_and_agents_that_left() {
        let mut w = Watcher::new(vec![]);
        w.on_agents(vec![
            agent("w1:p7", "abc", AgentStatus::Working),
            agent("w1:p8", "xyz", AgentStatus::Idle),
        ]);

        let evs = w.on_agents(vec![agent("w1:p7", "abc", AgentStatus::Idle)]);

        assert_eq!(
            evs,
            vec![
                json!({"event": "agent_status", "pane_id": "w1:p7", "session": "claude:abc",
                       "status": "idle", "previous": "working", "threads": []}),
                json!({"event": "agent_gone", "pane_id": "w1:p8", "session": "claude:xyz",
                       "threads": []}),
            ]
        );
    }

    #[test]
    fn a_pushed_status_streams_when_it_changes_only() {
        let mut w = Watcher::new(vec![]);
        w.on_agents(vec![agent("w1:p7", "abc", AgentStatus::Working)]);

        assert!(w.on_status("w1:p7", AgentStatus::Working).is_empty());
        assert!(w.on_status("w1:p9", AgentStatus::Done).is_empty());
        let evs = w.on_status("w1:p7", AgentStatus::Done);

        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0]["status"], "done");
        assert_eq!(evs[0]["previous"], "working");
    }

    #[test]
    fn a_ready_to_close_claim_names_the_live_pane_of_its_session() {
        let mut t = thread_with_session("fix-auth", "abc");
        let mut w = Watcher::new(vec![t.clone()]);
        w.on_agents(vec![agent("w1:p7", "abc", AgentStatus::Idle)]);
        let by = t.evidence[0].attached_by.clone();
        let now = t.created_at;
        t.push(
            now,
            &by,
            Entry::Report {
                state: ClaimedState::ReadyToClose,
                waiting_on: None,
                progress: None,
                next: None,
                evidence: vec![],
                reason: None,
            },
        );

        let evs = w.on_threads(vec![t]);

        assert_eq!(evs[1]["event"], "ready_to_close");
        assert_eq!(
            evs[1]["agents"],
            json!([{"session": "claude:abc", "pane_id": "w1:p7", "status": "idle"}])
        );
    }

    fn push_report(t: &mut Thread, state: ClaimedState) {
        let by = t.evidence[0].attached_by.clone();
        let now = t.created_at;
        t.push(
            now,
            &by,
            Entry::Report {
                state,
                waiting_on: None,
                progress: None,
                next: None,
                evidence: vec![],
                reason: None,
            },
        );
    }

    #[test]
    fn a_thread_missing_from_one_read_does_not_replay_its_history() {
        let mut t = thread_with_session("fix-auth", "abc");
        push_report(&mut t, ClaimedState::ReadyToClose);
        let mut w = Watcher::new(vec![t.clone()]);

        // A read that misses the thread (a half-written file, say).
        assert!(w.on_threads(vec![]).is_empty());
        push_report(&mut t, ClaimedState::AgentWorking);
        let evs = w.on_threads(vec![t]);

        assert_eq!(evs.len(), 1, "{evs:?}");
        assert_eq!(evs[0]["state"], "agent-working");
    }

    #[test]
    fn after_a_failed_first_read_the_first_good_read_is_history() {
        let mut t = thread_with_session("fix-auth", "abc");
        push_report(&mut t, ClaimedState::ReadyToClose);
        let mut w = Watcher::start(None);

        assert!(w.on_threads(vec![t.clone()]).is_empty());
        push_report(&mut t, ClaimedState::AgentWorking);
        let evs = w.on_threads(vec![t]);

        assert_eq!(evs.len(), 1, "{evs:?}");
        assert_eq!(evs[0]["state"], "agent-working");
    }

    #[test]
    fn a_failed_read_is_not_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-a-dir");
        std::fs::write(&file, "").unwrap();
        assert!(read_threads(&Store::new(file)).is_none());
        let empty = read_threads(&Store::new(dir.path().to_path_buf()));
        assert_eq!(empty.map(|ts| ts.len()), Some(0));
    }

    /// A writer whose flush fails once it holds `n` lines, so `pump` stops like it does
    /// when the overseer closes the pipe.
    struct Lines {
        lines: Vec<String>,
        n: usize,
        buf: Vec<u8>,
    }

    impl Write for Lines {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.buf.extend_from_slice(b);
            while let Some(i) = self.buf.iter().position(|&c| c == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=i).collect();
                self.lines
                    .push(String::from_utf8_lossy(&line).trim().to_string());
            }
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            if self.lines.len() >= self.n {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            Ok(())
        }
    }

    #[test]
    fn herdr_status_pushes_reach_the_stream_over_the_socket() {
        let fake = FakeHerdrSocket::start();
        fake.reply(
            "agent.list",
            json!({"agents": [{"pane_id": "w1:p7", "agent": "claude", "agent_status": "working",
                               "agent_session": {"value": "abc"}}]}),
        );
        let (tx, rx) = mpsc::channel();
        socket::spawn_event_thread(fake.path().to_path_buf(), tx);
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let mut w = Watcher::new(vec![]);
        let pusher = std::thread::spawn(move || {
            fake.wait_for_subscriptions(1);
            fake.push(json!({"event": "pane.agent_status_changed", "data": {
                "agent": "claude", "agent_status": "idle", "pane_id": "w1:p7",
                "workspace_id": "w1"}}));
            fake
        });
        let mut out = Lines {
            lines: vec![],
            n: 2,
            buf: vec![],
        };

        pump(&store, &rx, &mut out, &mut w, Duration::from_secs(60));

        let _fake = pusher.join().unwrap();
        let evs: Vec<Value> = out
            .lines
            .iter()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(evs[0]["status"], "working");
        assert_eq!(evs[0]["previous"], Value::Null);
        assert_eq!(evs[1]["status"], "idle");
        assert_eq!(evs[1]["previous"], "working");
    }
}
