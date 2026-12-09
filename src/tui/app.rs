use crate::config::SidebarConfig;
use crate::feed::lock::{self, LockError};
use crate::feed::ops::{self, Authority, Zone};
use crate::feed::write::save_atomic;
use crate::feed::{AgentRef, Document, Item, Node, State};
use crate::tui::clipboard::{ClipboardSink, SystemClipboard};
use crate::tui::clock::{Clock, SystemClock};
use crate::tui::dock::{HerdrCli, Runner};
use crate::tui::modal::{EditModal, Modal, ModalStep};
use crate::tui::socket::{AgentInfo, AgentStatus, Herdr};
use crate::tui::viewer::Viewer;
use anyhow::Result;
use crossterm::event::{Event, MouseButton, MouseEventKind};
use std::collections::HashMap;
use std::path::PathBuf;

/// Stable-enough handle on an item across concurrent edits: exact title +
/// state, re-matched against a fresh read on every action. A miss means the
/// item changed on disk — the action is dropped with a status message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemKey {
    pub title: String,
    pub state: State,
}

impl ItemKey {
    pub fn of(it: &Item) -> Self {
        ItemKey {
            title: it.title.clone(),
            state: it.state,
        }
    }
}

/// Relocate a keyed item in the active zones of the document.
/// Returns the index of the item if found and unambiguous (exactly one match).
/// A miss OR an ambiguous match (two active items sharing title+state) drops
/// the action — never guess which item the user meant.
pub fn relocate(doc: &Document, key: &ItemKey) -> Option<usize> {
    let matches: Vec<usize> = doc
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| match n {
            Node::Item(it)
                if ops::zone_of(doc, i) != Zone::Archive
                    && it.title == key.title
                    && it.state == key.state =>
            {
                Some(i)
            }
            _ => None,
        })
        .collect();

    match matches.len() {
        1 => Some(matches[0]),
        _ => None,
    }
}

/// Relocate the item an open edit modal was opened on. Its checkbox state
/// may have moved on since (an agent claimed it, a human ticked it), and
/// the typed edit must still land — so after an exact title+state miss,
/// fall back to a unique active item with the same title, whatever its
/// state. With no active match at all, the item may have been completed and
/// swept meanwhile: fall back to a unique archived item of that title
/// stamped `@done(today)` — an older same-titled entry is a past item, not
/// this one. Still never guesses between two same-titled items.
pub fn relocate_for_edit(doc: &Document, key: &ItemKey, today: &str) -> Option<usize> {
    if let Some(i) = relocate(doc, key) {
        return Some(i);
    }
    let (active, archived): (Vec<usize>, Vec<usize>) = doc
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| matches!(n, Node::Item(it) if it.title == key.title))
        .map(|(i, _)| i)
        .partition(|&i| ops::zone_of(doc, i) != Zone::Archive);
    let swept_today: Vec<usize> = archived
        .into_iter()
        .filter(
            |&i| matches!(&doc.nodes[i], Node::Item(it) if it.done_date.as_deref() == Some(today)),
        )
        .collect();
    // Two active hits are ambiguous, not a reason to reach into the archive.
    match (active.as_slice(), swept_today.as_slice()) {
        ([i], _) | ([], [i]) => Some(*i),
        _ => None,
    }
}

/// One display row of the sidebar list.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Section(String),
    Item {
        key: ItemKey,
        agent: Option<AgentRef>,
    },
    AgentLine {
        key: ItemKey,
        agent: AgentRef,
    },
    /// A Today item's home section, on the muted sub-line under its title.
    Category(String),
    Add,
}

/// An item's title row, plus its `@agent` sub-line when claimed.
fn push_item_rows(rows: &mut Vec<Row>, it: &Item) {
    let key = ItemKey::of(it);
    rows.push(Row::Item {
        key: key.clone(),
        agent: it.agent.clone(),
    });
    if let Some(a) = &it.agent {
        rows.push(Row::AgentLine {
            key,
            agent: a.clone(),
        });
    }
}

/// The Today panel's rows, in file order: each item's title row, its home
/// section sub-line, then its `@agent` sub-line when claimed. Empty when
/// nothing is in Today (the panel is then not drawn).
pub fn build_today_rows(doc: &Document) -> Vec<Row> {
    let mut rows = Vec::new();
    for (i, n) in doc.nodes.iter().enumerate() {
        if let Node::Item(it) = n {
            if ops::in_today(doc, i) {
                let start = rows.len();
                push_item_rows(&mut rows, it);
                rows.insert(start + 1, Row::Category(ops::section_name(doc, i)));
            }
        }
    }
    rows
}

/// Flatten the active feed into display rows; count archived items for Done(n).
/// A section heading is only emitted once an item lands under it — an empty
/// section has nothing to show, so its header would just be noise.
pub fn build_rows(doc: &Document) -> (Vec<Row>, usize) {
    let mut rows = Vec::new();
    let mut done_count = 0usize;
    let mut pending_section: Option<String> = None;
    for (i, n) in doc.nodes.iter().enumerate() {
        let archived = ops::zone_of(doc, i) == Zone::Archive;
        match n {
            Node::Item(_) if archived => done_count += 1,
            Node::Heading { level: 2, text } if !archived => {
                pending_section = Some(text.clone());
            }
            // Any other heading (a level-1 zone) ends the pending section.
            Node::Heading { .. } => pending_section = None,
            // Today items show only in the Today panel.
            Node::Item(_) if ops::in_today(doc, i) => {}
            Node::Item(it) => {
                if let Some(t) = pending_section.take() {
                    rows.push(Row::Section(t));
                }
                push_item_rows(&mut rows, it);
            }
            _ => {}
        }
    }
    rows.push(Row::Add);
    (rows, done_count)
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Quit,
    ToggleCollapse,
    Sweep,
    OpenFileView,
    OpenEditor,
    Advance(ItemKey),
    OpenEdit(ItemKey),
    OpenCreate,
    /// Create with the category pre-filled — clicking a section header.
    OpenCreateIn(String),
    OpenDoneView,
    AgentClick(ItemKey),
    ScrollUp,
    ScrollDown,
}

/// Whether a `with_feed` closure actually mutated the document — controls
/// whether `with_feed` bothers to save. Every dropped-action path (relocate
/// miss, no-op sweep, etc.) must report `Unchanged` so a no-op click doesn't
/// rewrite the file (and self-trigger the file watcher for nothing).
#[derive(Debug)]
pub enum Outcome {
    Changed(Option<String>),
    Unchanged(Option<String>),
}

pub struct App {
    pub feed_path: PathBuf,
    pub cfg: SidebarConfig,
    pub doc: Document,
    pub rows: Vec<Row>,
    /// The Today panel's rows, drawn above `rows` (empty = no panel).
    pub today_rows: Vec<Row>,
    /// More than `ops::TODAY_CAP` items in Today (only a hand edit gets
    /// there): the panel's outline turns red.
    pub today_over_cap: bool,
    pub done_count: usize,
    pub scroll: usize,
    pub collapsed: bool,
    /// agent session id → live info from the herdr socket (empty when absent).
    pub statuses: HashMap<String, AgentInfo>,
    pub status_msg: Option<String>,
    pub should_quit: bool,
    pub herdr: Box<dyn Herdr>,
    pub modal: Modal,
    /// $EDITOR captured at startup; injectable in tests (avoids process-global
    /// env mutation racing parallel tests).
    pub editor_cmd: Option<String>,
    editor_request: Option<PathBuf>,
    /// Our own herdr pane id (env HERDR_PANE_ID), when running inside herdr.
    pub herdr_pane_id: Option<String>,
    /// Number of resize steps `dock::collapse_pane` actually applied on the
    /// last collapse — `dock::expand_pane` undoes exactly this many on the
    /// next expand (Plan 3b: an inverse count, not a fixed single-step
    /// guess), so a pane driven to herdr's minimum over several iterations
    /// still returns to its original width.
    collapse_resize_steps: usize,
    /// System-clipboard sink for the edit modal's copies (drag release,
    /// Ctrl+C, Ctrl+X; `handle_modal_event` drains
    /// `EditModal::pending_clipboard` through this after every `modal::step`).
    /// Injected so tests record writes instead of emitting OSC 52 and
    /// spawning a real `pbcopy`/`xclip`/`wl-copy`. Defaults to
    /// `clipboard::SystemClipboard`.
    pub clipboard: Box<dyn ClipboardSink>,
    /// Wall and monotonic time; injected so tests can drive time by hand.
    pub clock: Box<dyn Clock>,
    /// `herdr` CLI runner for the collapse/expand pane resize. Injected so
    /// tests record the calls instead of spawning the real binary.
    pub herdr_cli: Box<dyn Runner>,
    auto_close: crate::tui::auto_close::AutoClose,
    /// Counts left presses inside a modal into double/triple clicks. Only
    /// modal presses feed it, so the list click that opens a modal never
    /// pairs with a first click inside it.
    clicks: crate::tui::selection::ClickTracker,
    /// How long a write waits for the feed lock held by another writer
    /// ([`lock::SIDEBAR_TIMEOUT`]; short, as the UI is frozen meanwhile).
    pub lock_timeout: std::time::Duration,
    /// The threads panel, shown in place of the feed (`feedr threads`,
    /// SPEC §10.2). `None` in the feed sidebar.
    pub threads: Option<crate::tui::threads::ThreadsPanel>,
    /// Stacked placement (SPEC §10.13): the feed sidebar can show the
    /// threads panel above the feed. `None` in the threads pane.
    pub stack: Option<crate::tui::stack::Stack>,
}

impl App {
    pub fn new(feed_path: PathBuf, cfg: SidebarConfig, herdr: Box<dyn Herdr>) -> Self {
        App {
            feed_path,
            cfg,
            doc: Document::default(),
            rows: Vec::new(),
            today_rows: Vec::new(),
            today_over_cap: false,
            done_count: 0,
            scroll: 0,
            collapsed: false,
            statuses: HashMap::new(),
            status_msg: None,
            should_quit: false,
            herdr,
            modal: Modal::None,
            editor_cmd: std::env::var("EDITOR").ok().filter(|e| !e.is_empty()),
            editor_request: None,
            herdr_pane_id: std::env::var("HERDR_PANE_ID")
                .ok()
                .filter(|p| !p.is_empty()),
            collapse_resize_steps: 0,
            clipboard: Box::new(SystemClipboard::new()),
            clock: Box::new(SystemClock),
            herdr_cli: Box::new(HerdrCli::from_env()),
            auto_close: Default::default(),
            clicks: Default::default(),
            lock_timeout: lock::SIDEBAR_TIMEOUT,
            threads: None,
            stack: None,
        }
    }

    pub fn rebuild(&mut self) {
        let (rows, done) = build_rows(&self.doc);
        self.rows = rows;
        self.today_rows = build_today_rows(&self.doc);
        self.today_over_cap = ops::today_count(&self.doc) > ops::TODAY_CAP;
        self.done_count = done;
        self.scroll = self.scroll.min(self.rows.len().saturating_sub(1));
    }

    /// Re-read the feed from disk (missing file = empty feed; any other read
    /// error keeps the old doc and reports — same policy as the CLI, so a bad
    /// read can never lead to clobbering the real file later).
    pub fn reload(&mut self) {
        match std::fs::read_to_string(&self.feed_path) {
            Ok(t) => self.doc = crate::feed::parse::parse(&t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.doc = Document::default();
            }
            Err(e) => {
                self.status_msg = Some(format!("cannot read feed: {e}"));
                return;
            }
        }
        self.rebuild();
    }

    /// Read fresh → apply one change → atomic save (only if it mutated) →
    /// reload. This is the ONLY path that writes the feed from the TUI
    /// (spec §6).
    ///
    /// Unlike `reload`, a missing file here is not automatically treated as
    /// an empty document — that distinction matters mid-action:
    ///
    /// - First run: the default feed path simply doesn't exist yet. If we
    ///   dropped every action on NotFound, a new user could never create
    ///   their first item. When the in-memory doc has no items at all
    ///   (nothing to lose), proceed with an empty `Document` so the action
    ///   goes through and `save_atomic` creates the file.
    /// - Mid-session deletion: the file existed and was removed between the
    ///   last render and this action (e.g. a click). If the in-memory doc
    ///   HAS items, saving an empty document back would turn a transient
    ///   deletion into permanent data loss — so that case still drops the
    ///   action.
    fn with_feed<F>(&mut self, f: F)
    where
        F: FnOnce(&mut Document) -> Result<Outcome>,
    {
        // Held across read -> apply -> save, shared with the CLI (spec §6).
        let _lock = match lock::acquire(&self.feed_path, self.lock_timeout) {
            Ok(l) => l,
            // The status row is narrow: name the lock file, not its path.
            Err(LockError::Timeout { path, .. }) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.status_msg = Some(format!("feed busy ({name} held); action dropped"));
                return;
            }
            Err(e) => {
                self.status_msg = Some(format!("action dropped: {e}"));
                return;
            }
        };
        let mut doc = match std::fs::read_to_string(&self.feed_path) {
            Ok(t) => crate::feed::parse::parse(&t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let has_items = self.doc.nodes.iter().any(|n| matches!(n, Node::Item(_)));
                if has_items {
                    self.status_msg = Some("feed file missing; action dropped".into());
                    return;
                }
                Document::default()
            }
            Err(e) => {
                self.status_msg = Some(format!("cannot read feed: {e}"));
                return;
            }
        };
        match f(&mut doc) {
            Ok(Outcome::Changed(msg)) => match save_atomic(&doc, &self.feed_path) {
                Ok(()) => self.status_msg = msg,
                Err(e) => self.status_msg = Some(format!("save failed: {e}")),
            },
            Ok(Outcome::Unchanged(msg)) => self.status_msg = msg,
            Err(e) => self.status_msg = Some(e.to_string()),
        }
        self.reload();
    }

    pub fn apply(&mut self, action: Action) {
        self.status_msg = None;
        match action {
            Action::Quit => self.should_quit = true,
            Action::ToggleCollapse => {
                self.collapsed = !self.collapsed;
                // Best-effort real pane resize; outside herdr there is no
                // pane id and the rendered rail alone carries the collapse.
                if let Some(pane) = self.herdr_pane_id.clone() {
                    if self.collapsed {
                        self.collapse_resize_steps = crate::tui::dock::collapse_pane(
                            self.herdr_cli.as_mut(),
                            &self.cfg,
                            &pane,
                        );
                    } else {
                        crate::tui::dock::expand_pane(
                            self.herdr_cli.as_mut(),
                            &self.cfg,
                            &pane,
                            self.collapse_resize_steps,
                        );
                        self.collapse_resize_steps = 0;
                    }
                }
            }
            Action::ScrollUp => self.scroll = self.scroll.saturating_sub(1),
            Action::ScrollDown => {
                let max = self.rows.len().saturating_sub(1);
                self.scroll = self.scroll.saturating_add(1).min(max);
            }
            Action::Advance(key) => self.advance(key),
            Action::Sweep => {
                let today = self.clock.today().format("%Y-%m-%d").to_string();
                self.with_feed(|doc| {
                    let n = ops::sweep(doc, &today);
                    if n == 0 {
                        Ok(Outcome::Unchanged(Some("swept 0 item(s)".into())))
                    } else {
                        Ok(Outcome::Changed(Some(format!("swept {n} item(s)"))))
                    }
                });
            }
            Action::AgentClick(key) => self.agent_click(key),
            Action::OpenEdit(key) => {
                if let Some(i) = relocate(&self.doc, &key) {
                    if let Node::Item(it) = &self.doc.nodes[i] {
                        let section = ops::item_section(&self.doc, i);
                        let suggestions = ops::section_names(&self.doc);
                        let mut m = EditModal::edit(key, it, section, suggestions);
                        let others =
                            ops::today_count(&self.doc) - usize::from(ops::in_today(&self.doc, i));
                        m.today_full = others >= ops::TODAY_CAP;
                        self.set_modal(Modal::Edit(m));
                    }
                }
            }
            Action::OpenCreate => {
                let suggestions = ops::section_names(&self.doc);
                self.open_create(EditModal::create(suggestions));
            }
            Action::OpenCreateIn(section) => {
                let suggestions = ops::section_names(&self.doc);
                self.open_create(EditModal::create_in(suggestions, &section));
            }
            Action::OpenDoneView => self.set_modal(Modal::DoneView(Viewer::default())),
            Action::OpenFileView => self.set_modal(Modal::FileView(Viewer::default())),
            Action::OpenEditor => self.request_editor(),
        }
    }

    /// Open a create modal, arming its Today-full guard: a new item holds no
    /// slot yet, so every Today item counts against it.
    fn open_create(&mut self, mut m: EditModal) {
        m.today_full = ops::today_count(&self.doc) >= ops::TODAY_CAP;
        self.set_modal(Modal::Edit(m));
    }

    /// Set the active modal, zooming the sidebar's herdr pane to fill the
    /// whole tab the moment a modal actually opens (round-2 item 4).
    /// `handle_modal_event` is the mirror-image close path.
    fn set_modal(&mut self, modal: Modal) {
        self.modal = modal;
        self.zoom(true);
    }

    /// Best-effort `pane.zoom`: outside herdr (no pane id discovered yet)
    /// this is a no-op — the modal simply stays in-pane. A herdr call that
    /// fails (socket down, etc.) degrades silently to a status message at
    /// most; it never blocks opening or closing the modal.
    fn zoom(&mut self, on: bool) {
        if let Some(pane) = self.herdr_pane_id.clone() {
            if let Err(e) = self.herdr.zoom_pane(&pane, on) {
                self.status_msg = Some(format!("zoom: {e}"));
            }
        }
    }

    fn request_editor(&mut self) {
        if self.editor_cmd.is_some() {
            self.editor_request = Some(self.feed_path.clone());
        } else {
            self.status_msg = Some("set $EDITOR to edit the feed externally".into());
        }
    }

    /// One-shot: the event loop takes this, suspends the TUI, and runs $EDITOR.
    pub fn take_editor_request(&mut self) -> Option<PathBuf> {
        self.editor_request.take()
    }

    /// The `# Done` region as rendered markdown (read-only view), cut at the
    /// next level-1 heading so trailing `# Notes`-style sections stay out.
    pub fn archive_text(&self) -> String {
        let Some(start) = self.doc.nodes.iter().position(
            |n| matches!(n, Node::Heading { level: 1, text } if text.eq_ignore_ascii_case("Done")),
        ) else {
            return "No archived items yet.".into();
        };
        let end = self
            .doc
            .nodes
            .iter()
            .enumerate()
            .skip(start + 1)
            .find(|(_, n)| matches!(n, Node::Heading { level: 1, .. }))
            .map(|(j, _)| j)
            .unwrap_or(self.doc.nodes.len());
        crate::feed::write::render(&Document {
            nodes: self.doc.nodes[start..end].to_vec(),
            // On-screen text, not a write: canonical LF regardless of the file.
            style: Default::default(),
        })
    }

    /// The feed file verbatim (read-only view).
    pub fn file_text(&self) -> String {
        std::fs::read_to_string(&self.feed_path).unwrap_or_default()
    }

    pub fn modal_active(&self) -> bool {
        !matches!(self.modal, Modal::None)
    }

    /// Route an input event into the active modal (main-list input is
    /// bypassed while a modal is open). The pure transition logic lives in
    /// `modal::step`; this is just the glue for the two outcomes that need
    /// filesystem access (`Save`, `Delete`), which only `App` can provide
    /// (`with_feed` is private to this module). `size` is the terminal
    /// (width, height) — needed so `modal::step` can re-derive the edit
    /// modal's drawn geometry for mouse hit-testing, same as
    /// `input::translate` does for the main list.
    pub fn handle_modal_event(&mut self, ev: Event, size: (u16, u16)) {
        let modal = std::mem::replace(&mut self.modal, Modal::None);
        let area = ratatui::layout::Rect::new(0, 0, size.0, size.1);
        let clicks = match &ev {
            Event::Mouse(m) if m.kind == MouseEventKind::Down(MouseButton::Left) => self
                .clicks
                .press(self.clock.now(), m.column, m.row, m.modifiers.is_empty()),
            _ => 1,
        };
        self.modal = match crate::tui::modal::step_with_clicks(modal, ev, area, clicks) {
            ModalStep::Continue(m) => m,
            ModalStep::Save(m) => self.save_modal(m),
            ModalStep::Delete(key) => {
                self.delete_item(key);
                Modal::None
            }
            ModalStep::Release(key) => {
                self.release_item(key);
                Modal::None
            }
            ModalStep::OpenEditor => {
                self.request_editor();
                Modal::None
            }
            ModalStep::Unsaved(m) => {
                self.status_msg = Some(crate::tui::modal::UNSAVED_HINT.into());
                Modal::Edit(m)
            }
            ModalStep::TodayFull(m) => {
                self.status_msg = Some(ops::OpError::TodayFull.to_string());
                Modal::Edit(m)
            }
        };
        // `edit_step` stays pure — no process spawning there — so a
        // Ctrl+C/Ctrl+X only records the yanked text in
        // `EditModal::pending_clipboard`. Drain it here (one-shot, mirroring
        // `editor_request`/`take_editor_request`) and do the actual spawn,
        // via the injected `clipboard` sink so tests never touch a real
        // clipboard tool. Best-effort: a failure becomes a status message,
        // never a crash or a dropped edit.
        if let Some(text) = self.modal.take_pending_clipboard() {
            self.status_msg = Some(match self.clipboard.copy(&text) {
                Ok(()) => copied_status(&text),
                Err(e) => format!("clipboard: {e}"),
            });
        }
        // Round-2 item 4: the modal fully closed this step (Save/Cancel/Esc/
        // viewer close/confirmed delete) — unzoom. A transition that stays
        // inside the modal lifecycle (e.g. ConfirmDelete <-> Edit) must not
        // toggle zoom again.
        if matches!(self.modal, Modal::None) {
            self.zoom(false);
        }
    }

    fn save_modal(&mut self, m: EditModal) -> Modal {
        let title = m.title_text();
        if title.is_empty() {
            self.status_msg = Some("title required".into());
            return Modal::Edit(m);
        }
        let category = m.category_text();
        if !category.is_empty() && ops::is_reserved_section(&category) {
            self.status_msg = Some(format!("\"{category}\" is a reserved section"));
            return Modal::Edit(m);
        }
        let body = m.body_lines();
        match &m.original {
            Some(key) => {
                let key = key.clone();
                let target: Option<String> = (!category.is_empty()).then(|| category.clone());
                // Case-insensitive: retyping "work" over "Work" is not a move.
                let moved = match (&m.original_category, &target) {
                    (Some(a), Some(b)) => !a.eq_ignore_ascii_case(b),
                    (None, None) => false,
                    _ => true,
                };
                // Touch `@today` only when the toggle moved, so an untouched
                // toggle never undoes a hand edit made while the modal was up.
                let today = (m.today != m.loaded_today).then_some(m.today);
                let mut found = true;
                // Some(full) when set_today refused; `full` re-arms the
                // modal's Today-full guard.
                let mut today_refused: Option<bool> = None;
                let date = self.clock.today().format("%Y-%m-%d").to_string();
                self.with_feed(|doc| match relocate_for_edit(doc, &key, &date) {
                    // Completed and swept while the modal was up: the typed
                    // title/body still land, on the archived record. It
                    // stays done and in Done, so a category move is skipped
                    // and a Today mark is refused like any done item's.
                    Some(i) if ops::zone_of(doc, i) == Zone::Archive => {
                        if today == Some(true) {
                            today_refused = Some(false);
                            return Err(ops::OpError::TodayDone.into());
                        }
                        ops::edit(doc, i, &title, &body);
                        Ok(Outcome::Changed(Some(if moved {
                            "saved in Done (archived; category kept)".into()
                        } else {
                            "saved in Done (item was archived)".into()
                        })))
                    }
                    Some(i) => {
                        ops::edit(doc, i, &title, &body);
                        // Before the move: moving changes the item's index.
                        match today {
                            Some(true) => {
                                if let Err(e) = ops::set_today(doc, i) {
                                    today_refused = Some(matches!(e, ops::OpError::TodayFull));
                                    return Err(e.into());
                                }
                            }
                            Some(false) => ops::clear_today(doc, i),
                            None => {}
                        }
                        if moved {
                            ops::move_to_section(doc, i, target.as_deref())?;
                        }
                        Ok(Outcome::Changed(None))
                    }
                    None => {
                        found = false;
                        Ok(Outcome::Unchanged(Some(
                            "item deleted on disk — Esc to discard edit".into(),
                        )))
                    }
                });
                // Keep the modal (and the typed text) up rather than
                // silently throwing the edit away with the item.
                if !found {
                    return Modal::Edit(m);
                }
                // Today refused the item (full on disk since the modal
                // opened, or the item is completed): nothing was written;
                // the toggle drops back so a re-save keeps the rest of the
                // edit.
                if let Some(full) = today_refused {
                    let mut m = m;
                    m.today = false;
                    m.today_full = full;
                    return Modal::Edit(m);
                }
            }
            None => {
                // Sidebar-created items are always the human's. An empty
                // Category keeps the pre-category behavior (end of the first
                // human section); a named one targets that section, creating
                // it if needed (spec 2026-09-16 §2). A Today mark goes in the
                // same locked write, re-checked against the disk.
                let today = m.today;
                let mut today_full = false;
                self.with_feed(|doc| {
                    let i = if category.is_empty() {
                        ops::add(doc, &title, &body, Zone::Human)
                    } else {
                        ops::add_in_section(doc, &title, &body, &category)?
                    };
                    if today {
                        if let Err(e) = ops::set_today(doc, i) {
                            today_full = matches!(e, ops::OpError::TodayFull);
                            return Err(e.into());
                        }
                    }
                    Ok(Outcome::Changed(None))
                });
                // Today filled on disk since the modal opened: nothing was
                // written; the toggle drops back so a re-save adds the item.
                if today_full {
                    let mut m = m;
                    m.today = false;
                    m.today_full = true;
                    return Modal::Edit(m);
                }
            }
        }
        Modal::None
    }

    fn delete_item(&mut self, key: ItemKey) {
        self.with_feed(move |doc| match relocate(doc, &key) {
            Some(i) => {
                ops::remove(doc, i);
                Ok(Outcome::Changed(Some("deleted".into())))
            }
            None => Ok(Outcome::Unchanged(Some(
                "item changed on disk — delete dropped".into(),
            ))),
        });
    }

    /// Release the claim from the modal's Release button. The sidebar acts
    /// with human authority (like `feedr unclaim --as-human`), so it releases
    /// any agent's claim, not just one matching some local identity.
    fn release_item(&mut self, key: ItemKey) {
        self.with_feed(move |doc| match relocate(doc, &key) {
            Some(i) => match ops::unclaim(doc, i, &ops::Unclaimer::Human) {
                Ok(()) => Ok(Outcome::Changed(Some("claim released".into()))),
                Err(e) => Ok(Outcome::Unchanged(Some(e.to_string()))),
            },
            None => Ok(Outcome::Unchanged(Some(
                "item changed on disk — release dropped".into(),
            ))),
        });
    }

    /// Checkbox click state-advance (spec §3): [ ]→[~]→[x]→[ ]; on [?] the
    /// click means "accept" → [x]. No click ever produces [?].
    fn advance(&mut self, key: ItemKey) {
        let next = match key.state {
            State::Open => State::InProgress,
            State::InProgress => State::Done,
            State::Review => State::Done, // accept
            State::Done => State::Open,
        };
        self.with_feed(|doc| match relocate(doc, &key) {
            Some(i) => {
                ops::set_state(doc, i, next, Authority::Human)?;
                Ok(Outcome::Changed(None))
            }
            None => Ok(Outcome::Unchanged(Some(
                "item changed on disk — click dropped".into(),
            ))),
        });
    }

    /// @agent sub-line click (spec §3): pane live → agent.focus; pane gone →
    /// resume tab; herdr absent → status-line hint, feed untouched.
    fn agent_click(&mut self, key: ItemKey) {
        let Some(i) = relocate(&self.doc, &key) else {
            self.status_msg = Some("item changed on disk — click dropped".into());
            return;
        };
        let Node::Item(it) = &self.doc.nodes[i] else {
            return;
        };
        let Some(agent) = it.agent.clone() else {
            return;
        };
        let pane = self.statuses.get(&agent.id).map(|a| a.pane_id.clone());
        let result = match pane {
            Some(p) => self.herdr.focus_agent(&p),
            None => self.herdr.open_resume_tab(&agent.kind, &agent.id),
        };
        if let Err(e) = result {
            self.status_msg = Some(format!(
                "{e} — resume manually: {}",
                crate::tui::socket::resume_hint(&agent)
            ));
        }
    }

    /// The Today panel's rows, then the list's: every item shown, once.
    fn all_rows(&self) -> impl Iterator<Item = &Row> {
        self.today_rows.iter().chain(&self.rows)
    }

    /// Count of active items still to do — `[ ]` or `[~]` — the number shown
    /// on the collapsed rail (Plan 3c). Deliberately excludes `[?]` (its own
    /// indicator) and `[x]` (shown separately as `Done (n)` in the expanded
    /// view; not "open" work).
    pub fn open_task_count(&self) -> usize {
        self.all_rows()
            .filter(|r| {
                matches!(r, Row::Item { key, .. } if matches!(key.state, State::Open | State::InProgress))
            })
            .count()
    }

    /// Count of active items awaiting review (`[?]`) — the collapsed rail's
    /// mauve indicator.
    pub fn review_task_count(&self) -> usize {
        self.all_rows()
            .filter(|r| matches!(r, Row::Item { key, .. } if key.state == State::Review))
            .count()
    }

    /// Whether any agent linked to a visible `@agent` sub-line is currently
    /// reported Blocked — the collapsed rail's red `!` indicator. Scoped to
    /// agents actually referenced by the feed (rows), not every agent herdr
    /// happens to know about.
    pub fn any_linked_agent_blocked(&self) -> bool {
        self.all_rows().any(|r| {
            matches!(r, Row::AgentLine { agent, .. }
                if self.statuses.get(&agent.id).map(|i| i.status) == Some(AgentStatus::Blocked))
        })
    }

    /// Time-driven work, once per loop step: the auto-close re-check.
    pub fn tick(&mut self) {
        use crate::tui::auto_close::Verdict;
        let Some(own) = self.herdr_pane_id.as_deref() else {
            return;
        };
        if !self.cfg.auto_close {
            return;
        }
        let now = self.clock.now();
        let quit = self.cfg.quit_herdr_when_last;
        match self.auto_close.tick(own, now, quit, self.herdr.as_mut()) {
            Verdict::Stay => {}
            Verdict::Exit => self.should_quit = true,
            Verdict::StopServerThenExit => {
                // A failed stop still exits: herdr then just opens a fresh
                // default workspace, as it did before auto-close.
                let _ = self.herdr.stop_server();
                self.should_quit = true;
            }
        }
    }

    pub fn on_event(&mut self, ev: crate::tui::AppEvent) {
        use crate::tui::AppEvent as E;
        let agents_changed = matches!(ev, E::Agents(_) | E::AgentStatus { .. } | E::SocketDown);
        let down = ev == E::SocketDown;
        self.apply_event(ev);
        // The threads panel judges liveness from the same statuses.
        if let (true, Some(panel)) = (agents_changed, self.threads.as_mut()) {
            let agents = (!down).then(|| self.statuses.values());
            panel.set_agents(agents, self.clock.wall());
        }
    }

    fn apply_event(&mut self, ev: crate::tui::AppEvent) {
        match ev {
            crate::tui::AppEvent::FeedChanged => self.reload(),
            crate::tui::AppEvent::ThreadsChanged | crate::tui::AppEvent::FactsChanged => {
                if let Some(panel) = self.threads.as_mut() {
                    panel.mark_dirty();
                }
            }
            crate::tui::AppEvent::Agents(list) => {
                self.statuses = list
                    .into_iter()
                    .map(|a| (a.session_id.clone(), a))
                    .collect();
            }
            crate::tui::AppEvent::AgentStatus { pane_id, status } => {
                // Statuses are keyed by session; a push names only the pane.
                if let Some(a) = self.statuses.values_mut().find(|a| a.pane_id == pane_id) {
                    a.status = status;
                }
            }
            crate::tui::AppEvent::Layout { pane_ids, .. } => {
                if let (true, Some(own)) = (self.cfg.auto_close, self.herdr_pane_id.as_deref()) {
                    let now = self.clock.now();
                    self.auto_close
                        .on_layout(own, &pane_ids, now, self.herdr.as_mut());
                }
            }
            crate::tui::AppEvent::Subscribed => {
                if let (true, Some(own)) = (self.cfg.auto_close, self.herdr_pane_id.as_deref()) {
                    let now = self.clock.now();
                    self.auto_close.on_subscribed(own, now, self.herdr.as_mut());
                }
            }
            crate::tui::AppEvent::SocketDown => self.statuses.clear(),
        }
    }
}

/// The status line after a successful copy: "Copied N chars", counting
/// characters (not bytes), so the number matches what was selected.
fn copied_status(text: &str) -> String {
    match text.chars().count() {
        1 => "Copied 1 char".into(),
        n => format!("Copied {n} chars"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::parse::parse;

    pub(crate) const SAMPLE: &str = "\
# Feed

- [ ] Fix auth redirect loop
  Repro: bounces forever.
- [~] Migrate CI @agent(claude:0198f3ab)

## Later

- [ ] Evaluate pnpm catalogs

## Agent

- [?] Add retry to deploy test @agent(claude:0198f3ab)

# Done

## Feed

- [x] Old thing @done(2026-09-01)
- [x] Older thing @done(2026-08-20)
";

    #[test]
    fn rows_flatten_sections_items_agent_lines_and_add() {
        let doc = parse(SAMPLE);
        let (rows, done_count) = build_rows(&doc);
        assert_eq!(done_count, 2);
        let kinds: Vec<String> = rows
            .iter()
            .map(|r| match r {
                Row::Section(t) => format!("S:{t}"),
                Row::Item { key, .. } => format!("I:{}:{}", key.state.to_char(), key.title),
                Row::AgentLine { agent, .. } => format!("A:{}", agent.kind),
                Row::Category(c) => format!("C:{c}"),
                Row::Add => "+".into(),
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                "I: :Fix auth redirect loop",
                "I:~:Migrate CI",
                "A:claude",
                "S:Later",
                "I: :Evaluate pnpm catalogs",
                "S:Agent",
                "I:?:Add retry to deploy test",
                "A:claude",
                "+",
            ]
        );
    }

    #[test]
    fn empty_sections_render_no_header() {
        let doc =
            parse("# Feed\n\n## Empty\n\n## Interactives\n\n- [ ] Build event db\n\n## Trailing\n");
        let (rows, _) = build_rows(&doc);
        assert_eq!(
            rows,
            vec![
                Row::Section("Interactives".into()),
                Row::Item {
                    key: ItemKey {
                        title: "Build event db".into(),
                        state: State::Open,
                    },
                    agent: None,
                },
                Row::Add,
            ]
        );
    }

    #[test]
    fn relocate_finds_by_title_and_state_skipping_archive() {
        let doc = parse(SAMPLE);
        let key = ItemKey {
            title: "Migrate CI".into(),
            state: State::InProgress,
        };
        let i = relocate(&doc, &key).unwrap();
        assert!(matches!(&doc.nodes[i], Node::Item(it) if it.title == "Migrate CI"));
        // State mismatch (item advanced under us) → miss:
        let stale = ItemKey {
            title: "Migrate CI".into(),
            state: State::Open,
        };
        assert_eq!(relocate(&doc, &stale), None);
        // Archived items are never relocated:
        let archived = ItemKey {
            title: "Old thing".into(),
            state: State::Done,
        };
        assert_eq!(relocate(&doc, &archived), None);
    }

    #[test]
    fn relocate_returns_none_on_ambiguous_key() {
        let doc = parse("# Feed\n\n- [ ] Ship it\n\n## Later\n\n- [ ] Ship it\n");
        let key = ItemKey {
            title: "Ship it".into(),
            state: State::Open,
        };
        assert_eq!(relocate(&doc, &key), None);
    }

    #[test]
    fn relocate_for_edit_prefers_the_exact_state_and_never_guesses_by_title() {
        let key = ItemKey {
            title: "Ship it".into(),
            state: State::Open,
        };
        // Exact title+state wins over a same-titled item in another state.
        let doc = parse("# Feed\n\n- [x] Ship it\n- [ ] Ship it\n");
        assert_eq!(relocate_for_edit(&doc, &key, "2026-01-15"), Some(3));
        // Neither matches the opened state: two title hits is ambiguous.
        let doc = parse("# Feed\n\n- [x] Ship it\n- [~] Ship it\n");
        assert_eq!(relocate_for_edit(&doc, &key, "2026-01-15"), None);
    }

    use crate::config::{Side, SidebarConfig};
    use crate::tui::modal::EditFocus;
    use crate::tui::socket::{AgentInfo, AgentStatus, FakeHerdr};

    fn test_cfg() -> SidebarConfig {
        SidebarConfig {
            side: Side::Left,
            width: 0.18,
            max_width: 46,
            auto_dock: false,
            auto_close: true,
            quit_herdr_when_last: true,
        }
    }

    /// App over a real temp feed file, plus a handle on the fake herdr's log.
    fn app_on_disk(text: &str) -> (App, FakeHerdr, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("feed.md");
        std::fs::write(&path, text).unwrap();
        let fake = FakeHerdr::default();
        let mut app = App::new(path, test_cfg(), Box::new(fake.clone()));
        app.reload();
        (app, fake, dir)
    }

    fn feed_text(app: &App) -> String {
        std::fs::read_to_string(&app.feed_path).unwrap()
    }

    #[test]
    fn advance_cycles_and_review_click_accepts() {
        let (mut app, _fake, _dir) =
            app_on_disk("# Feed\n\n- [ ] Alpha\n- [~] Beta\n- [?] Gamma\n- [x] Delta\n");
        for (title, from, expect) in [
            ("Alpha", State::Open, "- [~] Alpha"),     // [ ] → [~]
            ("Beta", State::InProgress, "- [x] Beta"), // [~] → [x]
            ("Gamma", State::Review, "- [x] Gamma"),   // [?] click = accept → [x]
            ("Delta", State::Done, "- [ ] Delta"),     // [x] → [ ]
        ] {
            app.apply(Action::Advance(ItemKey {
                title: title.into(),
                state: from,
            }));
            assert!(
                feed_text(&app).contains(expect),
                "want {expect} in:\n{}",
                feed_text(&app)
            );
        }
    }

    #[test]
    fn a_checkbox_click_to_done_and_an_accept_both_strip_today() {
        let (mut app, _fake, _dir) = app_on_disk(
            "# Feed\n\n- [~] Beta @today\n- [?] Gamma @agent(claude:1) @today\n- [ ] Keep @today\n",
        );
        for (title, from) in [("Beta", State::InProgress), ("Gamma", State::Review)] {
            app.apply(Action::Advance(ItemKey {
                title: title.into(),
                state: from,
            }));
        }
        assert_eq!(
            feed_text(&app),
            "# Feed\n\n- [x] Beta\n- [x] Gamma @agent(claude:1)\n- [ ] Keep @today\n"
        );
    }

    #[test]
    fn advance_never_produces_review_state() {
        // No transition targets [?] — that's the agent's signal (spec §3).
        let (mut app, _fake, _dir) = app_on_disk("- [ ] A\n");
        app.apply(Action::Advance(ItemKey {
            title: "A".into(),
            state: State::Open,
        }));
        app.apply(Action::Advance(ItemKey {
            title: "A".into(),
            state: State::InProgress,
        }));
        app.apply(Action::Advance(ItemKey {
            title: "A".into(),
            state: State::Done,
        }));
        assert_eq!(feed_text(&app), "- [ ] A\n"); // full cycle, never [?]
    }

    #[test]
    fn stale_key_drops_action_with_message() {
        let (mut app, _fake, _dir) = app_on_disk("- [ ] Alpha\n");
        // Simulate a concurrent agent claim between render and click:
        std::fs::write(&app.feed_path, "- [~] Alpha @agent(claude:abc)\n").unwrap();
        app.apply(Action::Advance(ItemKey {
            title: "Alpha".into(),
            state: State::Open,
        }));
        assert!(feed_text(&app).contains("- [~] Alpha @agent(claude:abc)")); // untouched
        assert!(app
            .status_msg
            .as_deref()
            .unwrap()
            .contains("changed on disk"));
    }

    #[test]
    fn sweep_action_archives_and_reports() {
        let (mut app, _fake, _dir) = app_on_disk("# Feed\n\n- [x] Ship it\n- [ ] Keep\n");
        app.apply(Action::Sweep);
        let text = feed_text(&app);
        assert!(text.contains("# Done"));
        assert!(text.contains("- [x] Ship it @done("));
        assert!(app.status_msg.as_deref().unwrap().contains("swept 1"));
        assert_eq!(app.done_count, 1); // reloaded after the write
    }

    #[test]
    fn agent_click_focuses_live_pane() {
        let (mut app, fake, _dir) = app_on_disk("- [~] Beta @agent(claude:abc)\n");
        app.statuses.insert(
            "abc".into(),
            AgentInfo {
                pane_id: "w1:p7".into(),
                kind: "claude".into(),
                session_id: "abc".into(),
                status: AgentStatus::Working,
            },
        );
        app.apply(Action::AgentClick(ItemKey {
            title: "Beta".into(),
            state: State::InProgress,
        }));
        assert_eq!(fake.log.borrow().as_slice(), ["focus_agent w1:p7"]);
    }

    #[test]
    fn agent_click_without_pane_resumes_session() {
        let (mut app, fake, _dir) = app_on_disk("- [~] Beta @agent(claude:abc)\n");
        app.apply(Action::AgentClick(ItemKey {
            title: "Beta".into(),
            state: State::InProgress,
        }));
        // Two-step resume flow (tab.create then agent.start), via the
        // trait's provided open_resume_tab:
        assert_eq!(
            fake.log.borrow().as_slice(),
            [
                "create_tab resume claude",
                "agent_start feedr-resume-abc claude w9:p9 --resume abc",
            ]
        );
    }

    /// Task 7 review follow-up: a relocate miss on agent-click must report a
    /// status message, matching advance's policy, instead of silently
    /// dropping the click.
    #[test]
    fn agent_click_relocate_miss_sets_status_message() {
        let (mut app, _fake, _dir) = app_on_disk("- [~] Beta @agent(claude:abc)\n");
        // Simulate the row changing underneath a stale click, in memory —
        // agent_click reads self.doc directly, it doesn't go through with_feed:
        app.doc = parse("- [ ] Beta\n");
        app.apply(Action::AgentClick(ItemKey {
            title: "Beta".into(),
            state: State::InProgress,
        }));
        assert!(app
            .status_msg
            .as_deref()
            .unwrap()
            .contains("changed on disk"));
    }

    #[test]
    fn agent_click_degrades_to_status_message_when_herdr_absent() {
        let (mut app, _fake, _dir) = app_on_disk("- [~] Beta @agent(claude:abc)\n");
        app.herdr = Box::new(FakeHerdr {
            fail: true,
            ..FakeHerdr::default()
        });
        app.apply(Action::AgentClick(ItemKey {
            title: "Beta".into(),
            state: State::InProgress,
        }));
        let msg = app.status_msg.as_deref().unwrap();
        assert!(msg.contains("claude --resume abc"), "got: {msg}");
    }

    #[test]
    fn quit_scroll_collapse_flags() {
        let (mut app, _fake, _dir) = app_on_disk("- [ ] A\n- [ ] B\n");
        app.apply(Action::ScrollDown);
        assert_eq!(app.scroll, 1);
        app.apply(Action::ScrollUp);
        app.apply(Action::ScrollUp); // clamped at 0
        assert_eq!(app.scroll, 0);
        app.apply(Action::ToggleCollapse);
        assert!(app.collapsed);
        app.apply(Action::Quit);
        assert!(app.should_quit);
    }

    /// Task 6 review follow-up: scroll math must saturate, never
    /// underflow/overflow-panic, even when hammered past either bound.
    #[test]
    fn scroll_saturates_without_overflow_at_bounds() {
        let (mut app, _fake, _dir) = app_on_disk("- [ ] A\n- [ ] B\n");
        for _ in 0..10 {
            app.apply(Action::ScrollDown);
        }
        assert_eq!(app.scroll, app.rows.len() - 1);
        for _ in 0..10 {
            app.apply(Action::ScrollUp);
        }
        assert_eq!(app.scroll, 0);
    }

    /// Spec review follow-up: a stale key (relocate miss) must drop the
    /// action without rewriting the file at all — not just "same bytes",
    /// but no save_atomic call. We prove that by backdating the file's
    /// mtime before the click and asserting it — and the content — are
    /// completely untouched afterward. A buggy always-save implementation
    /// would bump the mtime to "now" via the atomic rename even though the
    /// rendered bytes happen to round-trip identically.
    #[test]
    fn dropped_action_does_not_rewrite_file() {
        let (mut app, _fake, _dir) = app_on_disk("- [ ] Alpha\n");
        // Simulate a concurrent agent claim between render and click, same
        // as `stale_key_drops_action_with_message`:
        std::fs::write(&app.feed_path, "- [~] Alpha @agent(claude:abc)\n").unwrap();

        // Backdate the mtime so any rewrite (even a byte-identical one via
        // save_atomic's tempfile-rename) is detectable.
        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&app.feed_path)
            .unwrap()
            .set_modified(past)
            .unwrap();

        let content_before = std::fs::read_to_string(&app.feed_path).unwrap();
        let mtime_before = std::fs::metadata(&app.feed_path)
            .unwrap()
            .modified()
            .unwrap();

        // Stale key: UI still thinks the item is [ ] Open, but disk now has
        // it as [~] claimed by an agent — relocate() misses.
        app.apply(Action::Advance(ItemKey {
            title: "Alpha".into(),
            state: State::Open,
        }));

        let content_after = std::fs::read_to_string(&app.feed_path).unwrap();
        let mtime_after = std::fs::metadata(&app.feed_path)
            .unwrap()
            .modified()
            .unwrap();

        assert_eq!(
            content_after, content_before,
            "file content must not change"
        );
        assert_eq!(
            mtime_after, mtime_before,
            "file must not be rewritten at all"
        );
    }

    /// Spec review follow-up: if the feed file is deleted between the
    /// snapshot render and the click (mid-action read), the dropped-action
    /// path must NOT treat NotFound as an empty document and save that
    /// empty document back — that would turn a transient deletion into
    /// permanent data loss. The action is simply dropped.
    ///
    /// Seed is deliberately non-empty ("- [ ] Alpha" loaded into
    /// `app.doc` via `app_on_disk`'s `reload()`) so this exercises the
    /// "file existed and vanished mid-session" branch of `with_feed`'s
    /// NotFound handling, not the first-run branch covered by
    /// `with_feed_proceeds_on_missing_file_when_in_memory_doc_has_no_items`
    /// below.
    #[test]
    fn action_on_deleted_feed_drops_and_does_not_create_empty_file() {
        let (mut app, _fake, _dir) = app_on_disk("- [ ] Alpha\n");
        std::fs::remove_file(&app.feed_path).unwrap();

        app.apply(Action::Advance(ItemKey {
            title: "Alpha".into(),
            state: State::Open,
        }));

        assert!(
            !app.feed_path.exists(),
            "a deleted feed must not be recreated (even empty) by a dropped action"
        );
        let msg = app.status_msg.as_deref().unwrap();
        assert!(
            msg.contains("missing") || msg.contains("dropped"),
            "expected a dropped-action status message, got: {msg}"
        );
    }

    /// User-feedback bug: on first run the default feed path doesn't exist
    /// yet, so `with_feed`'s NotFound handling used to drop every action —
    /// new users could never create their first item. When the in-memory
    /// doc has no items (fresh/empty session, nothing to lose), a
    /// mid-action NotFound must proceed with an empty Document instead of
    /// dropping, letting `save_atomic` create the file via its
    /// `create_dir_all`.
    /// The sidebar can't redraw while it waits for the lock, so it gives up
    /// fast — well inside the CLI's 5 s — and says the feed is busy.
    #[test]
    fn a_sidebar_write_on_a_held_lock_gives_up_within_a_quarter_second() {
        let (mut app, _fake, _dir) = app_on_disk("# Feed\n\n- [x] Alpha\n");
        let held = std::fs::File::create(lock::lock_path(&app.feed_path)).unwrap();
        held.lock().unwrap();

        let start = std::time::Instant::now();
        app.apply(Action::Sweep);
        let waited = start.elapsed();

        assert!(
            waited < std::time::Duration::from_secs(1),
            "waited {waited:?}"
        );
        assert!(
            waited >= std::time::Duration::from_millis(200),
            "waited {waited:?}"
        );
        assert!(app.status_msg.as_deref().unwrap().contains("feed busy"));
    }

    #[test]
    fn with_feed_proceeds_on_missing_file_when_in_memory_doc_has_no_items() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("feed.md"); // deliberately never created
        let mut app = App::new(path.clone(), test_cfg(), Box::new(FakeHerdr::default()));
        assert!(!path.exists());

        app.with_feed(|doc| {
            ops::add(doc, "First item", &[], Zone::Human);
            Ok(Outcome::Changed(None))
        });

        assert!(path.exists(), "first-run create must create the feed file");
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("First item"));
    }

    /// Same bug, exercised through the real create flow (`a` → type title →
    /// ^S) rather than calling `with_feed` directly, so the fix is proven at
    /// the level the user actually hit it.
    #[test]
    fn create_modal_save_creates_feed_file_on_first_run() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("feed.md"); // deliberately never created
        let mut app = App::new(path.clone(), test_cfg(), Box::new(FakeHerdr::default()));
        assert!(!path.exists());

        app.apply(Action::OpenCreate);
        assert!(app.modal_active());
        // Category is focused first (spec 2026-09-16 §2); Tab past it to
        // Title, leaving Category empty (pre-category fallback behavior).
        press(&mut app, KeyCode::Tab);
        type_str(&mut app, "First item");
        press_ctrl(&mut app, 's');

        assert!(!app.modal_active());
        assert!(
            path.exists(),
            "first-run create-via-modal must create the feed file"
        );
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("First item"));
    }

    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    /// Arbitrary but realistic terminal size for driving modal events in
    /// tests that don't care about exact click geometry (those compute
    /// their own coordinates via `modal::edit_layout`).
    const TEST_SIZE: (u16, u16) = (80, 24);

    fn press(app: &mut App, code: KeyCode) {
        app.handle_modal_event(
            Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
            TEST_SIZE,
        );
    }

    fn press_ctrl(app: &mut App, c: char) {
        app.handle_modal_event(
            Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)),
            TEST_SIZE,
        );
    }

    fn type_str(app: &mut App, s: &str) {
        for c in s.chars() {
            press(app, KeyCode::Char(c));
        }
    }

    fn press_shift(app: &mut App, code: KeyCode) {
        app.handle_modal_event(
            Event::Key(KeyEvent::new(code, KeyModifiers::SHIFT)),
            TEST_SIZE,
        );
    }

    // --- Text selection: system-clipboard drain -----------------------------
    //
    // `edit_step` (modal.rs) stays pure — it only records the yanked text in
    // `EditModal::pending_clipboard` on Ctrl+C/Ctrl+X. These tests cover the
    // drain wiring in `handle_modal_event` (pending_clipboard -> the
    // injected `clipboard` sink -> status_msg), NOT the real
    // `clipboard::copy` spawn (that would shell out to a real `pbcopy` and
    // touch the developer's actual clipboard on every `cargo test` run —
    // `clipboard::choose_command`'s own unit tests in clipboard.rs cover the
    // platform-tool choice instead). The injected sink below deliberately
    // fails, embedding the received text in the error, so asserting on
    // `status_msg` proves both that the drain fired AND what text it passed.
    struct FailingSink;
    impl ClipboardSink for FailingSink {
        fn copy(&mut self, text: &str) -> anyhow::Result<()> {
            anyhow::bail!("test-sink:{text}")
        }
    }

    #[test]
    fn copy_step_drains_pending_clipboard_through_the_injected_sink() {
        let (mut app, _fake, _dir) = app_on_disk("# Feed\n\n- [ ] A\n");
        app.clipboard = Box::new(FailingSink);
        app.apply(Action::OpenCreate);
        press(&mut app, KeyCode::Tab); // Category -> Title
        press(&mut app, KeyCode::Tab); // Title -> Body
        type_str(&mut app, "hello");
        for _ in 0..5 {
            press_shift(&mut app, KeyCode::Left); // select "hello" back from the end
        }
        press_ctrl(&mut app, 'c');

        assert_eq!(
            app.status_msg.as_deref(),
            Some("clipboard: test-sink:hello"),
            "the drain must call the injected sink with the copied text"
        );
        let Modal::Edit(m) = &app.modal else {
            panic!("expected edit modal")
        };
        assert_eq!(
            m.pending_clipboard, None,
            "pending_clipboard must be drained (one-shot), not left set"
        );
    }

    #[test]
    fn copy_step_reports_the_char_count_when_the_sink_succeeds() {
        let (mut app, _fake, _dir) = app_on_disk("# Feed\n\n- [ ] A\n");
        app.clipboard = Box::new(crate::tui::clipboard::FakeClipboard::default());
        app.apply(Action::OpenCreate);
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Tab);
        type_str(&mut app, "hi");
        press_shift(&mut app, KeyCode::Left);
        press_shift(&mut app, KeyCode::Left);
        press_ctrl(&mut app, 'c');
        assert_eq!(app.status_msg.as_deref(), Some("Copied 2 chars"));
    }

    #[test]
    fn no_selection_ctrl_c_never_touches_the_sink() {
        let (mut app, _fake, _dir) = app_on_disk("# Feed\n\n- [ ] A\n");
        app.clipboard = Box::new(FailingSink);
        app.apply(Action::OpenCreate);
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Tab);
        type_str(&mut app, "hi");
        press_ctrl(&mut app, 'c'); // nothing selected
        assert_eq!(
            app.status_msg, None,
            "no selection means no copy, so the sink is never called"
        );
    }

    /// Scope change (round-2 feedback item 5): the create modal's section
    /// picker is dead UI — sidebar-created items are always the human's and,
    /// with the Category field left blank, land at the end of the first
    /// human section (agents create their own items via the CLI into
    /// `## Agent`, and can relocate items later by editing the feed).
    /// Category is focused first on create (spec 2026-09-16 §2); Tab past
    /// it, leaving it empty, to exercise the pre-category fallback.
    #[test]
    fn create_modal_adds_to_first_human_section() {
        let (mut app, _fake, _dir) = app_on_disk("# Feed\n\n- [ ] A\n\n## Later\n\n- [ ] L1\n");
        app.apply(Action::OpenCreate);
        assert!(app.modal_active());
        let Modal::Edit(m) = &app.modal else {
            panic!("expected edit modal")
        };
        assert_eq!(m.focus, EditFocus::Category);
        press(&mut app, KeyCode::Tab);
        type_str(&mut app, "New item");
        press(&mut app, KeyCode::Enter); // → Body
        type_str(&mut app, "ctx");
        press_ctrl(&mut app, 's');
        assert!(!app.modal_active());
        assert!(feed_text(&app).contains("- [ ] A\n- [ ] New item\n  ctx\n"));
        // Never landed in the named "## Later" section.
        assert!(!feed_text(&app).contains("- [ ] L1\n- [ ] New item"));
    }

    #[test]
    fn create_modal_empty_title_rejected() {
        let (mut app, _fake, _dir) = app_on_disk("# Feed\n\n- [ ] A\n");
        app.apply(Action::OpenCreate);
        press_ctrl(&mut app, 's'); // empty title
        assert!(app.modal_active());
        assert_eq!(app.status_msg.as_deref(), Some("title required"));
    }

    // --- Task 10: save wiring — create in category, move on edit -----------

    #[test]
    fn create_with_category_lands_in_that_section_creating_it() {
        let (mut app, _fake, _dir) = app_on_disk("# Feed\n\n- [ ] A\n\n## Agent\n");
        app.apply(Action::OpenCreate);
        type_str(&mut app, "Work"); // Category field is focused first
        press(&mut app, KeyCode::Enter); // → Title
        type_str(&mut app, "New item");
        press_ctrl(&mut app, 's');
        assert!(!app.modal_active());
        let out = feed_text(&app);
        assert!(out.contains("## Work\n\n- [ ] New item\n"), "got:\n{out}");
        assert!(
            out.find("## Work").unwrap() < out.find("## Agent").unwrap(),
            "got:\n{out}"
        );
    }

    #[test]
    fn create_with_existing_category_appends_case_insensitive() {
        let (mut app, _fake, _dir) = app_on_disk("# Feed\n\n## Work\n\n- [ ] W\n");
        app.apply(Action::OpenCreate);
        type_str(&mut app, "work");
        press(&mut app, KeyCode::Enter);
        type_str(&mut app, "New item");
        press_ctrl(&mut app, 's');
        let out = feed_text(&app);
        assert!(out.contains("- [ ] W\n- [ ] New item\n"), "got:\n{out}");
        assert!(
            !out.contains("## work"),
            "must not duplicate the section:\n{out}"
        );
    }

    /// Written after `release_item` rather than before it — noted honestly.
    /// It covers the one path the modal and ops tests don't: modal step →
    /// relocate → unclaim → atomic save.
    #[test]
    fn the_modal_release_button_clears_the_tag_on_disk() {
        let (mut app, _fake, _dir) = app_on_disk("# Feed\n\n- [~] T @agent(claude:abc)\n  ctx\n");
        let key = ItemKey {
            title: "T".into(),
            state: State::InProgress,
        };

        app.release_item(key);

        let out = feed_text(&app);
        assert!(out.contains("- [ ] T\n"), "got:\n{out}");
        assert!(!out.contains("@agent"), "tag should be gone:\n{out}");
        assert!(out.contains("  ctx"), "body must survive:\n{out}");
        assert_eq!(app.status_msg.as_deref(), Some("claim released"));
    }

    #[test]
    fn edit_changing_category_moves_item_with_body() {
        let (mut app, _fake, _dir) = app_on_disk(
            "# Feed\n\n## Work\n\n- [~] T @agent(claude:abc)\n  ctx\n\n## Chores\n\n- [ ] C\n",
        );
        app.apply(Action::OpenEdit(ItemKey {
            title: "T".into(),
            state: State::InProgress,
        }));
        let Modal::Edit(m) = &app.modal else {
            panic!("expected edit modal")
        };
        assert_eq!(m.category_text(), "Work"); // prefilled
                                               // A categorized item opens on Title — Tab around to Category. This
                                               // item is claimed, so Release sits in the ring too:
                                               // Title → Body → Save → Cancel → Release → Delete → Category.
        for _ in 0..6 {
            press(&mut app, KeyCode::Tab);
        }
        // Cursor parks at the START of a prefilled field (viewport-open
        // fix); jump to the end before backspacing "Work" away.
        press(&mut app, KeyCode::End);
        for _ in 0..4 {
            press(&mut app, KeyCode::Backspace);
        }
        type_str(&mut app, "Chores");
        press_ctrl(&mut app, 's');
        let out = feed_text(&app);
        assert!(
            out.contains("- [ ] C\n- [~] T @agent(claude:abc)\n  ctx\n"),
            "got:\n{out}"
        );
        assert!(out.contains("## Work"), "emptied heading kept:\n{out}");
    }

    #[test]
    fn edit_clearing_category_moves_item_to_uncategorized() {
        let (mut app, _fake, _dir) =
            app_on_disk("# Feed\n\n- [ ] A\n\n## Work\n\n- [ ] T\n  ctx\n");
        app.apply(Action::OpenEdit(ItemKey {
            title: "T".into(),
            state: State::Open,
        }));
        let Modal::Edit(m) = &app.modal else {
            panic!("expected edit modal")
        };
        assert_eq!(m.category_text(), "Work"); // prefilled
                                               // A categorized item opens on Title — Tab around to Category
                                               // (Title → Body → Save → Cancel → Delete → Category).
        for _ in 0..5 {
            press(&mut app, KeyCode::Tab);
        }
        // Cursor parks at the START of a prefilled field (viewport-open
        // fix); jump to the end before backspacing "Work" away.
        press(&mut app, KeyCode::End);
        for _ in 0..4 {
            press(&mut app, KeyCode::Backspace); // clear "Work"
        }
        press_ctrl(&mut app, 's');
        let out = feed_text(&app);
        assert!(
            out.contains("- [ ] A\n- [ ] T\n  ctx\n"),
            "cleared item must join the uncategorized region with body intact, got:\n{out}"
        );
        assert!(out.contains("## Work"), "emptied heading kept:\n{out}");
    }

    #[test]
    fn edit_keeping_category_does_not_move_and_stays_byte_stable() {
        let text = "# Feed\n\n## Work\n\n- [ ] First\n- [ ] Second\n";
        let (mut app, _fake, _dir) = app_on_disk(text);
        app.apply(Action::OpenEdit(ItemKey {
            title: "First".into(),
            state: State::Open,
        }));
        press_ctrl(&mut app, 's'); // change nothing
        assert_eq!(feed_text(&app), text, "untouched save must be byte-stable");
    }

    #[test]
    fn reserved_category_rejected_with_status() {
        let (mut app, _fake, _dir) = app_on_disk("# Feed\n\n- [ ] A\n");
        app.apply(Action::OpenCreate);
        type_str(&mut app, "Agent");
        press(&mut app, KeyCode::Enter);
        type_str(&mut app, "Sneaky");
        press_ctrl(&mut app, 's');
        assert!(app.modal_active(), "save must be refused");
        assert_eq!(
            app.status_msg.as_deref(),
            Some("\"Agent\" is a reserved section")
        );
    }

    #[test]
    fn empty_category_keeps_first_human_section_behavior() {
        let (mut app, _fake, _dir) = app_on_disk("# Feed\n\n- [ ] A\n\n## Later\n\n- [ ] L1\n");
        app.apply(Action::OpenCreate);
        press(&mut app, KeyCode::Enter); // empty Category → Title
        type_str(&mut app, "New item");
        press_ctrl(&mut app, 's');
        assert!(feed_text(&app).contains("- [ ] A\n- [ ] New item\n"));
    }

    #[test]
    fn edit_modal_updates_title_and_body() {
        let (mut app, _fake, _dir) = app_on_disk("- [~] Old @agent(claude:abc)\n  old body\n");
        app.apply(Action::OpenEdit(ItemKey {
            title: "Old".into(),
            state: State::InProgress,
        }));
        let Modal::Edit(m) = &app.modal else {
            panic!("expected edit modal")
        };
        assert_eq!(m.title_text(), "Old");
        assert_eq!(m.body_lines(), vec!["old body"]);
        // Category is focused first (spec 2026-09-16 §2); Tab past it to
        // reach the title, whose cursor now starts at the FRONT (viewport-
        // open fix) — jump to End so typing "er" appends "Older" as before.
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::End);
        type_str(&mut app, "er");
        press_ctrl(&mut app, 's');
        let text = feed_text(&app);
        assert!(
            text.contains("Older") && text.contains("@agent(claude:abc)"),
            "got:\n{text}"
        );
    }

    #[test]
    fn delete_requires_confirm() {
        let (mut app, _fake, _dir) = app_on_disk("- [ ] Doomed\n  ctx\n- [ ] Keeper\n");
        app.apply(Action::OpenEdit(ItemKey {
            title: "Doomed".into(),
            state: State::Open,
        }));
        press_ctrl(&mut app, 'd');
        assert!(matches!(app.modal, Modal::ConfirmDelete(_)));
        press(&mut app, KeyCode::Char('n')); // back out
        assert!(matches!(app.modal, Modal::Edit(_)));
        press_ctrl(&mut app, 'd');
        press(&mut app, KeyCode::Char('y'));
        assert!(!app.modal_active());
        assert_eq!(feed_text(&app), "- [ ] Keeper\n");
    }

    #[test]
    fn esc_cancels_without_writing() {
        let (mut app, _fake, _dir) = app_on_disk("- [ ] A\n");
        app.apply(Action::OpenEdit(ItemKey {
            title: "A".into(),
            state: State::Open,
        }));
        type_str(&mut app, "bc");
        press(&mut app, KeyCode::Esc);
        assert!(!app.modal_active());
        assert_eq!(feed_text(&app), "- [ ] A\n");
    }

    #[test]
    fn done_view_shows_archive_only() {
        let (mut app, _fake, _dir) = app_on_disk(
            "# Feed\n\n- [ ] Active\n\n# Done\n\n## Feed\n\n- [x] Old @done(2026-09-01)\n\n# Notes\n\nprose\n",
        );
        app.apply(Action::OpenDoneView);
        assert!(matches!(app.modal, Modal::DoneView(_)));
        let text = app.archive_text();
        assert!(text.contains("- [x] Old @done(2026-09-01)"));
        assert!(!text.contains("Active"));
        assert!(!text.contains("prose")); // stops at the next level-1 heading
    }

    #[test]
    fn done_view_without_archive_says_so() {
        let (app, _fake, _dir) = app_on_disk("- [ ] A\n");
        assert_eq!(app.archive_text(), "No archived items yet.");
    }

    #[test]
    fn file_view_shows_raw_feed_and_e_requests_editor() {
        let (mut app, _fake, _dir) = app_on_disk("- [ ] A\n");
        app.editor_cmd = Some("true".into()); // injected — no env mutation in tests
        app.apply(Action::OpenFileView);
        assert!(matches!(app.modal, Modal::FileView(_)));
        assert_eq!(app.file_text(), "- [ ] A\n");
        press(&mut app, KeyCode::Char('e'));
        assert!(!app.modal_active());
        let expected = app.feed_path.clone();
        assert_eq!(app.take_editor_request(), Some(expected));
        assert_eq!(app.take_editor_request(), None); // one-shot
    }

    #[test]
    fn viewer_esc_closes_after_scrolling() {
        let (mut app, _fake, _dir) = app_on_disk("- [ ] A\n");
        app.apply(Action::OpenDoneView);
        press(&mut app, KeyCode::Down);
        assert!(matches!(app.modal, Modal::DoneView(_)));
        press(&mut app, KeyCode::Esc);
        assert!(!app.modal_active());
    }

    #[test]
    fn open_editor_without_editor_configured_reports() {
        let (mut app, _fake, _dir) = app_on_disk("- [ ] A\n");
        app.editor_cmd = None; // as if $EDITOR were unset — no env mutation
        app.apply(Action::OpenEditor);
        assert_eq!(app.take_editor_request(), None);
        assert!(app.status_msg.as_deref().unwrap().contains("$EDITOR"));
    }

    // --- Round-2 item 4: modal auto-zoom -----------------------------------
    //
    // When the sidebar knows its own herdr pane id, opening any modal
    // (edit/create/DoneView/FileView) zooms that pane to fill the whole
    // tab; closing it (Save/Cancel/Esc/viewer close) unzooms. Outside herdr
    // (no pane id) it's a no-op — the modal stays in-pane.

    #[test]
    fn create_modal_zooms_pane_on_open_and_off_on_cancel() {
        let (mut app, fake, _dir) = app_on_disk("- [ ] A\n");
        app.herdr_pane_id = Some("w1:p1".into());
        app.apply(Action::OpenCreate);
        assert_eq!(fake.log.borrow().as_slice(), ["zoom_pane w1:p1 on"]);
        press(&mut app, KeyCode::Esc);
        assert!(!app.modal_active());
        assert_eq!(
            fake.log.borrow().as_slice(),
            ["zoom_pane w1:p1 on", "zoom_pane w1:p1 off"]
        );
    }

    #[test]
    fn edit_modal_zooms_pane_on_open_and_off_on_save() {
        let (mut app, fake, _dir) = app_on_disk("- [ ] A\n");
        app.herdr_pane_id = Some("w1:p1".into());
        app.apply(Action::OpenEdit(ItemKey {
            title: "A".into(),
            state: State::Open,
        }));
        assert_eq!(fake.log.borrow().as_slice(), ["zoom_pane w1:p1 on"]);
        press_ctrl(&mut app, 's');
        assert!(!app.modal_active());
        assert_eq!(
            fake.log.borrow().as_slice(),
            ["zoom_pane w1:p1 on", "zoom_pane w1:p1 off"]
        );
    }

    #[test]
    fn viewer_modals_zoom_pane_on_open_and_off_on_close() {
        let (mut app, fake, _dir) = app_on_disk("- [ ] A\n");
        app.herdr_pane_id = Some("w1:p1".into());

        app.apply(Action::OpenDoneView);
        assert_eq!(fake.log.borrow().as_slice(), ["zoom_pane w1:p1 on"]);
        press(&mut app, KeyCode::Esc);
        assert_eq!(
            fake.log.borrow().as_slice(),
            ["zoom_pane w1:p1 on", "zoom_pane w1:p1 off"]
        );

        fake.log.borrow_mut().clear();
        app.apply(Action::OpenFileView);
        assert_eq!(fake.log.borrow().as_slice(), ["zoom_pane w1:p1 on"]);
        press(&mut app, KeyCode::Esc);
        assert_eq!(
            fake.log.borrow().as_slice(),
            ["zoom_pane w1:p1 on", "zoom_pane w1:p1 off"]
        );
    }

    /// The ConfirmDelete sub-state stays inside the same "modal open"
    /// lifecycle — entering/backing out of it must not toggle zoom again;
    /// only the eventual transition to `Modal::None` (confirmed delete)
    /// unzooms.
    #[test]
    fn confirm_delete_substate_does_not_toggle_zoom() {
        let (mut app, fake, _dir) = app_on_disk("- [ ] Doomed\n");
        app.herdr_pane_id = Some("w1:p1".into());
        app.apply(Action::OpenEdit(ItemKey {
            title: "Doomed".into(),
            state: State::Open,
        }));
        assert_eq!(fake.log.borrow().as_slice(), ["zoom_pane w1:p1 on"]);
        press_ctrl(&mut app, 'd'); // -> ConfirmDelete
        press(&mut app, KeyCode::Char('n')); // back out to Edit
        assert!(matches!(app.modal, Modal::Edit(_)));
        assert_eq!(
            fake.log.borrow().as_slice(),
            ["zoom_pane w1:p1 on"],
            "no extra zoom toggles while staying inside the modal"
        );
        press_ctrl(&mut app, 'd');
        press(&mut app, KeyCode::Char('y')); // confirm delete
        assert!(!app.modal_active());
        assert_eq!(
            fake.log.borrow().as_slice(),
            ["zoom_pane w1:p1 on", "zoom_pane w1:p1 off"]
        );
    }

    #[test]
    fn modal_zoom_is_noop_without_herdr_pane_id() {
        let (mut app, fake, _dir) = app_on_disk("- [ ] A\n");
        app.herdr_pane_id = None; // outside herdr / pane id not yet discovered
        app.apply(Action::OpenCreate);
        press(&mut app, KeyCode::Esc);
        assert!(
            fake.log.borrow().is_empty(),
            "no herdr calls when pane id absent"
        );
    }

    // --- Round-5: collapsed-rail status counts ------------------------------

    #[test]
    fn open_task_count_counts_open_and_in_progress_only() {
        let (app, _fake, _dir) = app_on_disk(SAMPLE);
        // SAMPLE: "Fix auth redirect loop" [ ], "Migrate CI" [~], "Evaluate
        // pnpm catalogs" [ ] are open/in-progress; "Add retry..." is [?]
        // (excluded — its own indicator); the two Done items are archived
        // (excluded — never even reach `rows`).
        assert_eq!(app.open_task_count(), 3);
    }

    #[test]
    fn review_task_count_counts_only_question_state_items() {
        let (app, _fake, _dir) = app_on_disk(SAMPLE);
        assert_eq!(app.review_task_count(), 1);
    }

    #[test]
    fn any_linked_agent_blocked_false_when_no_agent_statuses_known() {
        let (app, _fake, _dir) = app_on_disk(SAMPLE);
        assert!(!app.any_linked_agent_blocked());
    }

    #[test]
    fn any_linked_agent_blocked_true_when_a_linked_agent_reports_blocked() {
        let (mut app, _fake, _dir) = app_on_disk(SAMPLE);
        app.statuses.insert(
            "0198f3ab".into(),
            AgentInfo {
                pane_id: "w1:p7".into(),
                kind: "claude".into(),
                session_id: "0198f3ab".into(),
                status: AgentStatus::Blocked,
            },
        );
        assert!(app.any_linked_agent_blocked());
    }

    #[test]
    fn any_linked_agent_blocked_false_when_linked_agent_is_merely_working() {
        let (mut app, _fake, _dir) = app_on_disk(SAMPLE);
        app.statuses.insert(
            "0198f3ab".into(),
            AgentInfo {
                pane_id: "w1:p7".into(),
                kind: "claude".into(),
                session_id: "0198f3ab".into(),
                status: AgentStatus::Working,
            },
        );
        assert!(!app.any_linked_agent_blocked());
    }

    #[test]
    fn a_pushed_status_updates_the_linked_agent_without_a_resync() {
        let (mut app, _fake, _dir) = app_on_disk(SAMPLE);
        app.on_event(crate::tui::AppEvent::Agents(vec![AgentInfo {
            pane_id: "w1:p7".into(),
            kind: "claude".into(),
            session_id: "0198f3ab".into(),
            status: AgentStatus::Working,
        }]));
        assert!(!app.any_linked_agent_blocked());

        app.on_event(crate::tui::AppEvent::AgentStatus {
            pane_id: "w1:p7".into(),
            status: AgentStatus::Blocked,
        });
        assert!(app.any_linked_agent_blocked());

        // A push for a pane we don't know is ignored, not invented.
        app.on_event(crate::tui::AppEvent::AgentStatus {
            pane_id: "w9:p1".into(),
            status: AgentStatus::Done,
        });
        assert_eq!(app.statuses.len(), 1);
    }

    #[test]
    fn modal_zoom_failure_degrades_silently() {
        let (mut app, _fake, _dir) = app_on_disk("- [ ] A\n");
        app.herdr_pane_id = Some("w1:p1".into());
        app.herdr = Box::new(FakeHerdr {
            fail: true,
            ..FakeHerdr::default()
        });
        app.apply(Action::OpenCreate);
        assert!(app.modal_active(), "modal still opens even if zoom fails");
        press(&mut app, KeyCode::Esc);
        assert!(
            !app.modal_active(),
            "modal still closes even if unzoom fails"
        );
    }
}
