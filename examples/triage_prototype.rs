//! PROTOTYPE — throwaway. Answers map #53 ticket #59 "What does the triage view look like?".
//!
//! Four layouts of the same thread list, switchable with ←/→ (or `--variant A|B|C|D`):
//!   A Inbox  — grouped list, recall panel beside it
//!   B Board  — one column per "waiting on whom"
//!   C Focus  — one thread at a time, the queue as a strip
//!   D Table  — dense one-row-per-thread table with pulled facts
//!
//! Run: cargo run --example triage_prototype -- [threads.json] [--variant B]
//! Data is a hand-built JSON snapshot; nothing is pulled or written. Not production code.

use std::{env, fs};

use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, Wrap},
    Frame,
};
use serde::Deserialize;

#[derive(Deserialize)]
struct Data {
    now: String,
    threads: Vec<Thread>,
}

#[derive(Deserialize, Clone)]
struct Thread {
    title: String,
    state: String,
    why: String,
    waiting_on: String,
    since: String,
    goal: String,
    progress: String,
    next: String,
    facts: Vec<(String, String, Option<bool>)>,
    agent: Option<Agent>,
    last_report: Option<(String, String)>,
    stale: bool,
    tag: Option<String>,
}

#[derive(Deserialize, Clone)]
struct Agent {
    pane: String,
    status: String,
    tab: String,
}

const STATES: [(&str, &str, Color); 6] = [
    ("me", "NEEDS YOU", Color::Red),
    ("close", "READY TO CLOSE", Color::Green),
    ("others", "WAITING ON OTHERS", Color::Yellow),
    ("agent", "AGENT WORKING", Color::Cyan),
    ("parked", "PARKED", Color::DarkGray),
    ("unclaimed", "UNCLAIMED EVIDENCE", Color::Magenta),
];
const VARIANTS: [&str; 7] = [
    "A Inbox",
    "B Board",
    "C Focus",
    "D Table",
    "E Rows",
    "F Two-line",
    "G Drill-in",
];
const NARROW: [usize; 3] = [4, 5, 6];
const WIDE: [usize; 4] = [0, 1, 2, 3];

fn state_meta(s: &str) -> (&'static str, Color) {
    STATES
        .iter()
        .find(|x| x.0 == s)
        .map(|x| (x.1, x.2))
        .unwrap_or(("?", Color::White))
}

struct App {
    now: String,
    threads: Vec<Thread>, // sorted by state priority
    sel: usize,
    variant: usize,
    detail: bool,
    msg: String,
    cycle: Vec<usize>,
    collapsed: Vec<String>,
    nsel: usize, // row index in narrow variants
}

#[derive(Clone, Copy, PartialEq)]
enum NRow {
    Header(usize), // index into STATES
    Item(usize),   // index into threads
}

fn rows(app: &App) -> Vec<NRow> {
    let mut out = vec![];
    for (si, (k, _, _)) in STATES.iter().enumerate() {
        let items: Vec<usize> = (0..app.threads.len())
            .filter(|&i| app.threads[i].state == *k)
            .collect();
        if items.is_empty() {
            continue;
        }
        out.push(NRow::Header(si));
        if !app.collapsed.iter().any(|c| c == k) {
            out.extend(items.into_iter().map(NRow::Item));
        }
    }
    out
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut path = "examples/triage_prototype_fixture.json".to_string();
    let mut variant = 0;
    let mut dump: Option<(u16, u16)> = None;
    let mut set: Option<&str> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--dump" {
            // --dump WxH: print every variant as text and exit (for checking layouts)
            let (w, h) = args[i + 1].split_once('x').unwrap();
            dump = Some((w.parse()?, h.parse()?));
            i += 1;
        } else if args[i] == "--narrow" {
            set = Some("narrow");
        } else if args[i] == "--wide" {
            set = Some("wide");
        } else if args[i] == "--variant" {
            variant =
                (args[i + 1].as_bytes()[0].to_ascii_uppercase() - b'A') as usize % VARIANTS.len();
            i += 1;
        } else {
            path = args[i].clone();
        }
        i += 1;
    }
    let data: Data = serde_json::from_str(&fs::read_to_string(&path)?)?;
    let mut threads = data.threads;
    threads.sort_by_key(|t| STATES.iter().position(|s| s.0 == t.state).unwrap_or(99));
    // a sidebar-width pane gets the narrow variants unless told otherwise
    let narrow = match set {
        Some(s) => s == "narrow",
        None => {
            dump.is_none()
                && crossterm::terminal::size()
                    .map(|(w, _)| w < 80)
                    .unwrap_or(false)
        }
    };
    let cycle: Vec<usize> = if narrow {
        NARROW.to_vec()
    } else if set == Some("wide") {
        WIDE.to_vec()
    } else {
        (0..VARIANTS.len()).collect()
    };
    let variant = if cycle.contains(&variant) {
        variant
    } else {
        cycle[0]
    };
    let collapsed = vec![
        "agent".to_string(),
        "parked".to_string(),
        "unclaimed".to_string(),
    ];
    let mut app = App {
        now: data.now,
        threads,
        sel: 0,
        variant,
        detail: false,
        msg: String::new(),
        cycle,
        collapsed,
        nsel: 1,
    };

    if let Some((w, h)) = dump {
        let shots: Vec<(usize, bool)> = app
            .cycle
            .clone()
            .into_iter()
            .flat_map(|v| [(v, false), (v, true)])
            .collect();
        for (v, det) in shots {
            if v < 4 && det {
                continue;
            }
            app.variant = v;
            app.detail = det;
            let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h))?;
            t.draw(|f| draw(f, &app))?;
            let buf = t.backend().buffer().clone();
            println!(
                "===== {}{} =====",
                VARIANTS[v],
                if det { " (Enter)" } else { "" }
            );
            for y in 0..h {
                let line: String = (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect();
                println!("{}", line.trim_end());
            }
        }
        return Ok(());
    }
    let mut term = ratatui::init();
    let res = (|| -> anyhow::Result<()> {
        loop {
            term.draw(|f| draw(f, &app))?;
            if let Event::Key(k) = event::read()? {
                if k.kind != KeyEventKind::Press {
                    continue;
                }
                app.msg.clear();
                let n = app.threads.len();
                if app.variant >= 4 && narrow_key(&mut app, k.code) {
                    continue;
                }
                match k.code {
                    KeyCode::Char('q') | KeyCode::Esc if !app.detail => break,
                    KeyCode::Esc => app.detail = false,
                    KeyCode::Right | KeyCode::Left => {
                        let pos = app
                            .cycle
                            .iter()
                            .position(|&v| v == app.variant)
                            .unwrap_or(0);
                        let l = app.cycle.len();
                        let next = if k.code == KeyCode::Right {
                            (pos + 1) % l
                        } else {
                            (pos + l - 1) % l
                        };
                        app.variant = app.cycle[next];
                        app.detail = false;
                    }
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('n') => {
                        app.sel = (app.sel + 1) % n
                    }
                    KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('p') => {
                        app.sel = (app.sel + n - 1) % n
                    }
                    KeyCode::Tab => {
                        // jump to the first thread of the next state group
                        let cur = app.threads[app.sel].state.clone();
                        if let Some(j) = (app.sel..n)
                            .chain(0..app.sel)
                            .find(|&j| app.threads[j].state != cur)
                        {
                            app.sel = j;
                        }
                    }
                    KeyCode::Enter => app.detail = !app.detail,
                    KeyCode::Char('g') => {
                        let t = &app.threads[app.sel];
                        app.msg = match &t.agent {
                            Some(a) => {
                                format!("(stub) would focus pane {} in tab \"{}\"", a.pane, a.tab)
                            }
                            None => "(stub) no session: would offer to start one".into(),
                        };
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    })();
    ratatui::restore();
    res
}

fn draw(f: &mut Frame, app: &App) {
    let [main, bar] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(f.area());
    if app.variant >= 4 {
        narrow(f, main, app);
        let help = if app.msg.is_empty() {
            "↑↓ ⏎ Tab g q".to_string()
        } else {
            app.msg.clone()
        };
        let line = Line::from(vec![
            Span::styled(
                format!("◀ {} ▶", VARIANTS[app.variant]),
                Style::new().black().on_light_magenta().bold(),
            ),
            Span::styled(format!(" {help}"), Style::new().dark_gray()),
        ]);
        f.render_widget(Paragraph::new(line), bar);
        return;
    }
    match app.variant {
        0 => inbox(f, main, app),
        1 => board(f, main, app),
        2 => focus(f, main, app),
        _ => table(f, main, app),
    }
    if app.detail {
        let r = centered(main, 80, 85);
        f.render_widget(Clear, r);
        recall(f, r, &app.threads[app.sel], true);
    }
    // prototype switcher bar: deliberately not part of the design
    let help = if app.msg.is_empty() {
        "↑↓ move · Tab next group · Enter recall · g go to session · q quit".to_string()
    } else {
        app.msg.clone()
    };
    let line = Line::from(vec![
        Span::styled(
            format!(" ◀  {}  ▶ ", VARIANTS[app.variant]),
            Style::new().black().on_light_magenta().bold(),
        ),
        Span::raw("  "),
        Span::styled(help, Style::new().dark_gray()),
    ]);
    f.render_widget(Paragraph::new(line), bar);
}

fn counts_line(app: &App) -> Line<'static> {
    let mut spans = vec![Span::styled(
        format!(" {}  ", app.now),
        Style::new().dark_gray(),
    )];
    for (k, label, c) in STATES {
        let n = app.threads.iter().filter(|t| t.state == k).count();
        if n > 0 {
            spans.push(Span::styled(
                format!("{n} {}  ", label.to_lowercase()),
                Style::new().fg(c),
            ));
        }
    }
    Line::from(spans)
}

fn fact_span(f: &(String, String, Option<bool>)) -> Span<'static> {
    let c = match f.2 {
        Some(true) => Color::Green,
        Some(false) => Color::Red,
        None => Color::Gray,
    };
    Span::styled(format!("{} {}", f.0, f.1), Style::new().fg(c))
}

/// The recall card: shared by every variant (the "what was this about?" job).
fn recall(f: &mut Frame, area: Rect, t: &Thread, boxed: bool) {
    let (label, c) = state_meta(&t.state);
    let mut lines = vec![
        Line::from(vec![Span::styled(t.title.clone(), Style::new().bold())]),
        Line::from(vec![
            Span::styled(label.to_string(), Style::new().fg(c).bold()),
            Span::raw(format!(" · {} · since {}", t.waiting_on, t.since)),
            if t.stale {
                Span::styled("  ⚠ stale report", Style::new().yellow())
            } else {
                Span::raw("")
            },
        ]),
        Line::raw(""),
    ];
    let mut kv = |k: &str, v: &str| {
        if !v.is_empty() {
            lines.push(Line::from(vec![
                Span::styled(format!("{k:<9}"), Style::new().dark_gray()),
                Span::raw(v.to_string()),
            ]));
        }
    };
    kv("Goal", &t.goal);
    kv("Progress", &t.progress);
    kv("Next", &t.next);
    if let Some(tag) = &t.tag {
        kv("Batch", tag);
    }
    if let Some((age, text)) = &t.last_report {
        kv("Reported", &format!("{age} ago: {text}"));
    }
    if let Some(a) = &t.agent {
        kv(
            "Session",
            &format!("{} ({}) · tab \"{}\"", a.pane, a.status, a.tab),
        );
    }
    if !t.facts.is_empty() {
        lines.push(Line::raw(""));
        let mut spans = vec![Span::styled(
            format!("{:<9}", "Facts"),
            Style::new().dark_gray(),
        )];
        for (i, fa) in t.facts.iter().enumerate() {
            if i > 0 {
                spans.push(Span::raw(" · "));
            }
            spans.push(fact_span(fa));
        }
        lines.push(Line::from(spans));
    }
    let p = Paragraph::new(lines).wrap(Wrap { trim: false });
    let p = if boxed {
        p.block(Block::bordered().title(" recall "))
    } else {
        p.block(Block::new().borders(Borders::LEFT).title(" recall "))
    };
    f.render_widget(p, area);
}

// ── A: Inbox ─────────────────────────────────────────────────────────────
fn inbox(f: &mut Frame, area: Rect, app: &App) {
    let [head, body] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
    f.render_widget(Paragraph::new(counts_line(app)), head);
    let wide = body.width >= 100;
    let (list_area, detail_area) = if wide {
        let [a, b] = Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)])
            .areas(body);
        (a, Some(b))
    } else {
        (body, None)
    };
    let mut lines = vec![];
    let mut last = "";
    for (i, t) in app.threads.iter().enumerate() {
        if t.state != last {
            let (label, c) = state_meta(&t.state);
            if !last.is_empty() {
                lines.push(Line::raw(""));
            }
            lines.push(Line::styled(label, Style::new().fg(c).bold()));
            last = &t.state;
        }
        let sel = i == app.sel;
        let w = list_area.width.saturating_sub(4) as usize;
        let right = format!("{} {:>3}", t.why, t.since);
        let title_w = w.saturating_sub(right.chars().count() + 1);
        let mut title: String = t.title.chars().take(title_w).collect();
        while title.chars().count() < title_w {
            title.push(' ');
        }
        let mark = if t.stale {
            "⚠"
        } else if t.agent.as_ref().is_some_and(|a| a.status == "working") {
            "◑"
        } else {
            " "
        };
        let st = if sel {
            Style::new().reversed()
        } else {
            Style::new()
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{mark} "), Style::new().yellow()),
            Span::styled(title, st),
            Span::styled(
                format!(" {right}"),
                if sel { st } else { Style::new().dark_gray() },
            ),
        ]));
    }
    // keep selection visible
    let sel_line = lines
        .iter()
        .position(|l| l.style.add_modifier.contains(Modifier::REVERSED))
        .unwrap_or(0);
    let _ = sel_line;
    let scroll = scroll_for(app, list_area.height as usize);
    f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), list_area);
    if let Some(d) = detail_area {
        recall(f, d, &app.threads[app.sel], false);
    }
}

fn scroll_for(app: &App, h: usize) -> u16 {
    // rough: each group adds 2 header lines
    let groups_before = {
        let mut g = 0;
        let mut last = "";
        for t in &app.threads[..=app.sel] {
            if t.state != last {
                g += 1;
                last = &t.state;
            }
        }
        g
    };
    let line = app.sel + groups_before * 2;
    line.saturating_sub(h.saturating_sub(3)) as u16
}

// ── B: Board ─────────────────────────────────────────────────────────────
fn board(f: &mut Frame, area: Rect, app: &App) {
    let [head, body] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
    f.render_widget(Paragraph::new(counts_line(app)), head);
    let present: Vec<_> = STATES
        .iter()
        .filter(|s| app.threads.iter().any(|t| t.state == s.0))
        .collect();
    let cols = Layout::horizontal(vec![
        Constraint::Ratio(1, present.len() as u32);
        present.len()
    ])
    .split(body);
    for (ci, (k, label, c)) in present.iter().enumerate() {
        let mut lines = vec![];
        for (i, t) in app
            .threads
            .iter()
            .enumerate()
            .filter(|(_, t)| t.state == *k)
        {
            let sel = i == app.sel;
            let st = if sel {
                Style::new().reversed()
            } else {
                Style::new().bold()
            };
            lines.push(Line::styled(t.title.clone(), st));
            lines.push(Line::styled(
                format!("{} · {}", t.why, t.since),
                Style::new().dark_gray(),
            ));
            let facts: Vec<Span> = t
                .facts
                .iter()
                .filter(|x| x.2.is_some())
                .map(fact_span)
                .flat_map(|s| [s, Span::raw(" ")])
                .collect();
            if !facts.is_empty() {
                lines.push(Line::from(facts));
            }
            lines.push(Line::raw(""));
        }
        let n = app.threads.iter().filter(|t| t.state == *k).count();
        f.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: true }).block(
                Block::bordered()
                    .border_style(Style::new().fg(*c))
                    .title(Span::styled(
                        format!(" {label} {n} "),
                        Style::new().fg(*c).bold(),
                    )),
            ),
            cols[ci],
        );
    }
}

// ── C: Focus ─────────────────────────────────────────────────────────────
fn focus(f: &mut Frame, area: Rect, app: &App) {
    let [head, strip, card, rest] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(3),
        Constraint::Min(10),
        Constraint::Length(6),
    ])
    .areas(area);
    f.render_widget(Paragraph::new(counts_line(app)), head);
    // queue strip: position within the whole ordered list, as coloured pips
    let mut pips = vec![Span::raw(" ")];
    for (i, t) in app.threads.iter().enumerate() {
        let (_, c) = state_meta(&t.state);
        let ch = if i == app.sel { "◆" } else { "●" };
        pips.push(Span::styled(format!("{ch} "), Style::new().fg(c)));
    }
    let t = &app.threads[app.sel];
    let (label, c) = state_meta(&t.state);
    let pos = app
        .threads
        .iter()
        .filter(|x| x.state == t.state)
        .position(|x| std::ptr::eq(x, t))
        .unwrap_or(0)
        + 1;
    let total = app.threads.iter().filter(|x| x.state == t.state).count();
    f.render_widget(
        Paragraph::new(vec![
            Line::from(pips),
            Line::styled(
                format!(" {label} {pos} of {total}   (n/p step, Tab next group)"),
                Style::new().fg(c),
            ),
        ]),
        strip,
    );
    let ask = Line::from(vec![
        Span::styled(" ASK  ", Style::new().fg(c).bold()),
        Span::styled(t.next.clone(), Style::new().bold()),
    ]);
    let [a, b] = Layout::vertical([Constraint::Length(2), Constraint::Min(1)]).areas(card);
    f.render_widget(Paragraph::new(vec![ask]).wrap(Wrap { trim: true }), a);
    recall(f, b, t, true);
    // up next
    let mut lines = vec![Line::styled(" up next", Style::new().dark_gray())];
    for t in app.threads.iter().skip(app.sel + 1).take(4) {
        let (_, c) = state_meta(&t.state);
        lines.push(Line::from(vec![
            Span::styled(" ● ", Style::new().fg(c)),
            Span::raw(t.title.clone()),
            Span::styled(format!("  {}", t.why), Style::new().dark_gray()),
        ]));
    }
    f.render_widget(Paragraph::new(lines), rest);
}

// ── D: Table ─────────────────────────────────────────────────────────────
fn table(f: &mut Frame, area: Rect, app: &App) {
    let [head, body, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(3),
    ])
    .areas(area);
    f.render_widget(Paragraph::new(counts_line(app)), head);
    let rows: Vec<Row> = app
        .threads
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let (label, c) = state_meta(&t.state);
            let short = label.split_whitespace().last().unwrap_or("").to_string();
            let facts: Vec<Span> = t
                .facts
                .iter()
                .filter(|x| x.0 != "Feed")
                .map(fact_span)
                .flat_map(|s| [s, Span::raw("  ")])
                .collect();
            let agent = t
                .agent
                .as_ref()
                .map(|a| if a.status == "working" { "◑" } else { "○" })
                .unwrap_or("");
            let row = Row::new(vec![
                Cell::from(Span::styled(short, Style::new().fg(c).bold())),
                Cell::from(format!("{}{}", if t.stale { "⚠ " } else { "" }, t.title)),
                Cell::from(t.waiting_on.clone()),
                Cell::from(Line::from(facts)),
                Cell::from(agent),
                Cell::from(
                    t.last_report
                        .as_ref()
                        .map(|r| r.0.clone())
                        .unwrap_or("—".into()),
                ),
            ]);
            if i == app.sel {
                row.reversed()
            } else {
                row
            }
        })
        .collect();
    let tbl = Table::new(
        rows,
        [
            Constraint::Length(9),
            Constraint::Percentage(30),
            Constraint::Percentage(22),
            Constraint::Min(20),
            Constraint::Length(2),
            Constraint::Length(6),
        ],
    )
    .header(
        Row::new(vec!["State", "Thread", "Waiting on", "Facts", "", "Rprt"])
            .style(Style::new().dark_gray().bold()),
    );
    f.render_widget(tbl, body);
    let t = &app.threads[app.sel];
    f.render_widget(
        Paragraph::new(vec![
            Line::from(vec![
                Span::styled("Goal ", Style::new().dark_gray()),
                Span::raw(t.goal.clone()),
            ]),
            Line::from(vec![
                Span::styled("Next ", Style::new().dark_gray()),
                Span::raw(t.next.clone()),
            ]),
        ])
        .wrap(Wrap { trim: true })
        .block(Block::new().borders(Borders::TOP)),
        foot,
    );
}

fn centered(r: Rect, pw: u16, ph: u16) -> Rect {
    let v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - ph) / 2),
            Constraint::Percentage(ph),
            Constraint::Percentage((100 - ph) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - pw) / 2),
            Constraint::Percentage(pw),
            Constraint::Percentage((100 - pw) / 2),
        ])
        .split(v[1])[1]
}

// ── Narrow (sidebar) variants E/F/G ──────────────────────────────────────

/// Returns true when the key was handled.
fn narrow_key(app: &mut App, code: KeyCode) -> bool {
    let rs = rows(app);
    let n = rs.len();
    if app.variant == 6 && app.detail {
        // drilled in: Esc/Enter/← go back
        if matches!(code, KeyCode::Esc | KeyCode::Enter | KeyCode::Backspace) {
            app.detail = false;
            return true;
        }
    }
    match code {
        KeyCode::Down | KeyCode::Char('j') => app.nsel = (app.nsel + 1) % n,
        KeyCode::Up | KeyCode::Char('k') => app.nsel = (app.nsel + n - 1) % n,
        KeyCode::Tab => {
            let from = app.nsel;
            if let Some(j) = (from + 1..n)
                .chain(0..=from)
                .find(|&j| matches!(rs[j], NRow::Header(_)))
            {
                app.nsel = j;
            }
        }
        KeyCode::Enter => match rs[app.nsel] {
            NRow::Header(si) => {
                let k = STATES[si].0.to_string();
                if let Some(p) = app.collapsed.iter().position(|c| *c == k) {
                    app.collapsed.remove(p);
                } else {
                    app.collapsed.push(k);
                }
            }
            NRow::Item(_) => app.detail = !app.detail,
        },
        KeyCode::Esc if app.detail => app.detail = false,
        _ => {
            if let NRow::Item(i) = rs[app.nsel] {
                app.sel = i;
            }
            return false;
        }
    }
    let rs = rows(app);
    app.nsel = app.nsel.min(rs.len() - 1);
    if let NRow::Item(i) = rs[app.nsel] {
        app.sel = i;
    } else if app.variant != 6 {
        app.detail = false;
    }
    true
}

fn trunc(s: &str, w: usize) -> String {
    if s.chars().count() <= w {
        let mut o = s.to_string();
        while o.chars().count() < w {
            o.push(' ');
        }
        o
    } else {
        let mut o: String = s.chars().take(w.saturating_sub(1)).collect();
        o.push('…');
        o
    }
}

fn wrap(s: &str, w: usize) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    for word in s.split_whitespace() {
        if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > w {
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

/// Recall card laid out for a narrow column: labels on their own line, facts one per line.
fn narrow_recall(t: &Thread, w: usize) -> Vec<Line<'static>> {
    let (label, c) = state_meta(&t.state);
    let dim = Style::new().dark_gray();
    let mut l = vec![];
    for x in wrap(&t.title, w) {
        l.push(Line::styled(x, Style::new().bold()));
    }
    l.push(Line::from(vec![
        Span::styled(label.to_string(), Style::new().fg(c).bold()),
        Span::styled(format!(" · {}", t.since), dim),
    ]));
    for x in wrap(&format!("→ {}", t.waiting_on), w) {
        l.push(Line::raw(x));
    }
    if t.stale {
        l.push(Line::styled(
            "⚠ last report is stale",
            Style::new().yellow(),
        ));
    }
    for (k, v) in [
        ("Goal", &t.goal),
        ("Progress", &t.progress),
        ("Next", &t.next),
    ] {
        if v.is_empty() || v.as_str() == "-" {
            continue;
        }
        l.push(Line::styled(k.to_string(), dim));
        for x in wrap(v, w) {
            l.push(Line::raw(x));
        }
    }
    if let Some((age, text)) = &t.last_report {
        l.push(Line::styled(format!("Reported {age} ago"), dim));
        for x in wrap(text, w) {
            l.push(Line::raw(x));
        }
    }
    if !t.facts.is_empty() {
        l.push(Line::styled("Facts", dim));
        for fa in &t.facts {
            let (g, col) = match fa.2 {
                Some(true) => ("✓", Color::Green),
                Some(false) => ("✗", Color::Red),
                None => ("·", Color::Gray),
            };
            l.push(Line::from(vec![
                Span::styled(format!("{g} "), Style::new().fg(col)),
                Span::raw(
                    trunc(&format!("{} {}", fa.0, fa.1), w - 2)
                        .trim_end()
                        .to_string(),
                ),
            ]));
        }
    }
    if let Some(a) = &t.agent {
        l.push(Line::styled(
            trunc(&format!("Session {} · {}", a.pane, a.status), w)
                .trim_end()
                .to_string(),
            dim,
        ));
    }
    l
}

fn header_line(app: &App, si: usize, sel: bool, w: usize) -> Line<'static> {
    let (k, label, c) = STATES[si];
    let n = app.threads.iter().filter(|t| t.state == k).count();
    let open = !app.collapsed.iter().any(|x| x == k);
    let arrow = if open { "▾" } else { "▸" };
    let text = trunc(&format!("{arrow} {} {n}", title_case(label)), w);
    let mut st = Style::new().fg(c).bold();
    if sel {
        st = st.reversed();
    }
    Line::styled(text, st)
}

fn title_case(s: &str) -> String {
    let lower = s.to_lowercase();
    let mut ch = lower.chars();
    ch.next()
        .map(|f| f.to_uppercase().collect::<String>() + ch.as_str())
        .unwrap_or_default()
}

fn mark(t: &Thread) -> (&'static str, Color) {
    if t.stale {
        ("⚠", Color::Yellow)
    } else if t.agent.as_ref().is_some_and(|a| a.status == "working") {
        ("◑", Color::Cyan)
    } else if t.agent.is_some() {
        ("○", Color::DarkGray)
    } else {
        (" ", Color::Reset)
    }
}

fn narrow(f: &mut Frame, area: Rect, app: &App) {
    let w = area.width as usize;
    let rs = rows(app);
    let me_count = app.threads.iter().filter(|t| t.state == "me").count();
    let summary = Line::from(vec![
        Span::styled(format!("{me_count} need you"), Style::new().red().bold()),
        Span::styled(
            format!(
                " · {} working",
                app.threads.iter().filter(|t| t.state == "agent").count()
            ),
            Style::new().dark_gray(),
        ),
    ]);
    match app.variant {
        4 => {
            // E Rows: feedr-style one-liners; Enter opens recall inline under the row
            let mut lines = vec![summary, Line::raw("")];
            let mut sel_range = (0, 0);
            for (ri, r) in rs.iter().enumerate() {
                let sel = ri == app.nsel;
                match *r {
                    NRow::Header(si) => {
                        if ri > 0 {
                            lines.push(Line::raw(""));
                        }
                        if sel {
                            sel_range = (lines.len(), lines.len());
                        }
                        lines.push(header_line(app, si, sel, w));
                    }
                    NRow::Item(i) => {
                        let t = &app.threads[i];
                        let (m, mc) = mark(t);
                        let age = format!("{:>4}", t.since);
                        let st = if sel {
                            Style::new().reversed()
                        } else {
                            Style::new()
                        };
                        if sel {
                            sel_range.0 = lines.len();
                        }
                        lines.push(Line::from(vec![
                            Span::styled(format!("{m} "), Style::new().fg(mc)),
                            Span::styled(trunc(&t.title, w.saturating_sub(6)), st),
                            Span::styled(age, Style::new().dark_gray()),
                        ]));
                        if sel && app.detail {
                            for l in narrow_recall(t, w - 2) {
                                let mut spans = vec![Span::styled("│ ", Style::new().dark_gray())];
                                spans.extend(l.spans);
                                lines.push(Line::from(spans).style(l.style));
                            }
                        } else if sel {
                            lines.push(Line::styled(
                                format!("  {}", trunc(&t.why, w - 2)),
                                Style::new().dark_gray(),
                            ));
                        }
                        if sel {
                            sel_range.1 = lines.len();
                        }
                    }
                }
            }
            let h = area.height as usize;
            let scroll = if sel_range.1 > h {
                (sel_range.1 - h).min(sel_range.0)
            } else {
                0
            };
            f.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), area);
        }
        5 => {
            // F Two-line: "Needs you" boxed like feedr's Today panel; recall docked at the bottom
            let me: Vec<usize> = rs
                .iter()
                .enumerate()
                .filter(|(_, r)| matches!(r, NRow::Item(i) if app.threads[*i].state == "me"))
                .map(|(ri, _)| ri)
                .collect();
            let box_h = (me.len() * 2 + 2) as u16;
            let [top, list, rec] = Layout::vertical([
                Constraint::Length(box_h),
                Constraint::Min(4),
                Constraint::Percentage(42),
            ])
            .areas(area);
            let item2 = |ri: usize, i: usize, iw: usize| -> Vec<Line<'static>> {
                let t = &app.threads[i];
                let sel = ri == app.nsel;
                let (m, mc) = mark(t);
                let st = if sel {
                    Style::new().reversed()
                } else {
                    Style::new()
                };
                vec![
                    Line::from(vec![
                        Span::styled(format!("{m} "), Style::new().fg(mc)),
                        Span::styled(trunc(&t.title, iw - 2), st),
                    ]),
                    Line::styled(
                        format!("  {}", trunc(&format!("{} · {}", t.why, t.since), iw - 2)),
                        Style::new().dark_gray(),
                    ),
                ]
            };
            let mut bl = vec![];
            for &ri in &me {
                if let NRow::Item(i) = rs[ri] {
                    bl.extend(item2(ri, i, w - 2));
                }
            }
            f.render_widget(
                Paragraph::new(bl).block(Block::bordered().border_style(Style::new().red()).title(
                    Span::styled(
                        format!(" Needs you {} ", me.len()),
                        Style::new().red().bold(),
                    ),
                )),
                top,
            );
            let mut lines = vec![];
            let mut sel_line = 0;
            for (ri, r) in rs.iter().enumerate() {
                match *r {
                    NRow::Header(si) if STATES[si].0 == "me" => {}
                    NRow::Item(i) if app.threads[i].state == "me" => {}
                    NRow::Header(si) => {
                        if ri == app.nsel {
                            sel_line = lines.len();
                        }
                        lines.push(header_line(app, si, ri == app.nsel, w));
                    }
                    NRow::Item(i) => {
                        if ri == app.nsel {
                            sel_line = lines.len();
                        }
                        lines.extend(item2(ri, i, w));
                    }
                }
            }
            let h = list.height as usize;
            let scroll = (sel_line + 2).saturating_sub(h);
            f.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), list);
            let rl = match rs[app.nsel] {
                NRow::Item(i) => narrow_recall(&app.threads[i], w),
                NRow::Header(_) => vec![Line::styled(
                    "⏎ expand / collapse",
                    Style::new().dark_gray(),
                )],
            };
            f.render_widget(
                Paragraph::new(rl).block(Block::new().borders(Borders::TOP).title(" recall ")),
                rec,
            );
        }
        _ => {
            // G Drill-in: stripe + title + age; Enter swaps the whole column for the recall card
            if app.detail {
                if let NRow::Item(i) = rs[app.nsel] {
                    let mut l = vec![
                        Line::styled("← Esc back", Style::new().dark_gray()),
                        Line::raw(""),
                    ];
                    l.extend(narrow_recall(&app.threads[i], w));
                    l.push(Line::raw(""));
                    l.push(Line::styled(
                        "g go to session · o open PR",
                        Style::new().dark_gray(),
                    ));
                    f.render_widget(Paragraph::new(l), area);
                    return;
                }
            }
            let mut lines = vec![summary, Line::raw("")];
            let mut sel_line = 0;
            for (ri, r) in rs.iter().enumerate() {
                let sel = ri == app.nsel;
                if sel {
                    sel_line = lines.len();
                }
                match *r {
                    NRow::Header(si) => {
                        if ri > 0 {
                            lines.push(Line::raw(""));
                        }
                        lines.push(header_line(app, si, sel, w));
                    }
                    NRow::Item(i) => {
                        let t = &app.threads[i];
                        let (_, c) = state_meta(&t.state);
                        let st = if sel {
                            Style::new().reversed()
                        } else {
                            Style::new()
                        };
                        let reason = trunc(&t.why, w.saturating_sub(8));
                        lines.push(Line::from(vec![
                            Span::styled("▌", Style::new().fg(c)),
                            Span::styled(trunc(&t.title, w - 1), st),
                        ]));
                        lines.push(Line::from(vec![
                            Span::styled("▌", Style::new().fg(c)),
                            Span::styled(
                                format!("{reason} {:>5}", t.since),
                                Style::new().fg(if t.stale {
                                    Color::Yellow
                                } else {
                                    Color::DarkGray
                                }),
                            ),
                        ]));
                    }
                }
            }
            let h = area.height as usize;
            let scroll = (sel_line + 3).saturating_sub(h);
            f.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), area);
        }
    }
}
