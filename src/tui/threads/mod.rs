//! The threads pane (SPEC §10.2): every open thread grouped by state, and a
//! recall card for one thread.
//!
//! [`ThreadsPanel`] is a component the sidebar app hosts (`App::threads`):
//! it reads the thread store, keeps its own cursor and collapsed groups, and
//! turns keys into [`ThreadAction`]s. `feedr threads` runs the sidebar loop
//! with a panel in place of the feed; [`view`] draws it.

pub mod runner;
pub mod view;

#[cfg(test)]
mod gate_tests;
#[cfg(test)]
mod tests;

use crate::config::SidebarConfig;
use crate::thread::facts::FactsCache;
use crate::thread::live::Live;
use crate::thread::matching::{self, IgnoreList, Owners, Unclaimed};
use crate::thread::priorities::Priorities;
use crate::thread::resolve::{self, Context, Resolved};
use crate::thread::store::Store;
use crate::thread::tokens::{self, Tokens};
use crate::thread::{Claim, ClaimedState, Evidence, Thread, Time};
use crate::tui::app::App;
use crate::tui::socket::{AgentInfo, Herdr};
use crate::tui::AppEvent;
use crossterm::event::{Event, KeyCode, KeyEventKind, MouseButton, MouseEventKind};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// The groups, in the order the pane shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    NeedsYou,
    ReadyToClose,
    WaitingOnOthers,
    AgentWorking,
    Parked,
    /// Evidence no thread owns (SPEC §10.6).
    Unclaimed,
}

impl Group {
    pub const ORDER: [Group; 6] = [
        Group::NeedsYou,
        Group::ReadyToClose,
        Group::WaitingOnOthers,
        Group::AgentWorking,
        Group::Parked,
        Group::Unclaimed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Group::NeedsYou => "Needs you",
            Group::ReadyToClose => "Ready to close",
            Group::WaitingOnOthers => "Waiting on others",
            Group::AgentWorking => "Agent working",
            Group::Parked => "Parked",
            Group::Unclaimed => "Unclaimed evidence",
        }
    }

    /// The quiet groups start collapsed.
    fn starts_collapsed(self) -> bool {
        matches!(self, Group::AgentWorking | Group::Parked | Group::Unclaimed)
    }

    /// The group a shown state lands in; done threads are not listed.
    fn of(state: ClaimedState) -> Option<Group> {
        match state {
            ClaimedState::WaitingOnMe => Some(Group::NeedsYou),
            ClaimedState::ReadyToClose => Some(Group::ReadyToClose),
            ClaimedState::WaitingOnOthers => Some(Group::WaitingOnOthers),
            ClaimedState::AgentWorking => Some(Group::AgentWorking),
            ClaimedState::Parked => Some(Group::Parked),
            ClaimedState::Done => None,
        }
    }
}

/// What a key asks the pane to do. The whole key map is fixed here (SPEC
/// §10.2); [`built`] says which actions work yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadAction {
    Up,
    Down,
    /// Jump to the next group header.
    NextGroup,
    /// Enter: toggle a group on its header, open the card on a thread.
    Open,
    /// Esc: leave the card.
    Back,
    Quit,
    /// `g`: go to the thread's session (SPEC §10.4).
    Goto,
    /// `r`: re-pull the thread's facts (SPEC §10.3).
    Repull,
    /// `o`: open the thread's PR (SPEC §10.3).
    OpenPr,
    /// `a`: attach unclaimed evidence to a thread (SPEC §10.6).
    Attach,
    /// `d`: dismiss unclaimed evidence (SPEC §10.6).
    Dismiss,
    /// `c`: confirm a thread ready to close, after a y/n (SPEC §10.9).
    Confirm,
    /// `p`: prompt the thread's agent (reserved for steering).
    Prompt,
    /// `s`: start a session on the thread (reserved for steering).
    StartSession,
    /// `R`: refresh the thread's narrative (reserved for steering).
    Refresh,
}

/// Whether `a` works yet. An action that isn't built is left out of the
/// key hints and its key does nothing. Each feature flips its own line.
pub fn built(a: ThreadAction) -> bool {
    use ThreadAction::*;
    match a {
        Up | Down | NextGroup | Open | Back | Quit => true,
        Goto | Repull | OpenPr => true,
        Attach | Dismiss | Confirm => true,
        Prompt | StartSession | Refresh => false,
    }
}

/// The card's key hints, in the order they are shown: only built keys.
/// `a` and `d` act on unclaimed evidence, not threads: [`UNCLAIMED_HINT`].
/// `c` is hinted only when the card's thread can be confirmed.
pub fn hints(confirmable: bool) -> Vec<&'static str> {
    use ThreadAction::*;
    [
        (Goto, "g go to session"),
        (Repull, "r re-pull"),
        (OpenPr, "o open PR"),
        (Confirm, "c confirm"),
        (Prompt, "p prompt"),
        (StartSession, "s start session"),
        (Refresh, "R refresh"),
    ]
    .into_iter()
    .filter(|(a, _)| built(*a) && (*a != Confirm || confirmable))
    .map(|(_, h)| h)
    .collect()
}

/// The fixed key map. Release events are ignored.
pub fn translate(ev: &Event) -> Option<ThreadAction> {
    use ThreadAction::*;
    let Event::Key(k) = ev else { return None };
    if k.kind == KeyEventKind::Release {
        return None;
    }
    Some(match k.code {
        KeyCode::Up | KeyCode::Char('k') => Up,
        KeyCode::Down | KeyCode::Char('j') => Down,
        KeyCode::Tab => NextGroup,
        KeyCode::Enter => Open,
        KeyCode::Esc | KeyCode::Backspace => Back,
        KeyCode::Char('q') => Quit,
        KeyCode::Char('g') => Goto,
        KeyCode::Char('r') => Repull,
        KeyCode::Char('o') => OpenPr,
        KeyCode::Char('a') => Attach,
        KeyCode::Char('d') => Dismiss,
        KeyCode::Char('c') => Confirm,
        KeyCode::Char('p') => Prompt,
        KeyCode::Char('s') => StartSession,
        KeyCode::Char('R') => Refresh,
        _ => return None,
    })
}

/// One open thread as the pane shows it.
pub struct Shown {
    pub thread: Thread,
    pub claim: Option<Claim>,
    pub resolved: Resolved,
    pub group: Group,
}

/// The hint under the open Unclaimed group.
pub const UNCLAIMED_HINT: &str = "a attach · d dismiss";

/// One line of the list: a group header, a thread (index into `shown`) or
/// a piece of unclaimed evidence (index into `unclaimed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Header(Group),
    Thread(usize),
    Evidence(usize),
}

/// `a`'s thread picker: the evidence to attach, and the open threads to
/// attach it to (ids, in list order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picker {
    pub evidence: Evidence,
    pub choices: Vec<String>,
    pub sel: usize,
}

/// What the cursor is on, kept by identity so a reload doesn't move it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Cursor {
    Header(Group),
    Thread(String),
    Evidence(Evidence),
}

pub struct ThreadsPanel {
    store: Store,
    /// Open threads, grouped in [`Group::ORDER`], newest report first.
    pub shown: Vec<Shown>,
    pub collapsed: HashSet<Group>,
    cursor: Option<Cursor>,
    /// The thread whose recall card is open.
    pub card: Option<String>,
    /// First card line shown, when the card is taller than the pane.
    pub card_scroll: usize,
    /// Thread files that don't read, shown at the foot of the list.
    pub skipped: usize,
    pub error: Option<String>,
    /// The priorities list (SPEC §10.11), re-read on every reload. A list
    /// that doesn't read leaves every slug unknown.
    pub priorities_path: Option<PathBuf>,
    pub priorities: Priorities,
    /// A watched file changed; reload before the next draw.
    dirty: bool,
    /// The puller's facts cache, read with the threads (SPEC §10.3).
    pub facts: FactsCache,
    /// Evidence in the facts no thread owns and no dismissal hides
    /// (SPEC §10.6), newest activity first.
    pub unclaimed: Vec<Unclaimed>,
    /// `a`'s thread picker, when open.
    pub picker: Option<Picker>,
    /// The thread `c` is asking to confirm, while its y/n is shown.
    pub confirming: Option<String>,
    runner: Box<dyn runner::ThreadRunner>,
    /// herdr's agents and when each session was last seen working
    /// (SPEC §10.4). Kept across a socket drop, so the history survives.
    live: Live,
    /// Whether herdr is answering. When it isn't, liveness is unknown and
    /// no liveness rule applies.
    live_known: bool,
    /// When the shown states were last resolved: they are resolved again
    /// every minute, as stale rules depend on the time.
    resolved_at: Option<Time>,
    /// The tokens last reported per pane, and when every pane was last
    /// reported (SPEC §10.4).
    pushed: HashMap<String, Tokens>,
    pushed_at: Option<Time>,
    /// The outcome of the last `g`, shown until the next key.
    pub notice: Option<String>,
    /// The panel reads the store and pushes tokens only once started. The
    /// feed sidebar starts it when the stacked panel is first shown, so a
    /// feed-only user never gets a threads dir (SPEC §10.13).
    started: bool,
    /// Where [`Self::start`] sends file changes, when it should watch.
    watch_tx: Option<std::sync::mpsc::Sender<AppEvent>>,
    watchers: Vec<notify::RecommendedWatcher>,
}

/// How often the shown states are resolved again with no file change.
const RESOLVE_EVERY: chrono::Duration = chrono::Duration::minutes(1);

impl ThreadsPanel {
    pub fn new(store: Store) -> Self {
        ThreadsPanel {
            store,
            shown: Vec::new(),
            collapsed: Group::ORDER
                .into_iter()
                .filter(|g| g.starts_collapsed())
                .collect(),
            cursor: None,
            card: None,
            card_scroll: 0,
            skipped: 0,
            error: None,
            priorities_path: None,
            priorities: Priorities::default(),
            dirty: true,
            facts: FactsCache::default(),
            unclaimed: Vec::new(),
            picker: None,
            confirming: None,
            runner: Box::new(runner::ProcessRunner),
            live: Live::default(),
            live_known: false,
            resolved_at: None,
            pushed: HashMap::new(),
            pushed_at: None,
            notice: None,
            started: true,
            watch_tx: None,
            watchers: Vec::new(),
        }
    }

    /// Wait for [`Self::start`] before reading the store, then watch the
    /// panel's files, sending their changes to `tx`.
    pub fn deferred(mut self, tx: std::sync::mpsc::Sender<AppEvent>) -> Self {
        self.started = false;
        self.watch_tx = Some(tx);
        self
    }

    /// Start reading the store, and watching it if [`Self::deferred`] said
    /// to. A dir that can't be watched leaves the panel unwatched; it still
    /// resolves again every minute.
    pub fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        self.dirty = true;
        if let Some(tx) = self.watch_tx.take() {
            self.watchers =
                watch(self.store.dir(), self.priorities_path.as_deref(), &tx).unwrap_or_default();
        }
    }

    /// herdr's latest agents, or `None` when its socket went down.
    pub fn set_agents<'a>(
        &mut self,
        agents: Option<impl IntoIterator<Item = &'a AgentInfo>>,
        now: Time,
    ) {
        self.live_known = agents.is_some();
        if let Some(a) = agents {
            self.live.update(a, now);
        }
        self.dirty = true;
    }

    /// `g` (SPEC §10.4): what `feedr thread goto` does, for the thread the
    /// card shows or the cursor is on. A failure is left in `notice`.
    pub fn goto(&mut self, herdr: &mut dyn Herdr) {
        let Some(s) = self.target() else { return };
        let live = self.live_known.then_some(&self.live);
        self.notice = crate::thread::goto::goto(&s.thread, live, herdr)
            .err()
            .map(|e| format!("{e:#}"));
    }

    /// Report thread tokens on agent panes (SPEC §10.4): a pane whose
    /// tokens changed at once, and every pane again each
    /// [`tokens::REFRESH`], inside herdr's 24 h TTL. Best effort.
    pub fn sync_tokens(&mut self, herdr: &mut dyn Herdr, now: Time) {
        if !self.started || !self.live_known {
            return;
        }
        let shown: Vec<(&Thread, ClaimedState)> = self
            .shown
            .iter()
            .map(|s| (&s.thread, s.resolved.state))
            .collect();
        let plan = tokens::plan(&shown, &self.live);
        let all = self.pushed_at.is_none_or(|at| now - at >= tokens::REFRESH);
        let due: Vec<_> = plan
            .into_iter()
            .filter(|p| all || self.pushed.get(&p.pane_id) != Some(&p.tokens))
            .collect();
        if all {
            self.pushed_at = Some(now);
        }
        if due.is_empty() {
            return;
        }
        let _ = tokens::push(herdr, &due);
        for p in due {
            self.pushed.insert(p.pane_id, p.tokens);
        }
    }

    /// Run the keys' commands through `r` (tests record them).
    #[cfg(test)]
    pub fn with_runner(mut self, r: Box<dyn runner::ThreadRunner>) -> Self {
        self.runner = r;
        self
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Re-read the store if a watched file changed since the last read.
    pub fn reload_if_dirty(&mut self, now: Time) {
        if !self.started {
            return;
        }
        let old = self.resolved_at.is_some_and(|at| now - at >= RESOLVE_EVERY);
        if self.dirty || old {
            self.dirty = false;
            self.reload(now);
        }
    }

    /// Re-read every live thread and resolve its state at `now`. A read
    /// error keeps what was shown and reports it.
    pub fn reload(&mut self, now: Time) {
        let (mut threads, skipped) = match self.store.load_live() {
            Ok(x) => x,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                return;
            }
        };
        self.error = None;
        self.skipped = skipped.len();
        self.priorities = Priorities::read_or_empty(self.priorities_path.as_deref());
        self.facts = match FactsCache::load(self.store.dir()) {
            Ok(f) => f,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                FactsCache::default()
            }
        };
        self.unclaimed = self.load_unclaimed(&mut threads);
        self.resolved_at = Some(now);
        let ctx = Context {
            now,
            facts: &self.facts,
            live: self.live_known.then(|| self.live.clone()),
        };
        let mut shown: Vec<Shown> = threads
            .into_iter()
            .filter_map(|thread| {
                let resolved = resolve::resolve(&thread, &ctx);
                let group = Group::of(resolved.state)?;
                Some(Shown {
                    claim: thread.claim(),
                    thread,
                    resolved,
                    group,
                })
            })
            .collect();
        let rank = |g: Group| Group::ORDER.iter().position(|x| *x == g);
        shown.sort_by(|a, b| {
            rank(a.group)
                .cmp(&rank(b.group))
                .then(b.thread.last_at().cmp(&a.thread.last_at()))
                .then(a.thread.id.cmp(&b.thread.id))
        });
        self.shown = shown;
        if let Some(id) = &self.card {
            if !self.shown.iter().any(|s| &s.thread.id == id) {
                self.card = None;
            }
        }
        self.clamp_cursor();
    }

    /// The unclaimed evidence: the facts minus what any thread, live or
    /// archived, owns and what the ignore list hides. A file that doesn't
    /// read is reported and leaves the group empty.
    /// Also fills each live thread's [`Thread::joined`] from the same
    /// ownership.
    fn load_unclaimed(&mut self, live: &mut [Thread]) -> Vec<Unclaimed> {
        let found = (|| -> anyhow::Result<Vec<Unclaimed>> {
            let (mut all, _) = self.store.load_archived()?;
            all.extend(live.iter().cloned());
            matching::fill_joined(live, &all, &self.facts);
            let ignored = IgnoreList::load(self.store.dir())?;
            let owners = Owners::of(&all, &self.facts);
            Ok(matching::unclaimed(&owners, &self.facts, &ignored))
        })();
        found.unwrap_or_else(|e| {
            self.error = Some(format!("{e:#}"));
            Vec::new()
        })
    }

    /// The list's rows: each non-empty group's header, then its threads
    /// (or, for Unclaimed, its evidence) unless the group is collapsed.
    pub fn rows(&self) -> Vec<Row> {
        let mut out = Vec::new();
        for g in Group::ORDER {
            let members: Vec<Row> = if g == Group::Unclaimed {
                (0..self.unclaimed.len()).map(Row::Evidence).collect()
            } else {
                (0..self.shown.len())
                    .filter(|&i| self.shown[i].group == g)
                    .map(Row::Thread)
                    .collect()
            };
            if members.is_empty() {
                continue;
            }
            out.push(Row::Header(g));
            if !self.collapsed.contains(&g) {
                out.extend(members);
            }
        }
        out
    }

    pub fn count(&self, g: Group) -> usize {
        if g == Group::Unclaimed {
            return self.unclaimed.len();
        }
        self.shown.iter().filter(|s| s.group == g).count()
    }

    /// The index into [`Self::rows`] the cursor is on.
    pub fn selected(&self) -> Option<usize> {
        let rows = self.rows();
        let cur = self.cursor.as_ref()?;
        rows.iter().position(|r| self.cursor_of(*r) == *cur)
    }

    pub fn card_thread(&self) -> Option<&Shown> {
        let id = self.card.as_ref()?;
        self.shown.iter().find(|s| &s.thread.id == id)
    }

    fn cursor_of(&self, r: Row) -> Cursor {
        match r {
            Row::Header(g) => Cursor::Header(g),
            Row::Thread(i) => Cursor::Thread(self.shown[i].thread.id.clone()),
            Row::Evidence(i) => Cursor::Evidence(self.unclaimed[i].evidence.clone()),
        }
    }

    /// Keep the cursor on a row that exists: the first row when it has
    /// none, or when its thread or group is gone.
    fn clamp_cursor(&mut self) {
        let rows = self.rows();
        let ok = self
            .cursor
            .as_ref()
            .is_some_and(|c| rows.iter().any(|r| self.cursor_of(*r) == *c));
        if !ok {
            // A thread hidden by a collapse leaves the cursor on its header.
            let fallback = match &self.cursor {
                Some(Cursor::Thread(id)) => self
                    .shown
                    .iter()
                    .find(|s| &s.thread.id == id)
                    .map(|s| Cursor::Header(s.group)),
                Some(Cursor::Evidence(_)) if !self.unclaimed.is_empty() => {
                    Some(Cursor::Header(Group::Unclaimed))
                }
                _ => None,
            };
            self.cursor = fallback.or_else(|| rows.first().map(|r| self.cursor_of(*r)));
        }
    }

    fn move_to(&mut self, idx: usize) {
        let rows = self.rows();
        if let Some(r) = rows.get(idx) {
            self.cursor = Some(self.cursor_of(*r));
        }
    }

    /// Apply one action. Returns false when the action isn't built (the
    /// key does nothing).
    pub fn apply(&mut self, a: ThreadAction) -> bool {
        if !built(a) {
            return false;
        }
        if self.picker.is_some() {
            self.apply_picker(a);
            return true;
        }
        if matches!(a, ThreadAction::Repull | ThreadAction::OpenPr) {
            self.run_on_thread(a);
            return true;
        }
        if matches!(a, ThreadAction::Attach | ThreadAction::Dismiss) {
            self.run_on_evidence(a);
            return true;
        }
        if a == ThreadAction::Confirm {
            if let Some(s) = self.target().filter(|s| self.confirmable(s)) {
                self.confirming = Some(s.thread.id.clone());
            }
            return true;
        }
        let rows = self.rows();
        let sel = self.selected();
        if self.card.is_some() {
            match a {
                ThreadAction::Back | ThreadAction::Open => {
                    self.card = None;
                    self.card_scroll = 0;
                }
                ThreadAction::Up => self.card_scroll = self.card_scroll.saturating_sub(1),
                ThreadAction::Down => self.card_scroll += 1,
                _ => {}
            }
            return true;
        }
        match a {
            ThreadAction::Up => {
                if let Some(i) = sel {
                    self.move_to(i.saturating_sub(1));
                }
            }
            ThreadAction::Down => {
                if let Some(i) = sel {
                    self.move_to((i + 1).min(rows.len().saturating_sub(1)));
                }
            }
            ThreadAction::NextGroup => {
                if let Some(i) = sel {
                    let next = (i + 1..rows.len())
                        .chain(0..=i)
                        .find(|&j| matches!(rows[j], Row::Header(_)));
                    if let Some(j) = next {
                        self.move_to(j);
                    }
                }
            }
            ThreadAction::Open => match sel.map(|i| rows[i]) {
                Some(Row::Header(g)) => {
                    if !self.collapsed.remove(&g) {
                        self.collapsed.insert(g);
                    }
                    self.clamp_cursor();
                }
                Some(Row::Thread(i)) => {
                    let t = &self.shown[i].thread;
                    let id = t.id.clone();
                    // Opening the card is the human seeing a goal change.
                    if t.goal_change_unseen() {
                        self.runner.feedr(&["thread", "seen", &id]);
                    }
                    self.card = Some(id);
                    self.card_scroll = 0;
                }
                Some(Row::Evidence(_)) | None => {}
            },
            _ => {}
        }
        true
    }
}

impl ThreadsPanel {
    /// The thread a key acts on: the card's, else the one under the cursor.
    fn target(&self) -> Option<&Shown> {
        if self.card.is_some() {
            return self.card_thread();
        }
        match self.rows().get(self.selected()?)? {
            Row::Thread(i) => self.shown.get(*i),
            Row::Header(_) | Row::Evidence(_) => None,
        }
    }

    /// Whether `c` can confirm `s` now: it is in Ready to close, not
    /// confirmed since its newest report, and its gate lets `confirm`
    /// through (a passed, current round when it has a diff).
    pub fn confirmable(&self, s: &Shown) -> bool {
        let Some(now) = self.resolved_at else {
            return false;
        };
        let ctx = Context {
            now,
            facts: &self.facts,
            live: None,
        };
        s.group == Group::ReadyToClose
            && !crate::thread::gate::confirmed(&s.thread)
            && crate::thread::gate::gate_blocker(&s.thread, &ctx).is_none()
    }

    /// The y/n answer to `c`: `y` logs the confirm as the human, which the
    /// overseer acts on (SPEC §10.10); any other key cancels. A refusal
    /// (the thread moved on since the prompt) is left in `notice`.
    pub fn answer_confirm(&mut self, yes: bool, now: Time) {
        let Some(id) = self.confirming.take() else {
            return;
        };
        if !yes {
            return;
        }
        let ctx = Context {
            now,
            facts: &self.facts,
            live: None,
        };
        let done = crate::thread::gate::confirm(&self.store, &id, &ctx, &crate::thread::Author::Me);
        self.notice = done.err().map(|e| format!("{e:#}"));
        self.dirty = true;
    }

    /// `r`: `feedr thread pull <id>`. `o`: open the newest attached PR.
    fn run_on_thread(&mut self, a: ThreadAction) {
        let Some(s) = self.target() else { return };
        let id = s.thread.id.clone();
        let url = pr_url(&s.thread, &self.facts);
        match a {
            ThreadAction::Repull => self.runner.feedr(&["thread", "pull", &id]),
            ThreadAction::OpenPr => {
                if let Some(url) = url {
                    self.runner.open_url(&url);
                }
            }
            _ => {}
        }
    }
}

impl ThreadsPanel {
    /// `d`: `feedr thread dismiss <evidence>`. `a`: open the thread
    /// picker. Both only on an unclaimed row of the list.
    fn run_on_evidence(&mut self, a: ThreadAction) {
        if self.card.is_some() {
            return;
        }
        let rows = self.rows();
        let Some(Row::Evidence(i)) = self.selected().map(|i| rows[i]) else {
            return;
        };
        let ev = self.unclaimed[i].evidence.clone();
        match a {
            ThreadAction::Dismiss => self.runner.feedr(&["thread", "dismiss", &ev.to_string()]),
            ThreadAction::Attach => {
                let choices: Vec<String> = self.shown.iter().map(|s| s.thread.id.clone()).collect();
                if !choices.is_empty() {
                    self.picker = Some(Picker {
                        evidence: ev,
                        choices,
                        sel: 0,
                    });
                }
            }
            _ => {}
        }
    }

    /// Keys while the picker is open: move, Enter attaches with `feedr
    /// thread attach <id> <evidence>`, Esc cancels.
    fn apply_picker(&mut self, a: ThreadAction) {
        let Some(p) = self.picker.as_mut() else {
            return;
        };
        match a {
            ThreadAction::Up => p.sel = p.sel.saturating_sub(1),
            ThreadAction::Down => p.sel = (p.sel + 1).min(p.choices.len().saturating_sub(1)),
            ThreadAction::Back => self.picker = None,
            ThreadAction::Open => {
                let p = self.picker.take().expect("picker is open");
                let ev = p.evidence.to_string();
                self.runner
                    .feedr(&["thread", "attach", &p.choices[p.sel], &ev]);
            }
            _ => {}
        }
    }

    /// The listed thread with id `id`.
    pub fn shown_by_id(&self, id: &str) -> Option<&Shown> {
        self.shown.iter().find(|s| s.thread.id == id)
    }
}

/// The URL of the thread's newest attached PR, else of a PR it owns by
/// branch or join: the facts' URL when pulled, else the GitHub URL its
/// evidence spells.
pub fn pr_url(t: &Thread, facts: &FactsCache) -> Option<String> {
    let ev = t
        .evidence
        .iter()
        .rev()
        .map(|a| &a.evidence)
        .chain(t.joined.iter())
        .find(|e| matches!(e, Evidence::Pr { .. }))?;
    if let Some(url) = facts.get(ev).and_then(|e| e.url.clone()) {
        return Some(url);
    }
    match ev {
        Evidence::Pr { repo, number } => Some(format!("https://github.com/{repo}/pull/{number}")),
        _ => None,
    }
}

/// Route one terminal event to the app's threads panel, drawn in `area`.
/// A left click on the card's back control goes back to the list; other
/// mouse events do nothing.
pub fn handle_event(app: &mut App, ev: &Event, area: ratatui::layout::Rect) {
    if let Event::Mouse(m) = ev {
        let Some(panel) = app.threads.as_mut() else {
            return;
        };
        let inside = m.column >= area.x && m.row >= area.y;
        if m.kind == MouseEventKind::Down(MouseButton::Left)
            && inside
            && panel.card.is_some()
            && panel.picker.is_none()
            && view::is_back(m.column - area.x, m.row - area.y)
        {
            panel.notice = None;
            panel.apply(ThreadAction::Back);
        }
        return;
    }
    if let Event::Key(k) = ev {
        if k.kind != KeyEventKind::Release {
            if let Some(panel) = app.threads.as_mut().filter(|p| p.confirming.is_some()) {
                panel.notice = None;
                let yes = matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y'));
                panel.answer_confirm(yes, app.clock.wall());
                return;
            }
        }
    }
    let Some(action) = translate(ev) else { return };
    if action == ThreadAction::Quit {
        app.should_quit = true;
        return;
    }
    let Some(panel) = app.threads.as_mut() else {
        return;
    };
    panel.notice = None;
    if action == ThreadAction::Goto {
        panel.goto(app.herdr.as_mut());
        return;
    }
    panel.apply(action);
}

/// Watch the files the threads panel reads: thread files
/// (`ThreadsChanged`), the facts cache (`FactsChanged`) and the priorities
/// list (`ThreadsChanged`, as a reload re-reads it). The threads dir is
/// created if missing; a priorities list whose dir is missing is not
/// watched. Keep the returned watchers alive.
pub fn watch(
    dir: &std::path::Path,
    priorities: Option<&std::path::Path>,
    tx: &std::sync::mpsc::Sender<AppEvent>,
) -> anyhow::Result<Vec<notify::RecommendedWatcher>> {
    use crate::tui::watch::spawn_dir;
    let is_facts = |p: &std::path::Path| {
        p.file_name()
            .is_some_and(|n| n == crate::thread::facts::FILE)
    };
    let mut out = vec![
        spawn_dir(
            dir,
            move |p| p.extension().is_some_and(|e| e == "json") && !is_facts(p),
            || AppEvent::ThreadsChanged,
            tx.clone(),
        )?,
        spawn_dir(dir, is_facts, || AppEvent::FactsChanged, tx.clone())?,
    ];
    if let Some(list) = priorities {
        if let (Some(parent), Some(name)) = (list.parent().filter(|d| d.is_dir()), list.file_name())
        {
            let name = name.to_os_string();
            out.push(spawn_dir(
                parent,
                move |p| p.file_name() == Some(name.as_os_str()),
                || AppEvent::ThreadsChanged,
                tx.clone(),
            )?);
        }
    }
    Ok(out)
}

/// `feedr threads`: run the sidebar loop with the threads panel in place
/// of the feed, reloading when a thread file changes.
pub fn run(feed_path: PathBuf, cfg: SidebarConfig) -> anyhow::Result<()> {
    use crossterm::tty::IsTty;
    if !std::io::stdout().is_tty() {
        anyhow::bail!("feedr threads requires an interactive terminal");
    }
    let store = Store::from_env();
    let (tx, rx) = std::sync::mpsc::channel::<AppEvent>();
    let priorities_path = crate::thread::priorities::configured_path();
    let _watchers = watch(store.dir(), priorities_path.as_deref(), &tx)
        .map_err(|e| anyhow::anyhow!("cannot watch {}: {e}", store.dir().display()))?;
    crate::tui::socket::spawn_event_thread(crate::tui::socket::socket_path_from_env(), tx);
    let mut app = App::new(
        feed_path,
        cfg,
        Box::new(crate::tui::socket::UnixSocketClient::from_env()),
    );
    let mut panel = ThreadsPanel::new(store);
    panel.priorities_path = priorities_path;
    app.threads = Some(panel);
    crate::tui::run_app(app, rx, crate::tui::dock::THREADS_TITLE_MARKER)
}
