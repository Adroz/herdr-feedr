//! PROTOTYPE — throwaway. Answers map #106 ticket #107:
//! "What does a probe row look like, and what does a click do?"
//!
//! Five takes on the probe row at the bottom of the feed sidebar, switchable
//! with ←/→ (or a click on the bar at the bottom):
//!   A Row + menu   — one row per probe; a click acts, or opens a menu above the row
//!   B Drawer       — a click opens the row in place; actions are lines in the drawer
//!   C Chips + card — all probes on one line; a click swaps the list for a card
//!   D Verb on row  — the right end of the row names what a click there does
//!   E Row + drawer — THE VERDICT: A's click rule with B's drawer
//!
//! Run: cargo run --example probe_prototype
//!   In a wide terminal the sidebar sits at the left with the full state and the
//!   keys beside it. In a pane 48 columns or narrower it fills the pane, like the
//!   real sidebar. `--dump` prints every variant's scenes as text and exits.
//!
//! Nothing is probed, started or destroyed: every probe and action is a stub
//! with a fake clock (12x). Not production code.

use std::time::{Duration, Instant};

use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, MouseButton,
    MouseEventKind,
};
use ratatui::{
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear, Paragraph, Wrap},
    Frame,
};

// The sidebar's palette (src/tui/theme.rs).
const SURFACE1: Color = Color::Rgb(0x45, 0x47, 0x5a);
const MANTLE: Color = Color::Rgb(0x18, 0x18, 0x25);
const BASE: Color = Color::Rgb(0x1e, 0x1e, 0x2e);
const TEXT: Color = Color::Rgb(0xcd, 0xd6, 0xf4);
const LAVENDER: Color = Color::Rgb(0xb4, 0xbe, 0xfe);
const YELLOW: Color = Color::Rgb(0xf9, 0xe2, 0xaf);
const MAUVE: Color = Color::Rgb(0xcb, 0xa6, 0xf7);
const GREEN: Color = Color::Rgb(0xa6, 0xe3, 0xa1);
const OVERLAY1: Color = Color::Rgb(0x7f, 0x84, 0x9c);
const OVERLAY0: Color = Color::Rgb(0x6c, 0x70, 0x86);
const RED: Color = Color::Rgb(0xf3, 0x8b, 0xa8);
const PEACH: Color = Color::Rgb(0xfa, 0xb3, 0x87);

const SPEED: f64 = 12.0; // fake seconds per real second
const WIDTHS: [u16; 3] = [20, 30, 46];
const PLACEMENTS: [&str; 3] = ["above Done", "below the toolbar", "own ruled block"];
const COUNTS: [&str; 3] = ["1 probe", "3 probes", "8, one per state"];
const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const FAIL: &str = "exit 1 after 5:00. Timed out waiting for the machine to answer on port 22 \
                    (last error: connection refused). Nothing was changed.";
const VARIANTS: [(&str, &str); 5] = [
    (
        "Row + menu",
        "One row per probe. A click runs the action when there is exactly one and it is safe \
         (take, start). Otherwise it opens a menu above the row. Give back asks in a modal. A \
         failed action turns the row red; a click opens the reason.",
    ),
    (
        "Drawer",
        "A click opens the row in place: detail, then one line per action. Give back swaps \
         those lines for yes / keep. A failed action opens the drawer by itself, with the \
         reason wrapped. No modals.",
    ),
    (
        "Chips + card",
        "All probes share one line, however many there are. A click on a chip swaps the list \
         for that probe's card: state, reason, actions, recent actions. Nothing acts from the \
         chip itself.",
    ),
    (
        "Verb on the row",
        "The right end of the row names what a click there does. A click on the name turns to \
         the next choice. Give back arms for 3 s; a second click does it. A failure sits above \
         the rows until clicked.",
    ),
    (
        "Row + drawer (the verdict)",
        "A click runs the action when there is exactly one and it is safe (take, start). \
         Otherwise it opens the row in place: detail, one line per action, the give-back \
         question, a running action and where it began, or why an action failed. A start \
         begun in another sidebar looks the same on the row.",
    ),
];

fn fg(c: Color) -> Style {
    Style::default().fg(c)
}
fn bold(s: Style) -> Style {
    s.add_modifier(Modifier::BOLD)
}
fn muted() -> Style {
    fg(OVERLAY0)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum St {
    None,
    Asleep,
    Up,
    Broken,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Act {
    Take,
    Start,
    GiveBack,
}

impl Act {
    fn verb(self) -> &'static str {
        match self {
            Act::Take => "take",
            Act::Start => "start",
            Act::GiveBack => "give back",
        }
    }
    fn ing(self) -> &'static str {
        match self {
            Act::Take => "taking",
            Act::Start => "starting",
            Act::GiveBack => "giving back",
        }
    }
    /// How long the stub runs, in fake seconds.
    fn secs(self) -> f64 {
        match self {
            Act::Take => 150.0,
            Act::Start => 95.0,
            Act::GiveBack => 40.0,
        }
    }
    fn destroys(self) -> bool {
        self == Act::GiveBack
    }
}

#[derive(Clone)]
struct Run {
    act: Act,
    t0: f64,
    elsewhere: bool,
}

#[derive(Clone)]
struct Probe {
    name: &'static str,
    pool: bool,      // can be taken and given back
    startable: bool, // can be started when asleep
    st: St,
    since: f64,
    detail: &'static str,
    run: Option<Run>,
    err: Option<(Act, String)>,
    hist: Vec<String>,
}

impl Probe {
    fn actions(&self) -> Vec<Act> {
        if self.run.is_some() {
            return vec![];
        }
        let mut v = vec![];
        match self.st {
            St::None => {
                if self.pool {
                    v.push(Act::Take)
                }
            }
            St::Asleep | St::Broken => {
                if self.startable {
                    v.push(Act::Start)
                }
                if self.pool {
                    v.push(Act::GiveBack)
                }
            }
            St::Up => {
                if self.pool {
                    v.push(Act::GiveBack)
                }
            }
            St::Unknown => {}
        }
        v
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Row(usize),
    Name(usize),
    Verb(usize),
    Chip(usize),
    Do(usize, Act),
    Ask(usize),
    Yes(usize),
    No,
    Retry(usize),
    Dismiss(usize),
    Back,
    Backdrop,
    Chevron,
    Rail,
    Prev,
    Next,
    Noop,
}

/// One line of sidebar with its click zones (`x0..x1` within the line).
struct BRow {
    line: Line<'static>,
    hits: Vec<(u16, u16, Hit)>,
    anchor: Option<usize>,
}

impl BRow {
    fn plain(line: Line<'static>) -> Self {
        BRow {
            line,
            hits: vec![],
            anchor: None,
        }
    }
    fn hit(line: Line<'static>, h: Hit) -> Self {
        BRow {
            line,
            hits: vec![(0, u16::MAX, h)],
            anchor: None,
        }
    }
}

struct App {
    probes: Vec<Probe>,
    count: usize,
    now: f64,
    born: Instant,
    variant: usize,
    width_ix: usize,
    placement: usize,
    collapsed: bool,
    sel: usize,
    fail_next: bool,
    status: Option<(String, Instant)>,
    log: Vec<String>,
    // transient UI
    menu: Option<usize>,               // A
    viewer: Option<usize>,             // A
    confirm: Option<(usize, Instant)>, // A, B, C
    open: Option<usize>,               // B
    card: Option<usize>,               // C
    face: Vec<usize>,                  // D
    armed: Option<(usize, Instant)>,   // D
    hits: Vec<(Rect, Hit)>,
    row_y: Vec<u16>,
}

fn mk(
    name: &'static str,
    pool: bool,
    startable: bool,
    st: St,
    now: f64,
    age: f64,
    detail: &'static str,
) -> Probe {
    Probe {
        name,
        pool,
        startable,
        st,
        since: now - age,
        detail,
        run: None,
        err: None,
        hist: vec![],
    }
}

fn probes(count: usize, now: f64) -> Vec<Probe> {
    let h = 3600.0;
    let devbox = mk(
        "devbox",
        true,
        true,
        St::Up,
        now,
        2.0 * h,
        "4 cpu, idle 14m",
    );
    let preview = mk(
        "preview",
        false,
        true,
        St::Asleep,
        now,
        3.0 * h,
        "sleeps after 30m idle",
    );
    let vpn = mk("vpn", false, false, St::Up, now, 120.0 * h, "view only");
    match count {
        0 => vec![devbox],
        1 => vec![devbox, preview, vpn],
        _ => {
            let mut starting = mk("devbox", true, true, St::Asleep, now, h, "4 cpu");
            starting.run = Some(Run {
                act: Act::Start,
                t0: now - 83.0,
                elsewhere: false,
            });
            let mut taking = mk("staging", true, true, St::None, now, 9.0 * h, "");
            taking.run = Some(Run {
                act: Act::Take,
                t0: now - 40.0,
                elsewhere: true,
            });
            let mut failed = mk("db", true, true, St::Asleep, now, 5.0 * h, "");
            failed.err = Some((Act::Start, FAIL.into()));
            vec![
                mk("gpu", true, true, St::None, now, 26.0 * h, "none taken"),
                preview,
                starting,
                taking,
                vpn,
                mk(
                    "runner",
                    true,
                    true,
                    St::Broken,
                    now,
                    0.4 * h,
                    "health check failing: disk full",
                ),
                mk(
                    "cache",
                    false,
                    true,
                    St::Unknown,
                    now,
                    0.2 * h,
                    "probe timed out after 5 s; last answer 12m ago",
                ),
                failed,
            ]
        }
    }
}

fn age(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    match s {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m", s / 60),
        3600..=86399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

fn el(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn ell(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n <= w {
        s.to_string()
    } else if w == 0 {
        String::new()
    } else {
        let mut out: String = s.chars().take(w - 1).collect();
        out.push('…');
        out
    }
}

fn wrap(s: &str, w: usize) -> Vec<String> {
    let w = w.max(4);
    let mut out = vec![];
    let mut cur = String::new();
    for word in s.split_whitespace() {
        let need = cur.chars().count() + usize::from(!cur.is_empty()) + word.chars().count();
        if need > w && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

impl App {
    fn new(count: usize) -> Self {
        let now = 1_000_000.0;
        let ps = probes(count, now);
        let n = ps.len();
        App {
            probes: ps,
            count,
            now,
            born: Instant::now(),
            variant: 0,
            width_ix: 0,
            placement: 0,
            collapsed: false,
            sel: 0,
            fail_next: false,
            status: None,
            log: vec![],
            menu: None,
            viewer: None,
            confirm: None,
            open: None,
            card: None,
            face: vec![0; n],
            armed: None,
            hits: vec![],
            row_y: vec![0; n],
        }
    }

    fn reset_ui(&mut self) {
        self.menu = None;
        self.viewer = None;
        self.confirm = None;
        self.open = None;
        self.card = None;
        self.armed = None;
        self.face = vec![0; self.probes.len()];
        self.row_y = vec![0; self.probes.len()];
    }

    fn say(&mut self, s: String) {
        self.log.push(s.clone());
        self.status = Some((s, Instant::now()));
    }

    fn spin(&self) -> &'static str {
        SPIN[(self.born.elapsed().as_millis() / 100) as usize % SPIN.len()]
    }

    fn state_text(&self, p: &Probe) -> (Vec<String>, Style) {
        let a = age(self.now - p.since);
        match p.st {
            St::None => (vec!["none".into()], muted()),
            St::Asleep => (vec![format!("asleep {a}"), "asleep".into()], fg(OVERLAY1)),
            St::Up => (vec![format!("up {a}"), "up".into()], fg(GREEN)),
            St::Broken => (vec!["broken".into()], fg(RED)),
            St::Unknown => (vec!["no answer".into(), "?".into()], fg(YELLOW)),
        }
    }

    fn glyph(&self, p: &Probe) -> Span<'static> {
        if let Some(r) = &p.run {
            let c = if r.act.destroys() { RED } else { YELLOW };
            return Span::styled(self.spin(), fg(c));
        }
        if p.err.is_some() {
            return Span::styled("!", bold(fg(RED)));
        }
        match p.st {
            St::None => Span::styled("◌", muted()),
            St::Asleep => Span::styled("○", fg(OVERLAY1)),
            St::Up => Span::styled("●", fg(GREEN)),
            St::Broken => Span::styled("✗", fg(RED)),
            St::Unknown => Span::styled("?", fg(YELLOW)),
        }
    }

    /// What the right end of a row says, longest form first.
    fn right(&self, p: &Probe) -> (Vec<String>, Style) {
        if let Some(r) = &p.run {
            let t = el(self.now - r.t0);
            let c = if r.act.destroys() { RED } else { YELLOW };
            return (vec![format!("{} {t}", r.act.verb()), t], fg(c));
        }
        if let Some((a, _)) = &p.err {
            return (
                vec![format!("{} failed", a.verb()), "failed".into()],
                fg(RED),
            );
        }
        self.state_text(p)
    }

    fn name_style(&self, p: &Probe) -> Style {
        if p.pool || p.startable {
            fg(TEXT)
        } else {
            fg(OVERLAY1)
        }
    }

    // ---- the stubbed actions ------------------------------------------------

    fn begin(&mut self, i: usize, a: Act) {
        if let Some(p) = self.probes.iter().find(|p| p.run.is_some()) {
            let r = p.run.as_ref().unwrap();
            let s = format!("busy: {} {}. One action at a time", r.act.ing(), p.name);
            self.say(s);
            return;
        }
        let now = self.now;
        let p = &mut self.probes[i];
        p.err = None;
        p.run = Some(Run {
            act: a,
            t0: now,
            elsewhere: false,
        });
        let s = format!("{}: {}", p.name, a.ing());
        self.say(s);
    }

    fn finish(&mut self, i: usize) {
        let now = self.now;
        let fail = std::mem::take(&mut self.fail_next);
        let p = &mut self.probes[i];
        let r = p.run.take().unwrap();
        let took = el(now - r.t0);
        let s = if fail {
            p.err = Some((r.act, FAIL.into()));
            p.hist.push(format!("{} failed {took}", r.act.verb()));
            format!("{}: {} failed", p.name, r.act.verb())
        } else {
            p.st = if r.act.destroys() { St::None } else { St::Up };
            p.since = now;
            p.hist.push(format!("{} ok {took}", r.act.verb()));
            format!(
                "{}: {}",
                p.name,
                if r.act.destroys() { "given back" } else { "up" }
            )
        };
        self.face[i] = 0;
        if fail && (self.variant == 1 || self.variant == 4) {
            self.open = Some(i);
            self.confirm = None;
        }
        self.say(s);
    }

    fn tick(&mut self, dt: f64) {
        self.now += dt * SPEED;
        for i in 0..self.probes.len() {
            let due = self.probes[i]
                .run
                .as_ref()
                .is_some_and(|r| self.now - r.t0 >= r.act.secs());
            if due {
                self.finish(i);
            }
        }
        if self
            .armed
            .is_some_and(|(_, t)| t.elapsed() >= Duration::from_secs(3))
        {
            self.armed = None;
        }
        if self
            .status
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() >= Duration::from_secs(8))
        {
            self.status = None;
        }
    }

    fn describe(&mut self, i: usize) {
        let p = &self.probes[i];
        let s = if let Some(r) = &p.run {
            format!(
                "{}: {} {}{}",
                p.name,
                r.act.ing(),
                el(self.now - r.t0),
                if r.elsewhere {
                    " (begun in another sidebar)"
                } else {
                    ""
                }
            )
        } else if p.st == St::Unknown {
            format!("{}: {}", p.name, p.detail)
        } else {
            format!("{}: {}, nothing to do", p.name, self.state_text(p).0[0])
        };
        self.say(s);
    }

    // ---- D: the faces of a row ----------------------------------------------

    /// `None` is the state text; `Some(a)` a verb a click runs.
    fn faces(&self, p: &Probe) -> Vec<Option<Act>> {
        let acts = p.actions();
        let mut v = vec![];
        let mut rest = acts.as_slice();
        if let Some(first) = acts.first().filter(|a| !a.destroys()) {
            v.push(Some(*first));
            rest = &acts[1..];
        }
        v.push(None);
        v.extend(rest.iter().map(|a| Some(*a)));
        v
    }

    // ---- clicks -------------------------------------------------------------

    fn click(&mut self, x: u16, y: u16) {
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|(r, _)| r.contains(Position::new(x, y)))
            .map(|(_, h)| *h);
        match hit {
            Some(h) => self.on_hit(h),
            None => self.armed = None,
        }
    }

    fn on_hit(&mut self, h: Hit) {
        if !matches!(h, Hit::Yes(_)) {
            self.armed = None;
        }
        match h {
            Hit::Prev => self.set_variant((self.variant + VARIANTS.len() - 1) % VARIANTS.len()),
            Hit::Next => self.set_variant((self.variant + 1) % VARIANTS.len()),
            Hit::Chevron => self.collapsed = true,
            Hit::Rail => self.collapsed = false,
            Hit::Backdrop => {
                self.menu = None;
                self.viewer = None;
                self.confirm = None;
            }
            Hit::Row(i) => match self.variant {
                0 => self.a_row(i),
                4 => self.e_row(i),
                1 => {
                    self.confirm = None;
                    self.open = if self.open == Some(i) { None } else { Some(i) };
                }
                _ => self.describe(i),
            },
            Hit::Name(i) => {
                let n = self.faces(&self.probes[i]).len();
                self.face[i] = (self.face[i] + 1) % n;
            }
            Hit::Verb(i) => {
                let faces = self.faces(&self.probes[i]);
                match faces[self.face[i] % faces.len()] {
                    Some(a) if a.destroys() => self.armed = Some((i, Instant::now())),
                    Some(a) => self.begin(i, a),
                    None if faces.len() > 1 => self.face[i] = (self.face[i] + 1) % faces.len(),
                    None => self.describe(i),
                }
            }
            Hit::Chip(i) => {
                self.confirm = None;
                self.card = if self.card == Some(i) { None } else { Some(i) };
            }
            Hit::Back => {
                self.card = None;
                self.confirm = None;
            }
            Hit::Do(i, a) => {
                self.menu = None;
                self.begin(i, a);
            }
            Hit::Ask(i) => {
                self.menu = None;
                self.confirm = Some((i, Instant::now()));
            }
            Hit::Yes(i) => {
                // A yes that lands within half a second of the question is a
                // double click on whatever asked it, not an answer.
                let asked = self.confirm.map(|c| c.1).or(self.armed.map(|a| a.1));
                if asked.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
                    return;
                }
                self.confirm = None;
                self.armed = None;
                self.begin(i, Act::GiveBack);
            }
            Hit::No => self.confirm = None,
            Hit::Retry(i) => {
                self.viewer = None;
                if let Some((a, _)) = self.probes[i].err.take() {
                    self.begin(i, a);
                }
            }
            Hit::Dismiss(i) => {
                self.viewer = None;
                self.probes[i].err = None;
            }
            Hit::Noop => {}
        }
    }

    fn set_variant(&mut self, v: usize) {
        self.variant = v;
        self.reset_ui();
    }

    /// The verdict's rule: one safe action runs; anything else opens the drawer.
    fn e_row(&mut self, i: usize) {
        self.confirm = None;
        if self.open == Some(i) {
            self.open = None;
            return;
        }
        let p = &self.probes[i];
        let settled = p.run.is_none() && p.err.is_none() && p.st != St::Unknown;
        match p.actions().as_slice() {
            [a] if settled && !a.destroys() => self.begin(i, *a),
            _ => self.open = Some(i),
        }
    }

    fn a_row(&mut self, i: usize) {
        let p = &self.probes[i];
        if p.run.is_some() {
            return self.describe(i);
        }
        if p.err.is_some() || p.st == St::Unknown {
            self.viewer = Some(i);
            return;
        }
        let acts = p.actions();
        match acts.as_slice() {
            [] => self.describe(i),
            [a] if !a.destroys() => self.begin(i, *a),
            _ => self.menu = Some(i),
        }
    }

    // ---- rows ---------------------------------------------------------------

    /// glyph, name (cut with … to fit), then the longest right-hand text that
    /// still leaves the name six columns. Returns the right text's width.
    fn fit_row(
        &self,
        w: usize,
        p: &Probe,
        cands: &[String],
        rs: Style,
        dim: bool,
    ) -> (Line<'static>, usize) {
        let min_name = p.name.chars().count().min(6);
        let avail = w.saturating_sub(2);
        let r = cands
            .iter()
            .find(|c| c.chars().count() + 1 + min_name <= avail)
            .or(cands.last())
            .cloned()
            .unwrap_or_default();
        let rw = r.chars().count();
        let n = ell(p.name, avail.saturating_sub(rw + 1));
        let pad = avail.saturating_sub(n.chars().count() + rw);
        let mut line = Line::from(vec![
            self.glyph(p),
            Span::raw(" "),
            Span::styled(n, self.name_style(p)),
            Span::raw(" ".repeat(pad)),
            Span::styled(r, rs),
        ]);
        if dim {
            line = line.style(Style::default().add_modifier(Modifier::DIM));
        }
        (line, rw)
    }

    fn rows_a(&self, w: usize) -> Vec<BRow> {
        (0..self.probes.len())
            .map(|i| {
                let p = &self.probes[i];
                let (cands, rs) = self.right(p);
                let (line, _) = self.fit_row(w, p, &cands, rs, false);
                BRow {
                    line,
                    hits: vec![(0, u16::MAX, Hit::Row(i))],
                    anchor: Some(i),
                }
            })
            .collect()
    }

    /// The lines under a probe: why it failed, how a running action is going,
    /// the give-back question, or its detail and one line per action.
    fn detail_rows(&self, i: usize, w: usize, indent: &'static str) -> Vec<BRow> {
        let p = &self.probes[i];
        let tw = w.saturating_sub(indent.chars().count());
        let text = |s: String, st: Style| Line::from(vec![Span::raw(indent), Span::styled(s, st)]);
        let mut v = vec![];
        if let Some((a, why)) = &p.err {
            for l in wrap(&format!("{} failed: {why}", a.verb()), tw) {
                v.push(BRow::plain(text(l, fg(RED))));
            }
            v.push(BRow::hit(
                text(format!("▸ retry {}", a.verb()), fg(LAVENDER)),
                Hit::Retry(i),
            ));
            v.push(BRow::hit(
                text("▸ dismiss".into(), fg(LAVENDER)),
                Hit::Dismiss(i),
            ));
        } else if let Some(r) = &p.run {
            v.push(BRow::plain(text(
                format!("{} {}", r.act.ing(), el(self.now - r.t0)),
                fg(YELLOW),
            )));
            let who = if r.elsewhere {
                "begun in another sidebar"
            } else {
                "begun here"
            };
            for l in wrap(who, tw) {
                v.push(BRow::plain(text(l, muted())));
            }
        } else if self.confirm.is_some_and(|c| c.0 == i) {
            let q = format!("Give back {}? It is destroyed. Work on it is lost.", p.name);
            for l in wrap(&q, tw) {
                v.push(BRow::plain(text(l, fg(RED))));
            }
            // "keep it" is last: in the drawer the last line sits where
            // "give back…" sat, so a second click there keeps the thing.
            v.push(BRow::hit(
                text("▸ yes, give back".into(), bold(fg(RED))),
                Hit::Yes(i),
            ));
            v.push(BRow::hit(text("▸ keep it".into(), fg(LAVENDER)), Hit::No));
        } else {
            let st = if p.st == St::Unknown {
                fg(YELLOW)
            } else {
                muted()
            };
            for l in wrap(p.detail, tw) {
                v.push(BRow::plain(text(l, st)));
            }
            for a in p.actions() {
                if a.destroys() {
                    v.push(BRow::hit(
                        text(format!("▸ {}…", a.verb()), fg(RED)),
                        Hit::Ask(i),
                    ));
                } else {
                    v.push(BRow::hit(
                        text(format!("▸ {}", a.verb()), fg(LAVENDER)),
                        Hit::Do(i, a),
                    ));
                }
            }
        }
        v
    }

    fn rows_b(&self, w: usize) -> Vec<BRow> {
        let mut v = vec![];
        for i in 0..self.probes.len() {
            let p = &self.probes[i];
            let (cands, rs) = self.right(p);
            let elsewhere = self.variant == 1 && p.run.as_ref().is_some_and(|r| r.elsewhere);
            let (line, _) = self.fit_row(w, p, &cands, rs, elsewhere);
            v.push(BRow::hit(line, Hit::Row(i)));
            if self.open == Some(i) {
                v.extend(self.detail_rows(i, w, "  "));
            }
        }
        v
    }

    fn rows_c(&self, w: usize) -> Vec<BRow> {
        let n = self.probes.len().max(1);
        let cw = (w / n).max(2);
        let mut spans = vec![];
        let mut hits = vec![];
        for (i, p) in self.probes.iter().enumerate() {
            let name: String = p.name.chars().take(cw.saturating_sub(3)).collect();
            let used = 1 + usize::from(!name.is_empty()) + name.chars().count();
            let mut ns = self.name_style(p);
            if self.card == Some(i) {
                ns = bold(ns).add_modifier(Modifier::UNDERLINED);
            }
            spans.push(self.glyph(p));
            if !name.is_empty() {
                spans.push(Span::raw(" "));
                spans.push(Span::styled(name, ns));
            }
            spans.push(Span::raw(" ".repeat(cw.saturating_sub(used))));
            hits.push(((i * cw) as u16, ((i + 1) * cw) as u16, Hit::Chip(i)));
        }
        vec![BRow {
            line: Line::from(spans),
            hits,
            anchor: None,
        }]
    }

    fn rows_d(&self, w: usize) -> Vec<BRow> {
        let mut v = vec![];
        for (i, p) in self.probes.iter().enumerate() {
            if let Some((a, why)) = &p.err {
                for l in wrap(&format!("✗ {}: {} failed: {why}", p.name, a.verb()), w) {
                    v.push(BRow::hit(Line::styled(l, fg(RED)), Hit::Dismiss(i)));
                }
            }
        }
        for (i, p) in self.probes.iter().enumerate() {
            if let Some((_, t)) = self.armed.filter(|a| a.0 == i) {
                let left = 3u64.saturating_sub(t.elapsed().as_secs());
                let s = format!("destroy {}? {left}", ell(p.name, w.saturating_sub(11)));
                let st = bold(fg(RED)).add_modifier(Modifier::REVERSED);
                v.push(BRow::hit(Line::styled(format!("{s:<w$}"), st), Hit::Yes(i)));
                continue;
            }
            if let Some(r) = &p.run {
                let t = el(self.now - r.t0);
                let cands = if r.elsewhere {
                    vec![format!("busy {t}"), t]
                } else {
                    vec![format!("{} {t}", r.act.verb()), t]
                };
                let c = if r.act.destroys() { RED } else { YELLOW };
                let (line, _) = self.fit_row(w, p, &cands, fg(c), r.elsewhere);
                v.push(BRow::hit(line, Hit::Row(i)));
                continue;
            }
            let faces = self.faces(p);
            let more = if faces.len() > 1 { " ›" } else { "" };
            let (cands, rs) = match faces[self.face[i] % faces.len()] {
                None => {
                    let (c, s) = self.state_text(p);
                    (c.into_iter().map(|c| format!("{c}{more}")).collect(), s)
                }
                Some(a) => {
                    let retry = p.err.as_ref().is_some_and(|e| e.0 == a);
                    let label = if retry { "retry" } else { a.verb() };
                    let c = if a.destroys() { RED } else { LAVENDER };
                    (vec![format!("{label}{more}")], bold(fg(c)))
                }
            };
            let (line, rw) = self.fit_row(w, p, &cands, rs, false);
            let split = w.saturating_sub(rw + 1) as u16;
            v.push(BRow {
                line,
                hits: vec![(0, split, Hit::Name(i)), (split, u16::MAX, Hit::Verb(i))],
                anchor: None,
            });
        }
        v
    }
}

// ---- drawing ----------------------------------------------------------------

fn put_rows(f: &mut Frame, app: &mut App, area: Rect, rows: Vec<BRow>) {
    for (k, row) in rows.into_iter().enumerate() {
        if k as u16 >= area.height {
            break;
        }
        let y = area.y + k as u16;
        f.render_widget(
            Paragraph::new(row.line),
            Rect::new(area.x, y, area.width, 1),
        );
        if let Some(i) = row.anchor {
            app.row_y[i] = y;
        }
        for (a, b, h) in row.hits {
            let (a, b) = (a.min(area.width), b.min(area.width));
            if b > a {
                app.hits.push((Rect::new(area.x + a, y, b - a, 1), h));
            }
        }
    }
}

fn item(mark: char, c: Color, title: &str, w: usize) -> Line<'static> {
    Line::from(vec![
        Span::styled("[", fg(TEXT)),
        Span::styled(mark.to_string(), fg(c)),
        Span::styled("] ", fg(TEXT)),
        Span::styled(ell(title, w.saturating_sub(4)), fg(TEXT)),
    ])
}

/// A stand-in for the real feed: the Today panel and a few sections.
fn draw_list(f: &mut Frame, area: Rect) {
    let mut list = area;
    if area.height >= 12 {
        let today = Rect { height: 6, ..area };
        list = Rect {
            y: area.y + 6,
            height: area.height - 6,
            ..area
        };
        let iw = (area.width as usize).saturating_sub(2);
        let cat = |s: &str| Line::styled(format!("    {s}"), fg(OVERLAY1));
        let block = Block::bordered()
            .border_style(fg(PEACH))
            .title(Span::styled(" Today ", bold(fg(PEACH))));
        let lines = vec![
            item('~', YELLOW, "Write the probe spec", iw),
            cat("feedr"),
            item(' ', TEXT, "Review PR 104", iw),
            cat("feedr"),
        ];
        f.render_widget(Paragraph::new(lines).block(block), today);
    }
    let w = area.width as usize;
    let head = |s: &'static str| Line::styled(s, bold(fg(LAVENDER)));
    let lines = vec![
        head("feedr"),
        item(' ', TEXT, "Probe contract", w),
        item('~', YELLOW, "Cutover checklist", w),
        Line::from(vec![
            Span::styled("    @claude", fg(OVERLAY1)),
            Span::styled(" ●", fg(YELLOW)),
        ]),
        item('?', MAUVE, "Mod JSON shape", w),
        head("Home"),
        item(' ', TEXT, "Renew passport", w),
        item(' ', TEXT, "Book the dentist", w),
        item(' ', TEXT, "Fix the back gate", w),
        Line::styled("+ add", fg(TEXT)),
    ];
    f.render_widget(Paragraph::new(lines), list);
}

fn draw_card(f: &mut Frame, area: Rect, app: &mut App, i: usize) {
    let w = area.width as usize;
    let p = app.probes[i].clone();
    let back = "← back";
    let name = ell(p.name, w.saturating_sub(back.chars().count() + 1));
    let pad = w.saturating_sub(back.chars().count() + name.chars().count());
    let mut rows = vec![BRow::hit(
        Line::from(vec![
            Span::styled(back, muted()),
            Span::raw(" ".repeat(pad)),
            Span::styled(name, bold(fg(TEXT))),
        ]),
        Hit::Back,
    )];
    rows.push(BRow::plain(Line::raw("")));
    let (st, ss) = app.state_text(&p);
    rows.push(BRow::plain(Line::from(vec![
        app.glyph(&p),
        Span::raw(" "),
        Span::styled(st[0].clone(), bold(ss)),
    ])));
    rows.extend(app.detail_rows(i, w, ""));
    rows.push(BRow::plain(Line::raw("")));
    rows.push(BRow::plain(Line::styled("Recent", muted())));
    if p.hist.is_empty() {
        rows.push(BRow::plain(Line::styled("nothing yet", muted())));
    }
    for h in p.hist.iter().rev().take(4) {
        rows.push(BRow::plain(Line::styled(ell(h, w), fg(OVERLAY1))));
    }
    put_rows(f, app, area, rows);
}

fn draw_rail(f: &mut Frame, area: Rect, app: &mut App) {
    let mut lines = vec![
        Line::styled("7", fg(TEXT)),
        Line::raw(""),
        Line::styled("?", fg(MAUVE)),
        Line::styled("1", fg(MAUVE)),
    ];
    let glyphs: Vec<Line> = app
        .probes
        .iter()
        .map(|p| Line::from(app.glyph(p)))
        .collect();
    let body = (area.height as usize).saturating_sub(1 + glyphs.len());
    lines.truncate(body);
    while lines.len() < body {
        lines.push(Line::raw(""));
    }
    lines.extend(glyphs);
    lines.push(Line::styled("»", muted()));
    let skip = lines.len().saturating_sub(area.height as usize);
    let lines: Vec<Line> = lines.into_iter().skip(skip).collect();
    f.render_widget(Paragraph::new(lines).style(muted()), area);
    app.hits.push((area, Hit::Rail));
}

fn popup(
    f: &mut Frame,
    app: &mut App,
    side: Rect,
    above: Option<u16>,
    modal: bool,
    title: String,
    rows: Vec<BRow>,
) {
    let h = (rows.len() as u16 + 2).min(side.height);
    let y = match above {
        Some(row) => row.saturating_sub(h).max(side.y),
        None => side.y + (side.height - h) / 2,
    };
    let rect = Rect::new(side.x, y, side.width, h);
    if modal {
        let dim = Style::default().add_modifier(Modifier::DIM);
        f.buffer_mut().set_style(side, dim);
    }
    app.hits.push((side, Hit::Backdrop));
    app.hits.push((rect, Hit::Noop));
    f.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(SURFACE1))
        .title(Span::styled(title, bold(fg(LAVENDER))))
        .style(Style::default().bg(MANTLE));
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    put_rows(f, app, inner, rows);
}

fn draw_overlays_a(f: &mut Frame, app: &mut App, side: Rect) {
    let iw = (side.width as usize).saturating_sub(2);
    if let Some(i) = app.menu {
        let p = app.probes[i].clone();
        let mut rows = vec![];
        let (st, ss) = app.state_text(&p);
        rows.push(BRow::plain(Line::styled(ell(&st[0], iw), ss)));
        for l in wrap(p.detail, iw) {
            rows.push(BRow::plain(Line::styled(l, muted())));
        }
        for a in p.actions() {
            if a.destroys() {
                rows.push(BRow::hit(
                    Line::styled(format!("▸ {}…", a.verb()), fg(RED)),
                    Hit::Ask(i),
                ));
            } else {
                rows.push(BRow::hit(
                    Line::styled(format!("▸ {}", a.verb()), fg(LAVENDER)),
                    Hit::Do(i, a),
                ));
            }
        }
        let above = Some(app.row_y[i]);
        popup(f, app, side, above, false, format!(" {} ", p.name), rows);
    }
    if let Some((i, _)) = app.confirm {
        let name = app.probes[i].name;
        let mut rows = vec![];
        for l in wrap("This destroys it. Work on it is lost.", iw) {
            rows.push(BRow::plain(Line::styled(l, fg(TEXT))));
        }
        rows.push(BRow::plain(Line::raw("")));
        rows.push(BRow::hit(
            Line::styled("[ Cancel ]", bold(fg(LAVENDER))),
            Hit::No,
        ));
        rows.push(BRow::hit(
            Line::styled("[ Give back ]", fg(RED)),
            Hit::Yes(i),
        ));
        let title = format!(" Give back {}? ", ell(name, iw.saturating_sub(13)));
        popup(f, app, side, None, true, title, rows);
    }
    if let Some(i) = app.viewer {
        let p = app.probes[i].clone();
        let mut rows = vec![];
        match &p.err {
            Some((a, why)) => {
                for l in wrap(&format!("{} failed: {why}", a.verb()), iw) {
                    rows.push(BRow::plain(Line::styled(l, fg(RED))));
                }
                rows.push(BRow::plain(Line::raw("")));
                rows.push(BRow::hit(
                    Line::styled(format!("[ Retry {} ]", a.verb()), bold(fg(LAVENDER))),
                    Hit::Retry(i),
                ));
                rows.push(BRow::hit(
                    Line::styled("[ Dismiss ]", fg(LAVENDER)),
                    Hit::Dismiss(i),
                ));
            }
            None => {
                for l in wrap(p.detail, iw) {
                    rows.push(BRow::plain(Line::styled(l, fg(YELLOW))));
                }
                rows.push(BRow::plain(Line::raw("")));
                rows.push(BRow::hit(
                    Line::styled("[ Close ]", fg(LAVENDER)),
                    Hit::Backdrop,
                ));
            }
        }
        popup(f, app, side, None, true, format!(" {} ", p.name), rows);
    }
}

fn draw_sidebar(f: &mut Frame, area: Rect, app: &mut App) {
    if app.collapsed {
        return draw_rail(f, area, app);
    }
    let w = area.width as usize;
    let probes = match app.variant {
        0 => app.rows_a(w),
        1 | 4 => app.rows_b(w),
        2 => app.rows_c(w),
        _ => app.rows_d(w),
    };
    let done = BRow::plain(Line::styled("Done (12)", bold(muted())));
    let tool = BRow::plain(Line::styled("clear completed", muted()));
    let mut rows = vec![];
    match app.placement {
        0 => {
            rows.extend(probes);
            rows.push(done);
            rows.push(tool);
        }
        1 => {
            rows.push(done);
            rows.push(tool);
            rows.extend(probes);
        }
        _ => {
            let rule = format!("{:─<w$}", "─ probes ");
            rows.push(BRow::plain(Line::styled(rule, fg(SURFACE1))));
            rows.extend(probes);
            rows.push(done);
            rows.push(tool);
        }
    }
    let max = (area.height as usize).saturating_sub(1);
    if rows.len() > max {
        rows.drain(0..rows.len() - max);
    }
    let bh = rows.len() as u16;
    let top = Rect {
        height: area.height.saturating_sub(1 + bh),
        ..area
    };
    match app.card.filter(|_| app.variant == 2) {
        Some(i) => draw_card(f, top, app, i),
        None => draw_list(f, top),
    }
    let bottom = Rect {
        y: area.y + top.height,
        height: bh,
        ..area
    };
    put_rows(f, app, bottom, rows);

    // status line: message at the left, « at the right
    let sy = area.y + area.height.saturating_sub(1);
    let msg = app.status.as_ref().map(|s| s.0.as_str()).unwrap_or("");
    f.render_widget(
        Paragraph::new(ell(msg, w.saturating_sub(2))).style(muted()),
        Rect::new(area.x, sy, area.width.saturating_sub(2), 1),
    );
    let chev = Rect::new(area.x + area.width.saturating_sub(2), sy, 2, 1);
    f.render_widget(Paragraph::new(" «").style(muted()), chev);
    app.hits.push((chev, Hit::Chevron));

    if app.variant == 0 {
        draw_overlays_a(f, app, area);
    }
}

fn draw_panel(f: &mut Frame, area: Rect, app: &App) {
    let key = |k: &'static str, what: String| {
        Line::from(vec![
            Span::styled(format!("  {k:<6}"), bold(fg(LAVENDER))),
            Span::styled(what, fg(TEXT)),
        ])
    };
    let head = |s: &'static str| Line::styled(s, bold(fg(PEACH)));
    let (name, desc) = VARIANTS[app.variant];
    let letter = (b'A' + app.variant as u8) as char;
    let mut l = vec![
        Line::styled(
            "PROTOTYPE: the probe row. Nothing real is probed or started.",
            muted(),
        ),
        Line::raw(""),
        Line::styled(format!("{letter} · {name}"), bold(fg(TEXT))),
        Line::styled(desc, fg(OVERLAY1)),
        Line::raw(""),
        head("State (fake clock, 12x)"),
    ];
    for (i, p) in app.probes.iter().enumerate() {
        let run = match &p.run {
            Some(r) => format!(
                "{} {}{}",
                r.act.ing(),
                el(app.now - r.t0),
                if r.elsewhere {
                    " (elsewhere)"
                } else {
                    " (here)"
                }
            ),
            None => "-".into(),
        };
        let err = match &p.err {
            Some((a, _)) => format!("{} failed", a.verb()),
            None => "-".into(),
        };
        let acts: Vec<&str> = p.actions().iter().map(|a| a.verb()).collect();
        l.push(Line::styled(
            format!(
                "{} {:<8} {:<8} {:>3}  run: {:<24} err: {:<16} can: {}",
                if i == app.sel { "▶" } else { " " },
                p.name,
                format!("{:?}", p.st).to_lowercase(),
                age(app.now - p.since),
                run,
                err,
                if acts.is_empty() {
                    "nothing".into()
                } else {
                    acts.join(", ")
                }
            ),
            if i == app.sel { fg(TEXT) } else { fg(OVERLAY1) },
        ));
    }
    let name_of = |i: Option<usize>| i.map(|i| app.probes[i].name).unwrap_or("-");
    l.push(Line::styled(
        format!(
            "  ui: menu {} · reason {} · asking {} · drawer {} · card {} · armed {}",
            name_of(app.menu),
            name_of(app.viewer),
            name_of(app.confirm.map(|c| c.0)),
            name_of(app.open),
            name_of(app.card),
            name_of(app.armed.map(|a| a.0)),
        ),
        muted(),
    ));
    l.push(Line::styled(
        format!(
            "  the next action will {}",
            if app.fail_next { "FAIL" } else { "work" }
        ),
        if app.fail_next { fg(RED) } else { muted() },
    ));
    l.push(Line::raw(""));
    l.push(head("Keys"));
    l.push(key("← →", "variant".into()));
    l.push(key("w", format!("width: {} columns", WIDTHS[app.width_ix])));
    l.push(key(
        "p",
        format!("placement: {}", PLACEMENTS[app.placement]),
    ));
    l.push(key("n", format!("how many: {}", COUNTS[app.count])));
    l.push(key("c", "collapse to the rail, or back".into()));
    l.push(key(
        "Tab",
        "pick the probe the keys below change (▶)".into(),
    ));
    l.push(key(
        "1-5",
        "make it: 1 none · 2 asleep · 3 up · 4 broken · 5 no answer".into(),
    ));
    l.push(key("e", "a start begun in another sidebar".into()));
    l.push(key("f", "make the next action fail".into()));
    l.push(key("t", "end the running action now".into()));
    l.push(key("Esc q", "close what is open · quit".into()));
    l.push(Line::raw(""));
    l.push(head("Log"));
    for s in app.log.iter().rev().take(8) {
        l.push(Line::styled(format!("  {s}"), fg(OVERLAY1)));
    }
    f.render_widget(Paragraph::new(l).wrap(Wrap { trim: false }), area);
}

fn draw(f: &mut Frame, app: &mut App) {
    app.hits.clear();
    let area = f.area();
    let main = Rect {
        height: area.height.saturating_sub(1),
        ..area
    };
    let solo = area.width <= 48;
    let sw = if solo {
        if app.collapsed {
            3.min(main.width)
        } else {
            main.width
        }
    } else if app.collapsed {
        3
    } else {
        WIDTHS[app.width_ix]
    };
    let side = Rect { width: sw, ..main };
    draw_sidebar(f, side, app);
    if !solo {
        let edge = Rect {
            x: main.x + sw,
            width: 1,
            ..main
        };
        let bar: Vec<Line> = (0..main.height).map(|_| Line::raw("│")).collect();
        f.render_widget(Paragraph::new(bar).style(fg(SURFACE1)), edge);
        let panel = Rect {
            x: main.x + sw + 3,
            width: main.width.saturating_sub(sw + 3),
            ..main
        };
        draw_panel(f, panel, app);
    }
    // the switcher: not part of the design
    let letter = (b'A' + app.variant as u8) as char;
    let label = if solo {
        format!(" ◀ {letter} ▶ ")
    } else {
        format!(" ◀  {letter} · {}  ▶ ", VARIANTS[app.variant].0)
    };
    let lw = (label.chars().count() as u16).min(area.width);
    let bar = Rect::new(
        area.x + (area.width - lw) / 2,
        area.y + area.height.saturating_sub(1),
        lw,
        1,
    );
    f.render_widget(
        Paragraph::new(label).style(bold(Style::default().fg(BASE).bg(LAVENDER))),
        bar,
    );
    let half = lw / 2;
    app.hits.push((Rect { width: half, ..bar }, Hit::Prev));
    app.hits.push((
        Rect {
            x: bar.x + half,
            width: lw - half,
            ..bar
        },
        Hit::Next,
    ));
}

// ---- dump: every variant's scenes as text -------------------------------------

fn scene(variant: usize, k: usize) -> (&'static str, App) {
    let mut a = App::new(if k == 0 { 2 } else { 1 });
    a.variant = variant;
    let open = |a: &mut App, i: usize| match variant {
        0 | 1 | 4 => a.on_hit(Hit::Row(i)),
        2 => a.on_hit(Hit::Chip(i)),
        _ => a.on_hit(Hit::Name(i)),
    };
    let title = match k {
        0 => "every state",
        1 => {
            a.probes[0].st = St::Asleep;
            open(&mut a, 0);
            if variant == 3 {
                open(&mut a, 0); // start › asleep › give back
            }
            "two actions"
        }
        2 => {
            open(&mut a, 0);
            a.on_hit(if variant == 3 {
                Hit::Verb(0)
            } else {
                Hit::Ask(0)
            });
            "give back?"
        }
        3 => {
            a.begin(1, Act::Start);
            a.now += 83.0;
            if variant != 0 && variant != 3 {
                open(&mut a, 1);
            }
            a.status = None;
            "a start running"
        }
        4 => {
            a.probes[0].st = St::Asleep;
            a.probes[0].err = Some((Act::Start, FAIL.into()));
            if variant != 3 {
                open(&mut a, 0);
            }
            "a start failed"
        }
        _ => {
            a.collapsed = true;
            "the rail"
        }
    };
    (title, a)
}

fn dump(w: u16, h: u16) -> anyhow::Result<()> {
    for (v, (name, _)) in VARIANTS.iter().enumerate() {
        let letter = (b'A' + v as u8) as char;
        println!("\n===== {letter} · {name} =====");
        for band in [0..3usize, 3..6] {
            let mut cols: Vec<Vec<String>> = vec![];
            for k in band {
                let (title, mut app) = scene(v, k);
                let sw = if app.collapsed { 3 } else { w };
                let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(sw, h))?;
                t.draw(|f| {
                    let area = f.area();
                    draw_sidebar(f, area, &mut app)
                })?;
                let buf = t.backend().buffer().clone();
                let mut col = vec![format!("{:<1$}", ell(title, sw as usize), sw as usize)];
                col.push("─".repeat(sw as usize));
                for y in 0..h {
                    col.push((0..sw).map(|x| buf[(x, y)].symbol().to_string()).collect());
                }
                cols.push(col);
            }
            println!();
            for y in 0..cols[0].len() {
                let line: Vec<&str> = cols.iter().map(|c| c[y].as_str()).collect();
                println!("{}", line.join("  │  ").trim_end());
            }
        }
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(i) = args.iter().position(|a| a == "--dump") {
        let w = args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(20);
        return dump(w, 24);
    }
    let mut app = App::new(1);
    let mut term = ratatui::init();
    crossterm::execute!(std::io::stdout(), EnableMouseCapture)?;
    let res = (|| -> anyhow::Result<()> {
        let mut last = Instant::now();
        loop {
            app.tick(last.elapsed().as_secs_f64());
            last = Instant::now();
            term.draw(|f| draw(f, &mut app))?;
            if !event::poll(Duration::from_millis(100))? {
                continue;
            }
            match event::read()? {
                Event::Mouse(m) if m.kind == MouseEventKind::Down(MouseButton::Left) => {
                    app.click(m.column, m.row)
                }
                Event::Key(k) if k.kind == KeyEventKind::Press => match k.code {
                    KeyCode::Char('q') => return Ok(()),
                    KeyCode::Esc => {
                        app.on_hit(Hit::Backdrop);
                        app.open = None;
                        app.card = None;
                    }
                    KeyCode::Left => app.on_hit(Hit::Prev),
                    KeyCode::Right => app.on_hit(Hit::Next),
                    KeyCode::Char('w') => app.width_ix = (app.width_ix + 1) % WIDTHS.len(),
                    KeyCode::Char('p') => app.placement = (app.placement + 1) % PLACEMENTS.len(),
                    KeyCode::Char('c') => app.collapsed = !app.collapsed,
                    KeyCode::Char('n') => {
                        app.count = (app.count + 1) % COUNTS.len();
                        app.probes = probes(app.count, app.now);
                        app.sel = 0;
                        app.reset_ui();
                    }
                    KeyCode::Tab => app.sel = (app.sel + 1) % app.probes.len(),
                    KeyCode::Char(c @ '1'..='5') => {
                        let now = app.now;
                        let p = &mut app.probes[app.sel];
                        p.st = [St::None, St::Asleep, St::Up, St::Broken, St::Unknown]
                            [c as usize - '1' as usize];
                        p.since = now;
                        p.run = None;
                        p.err = None;
                        if p.st == St::Unknown {
                            p.detail = "probe timed out after 5 s; last answer 12m ago";
                        }
                        app.face[app.sel] = 0;
                    }
                    KeyCode::Char('e') => {
                        let now = app.now;
                        let p = &mut app.probes[app.sel];
                        let act = if p.st == St::None {
                            Act::Take
                        } else {
                            Act::Start
                        };
                        p.run = Some(Run {
                            act,
                            t0: now,
                            elsewhere: true,
                        });
                        let s = format!("{}: {} in another sidebar", p.name, act.ing());
                        app.log.push(s);
                    }
                    KeyCode::Char('f') => app.fail_next = !app.fail_next,
                    KeyCode::Char('t') => {
                        for p in app.probes.iter_mut() {
                            if let Some(r) = p.run.as_mut() {
                                r.t0 -= 100_000.0;
                            }
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    })();
    crossterm::execute!(std::io::stdout(), DisableMouseCapture)?;
    ratatui::restore();
    res
}
