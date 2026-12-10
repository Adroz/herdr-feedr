//! Drawing the threads pane (SPEC §10.2): the grouped list, or one thread's
//! recall card in its place.

use super::{hints, Group, Row, Shown, ThreadsPanel, UNCLAIMED_HINT};
use crate::thread::clock::age;
use crate::thread::facts::Mark;
use crate::thread::gate;
use crate::thread::matching::Unclaimed;
use crate::thread::resolve::Reason;
use crate::thread::{ClaimedState, Evidence, GateOutcome, Time};
use crate::tui::app::App;
use crate::tui::theme;
use crate::tui::view::ellipsize;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

pub fn colour(g: Group) -> Color {
    match g {
        Group::NeedsYou => theme::RED,
        Group::ReadyToClose => theme::GREEN,
        // Not yellow: yellow is kept for stale reasons.
        Group::WaitingOnOthers => theme::PEACH,
        Group::AgentWorking => theme::LAVENDER,
        Group::Parked => theme::OVERLAY0,
        Group::Unclaimed => theme::MAUVE,
    }
}

fn dim() -> Style {
    Style::new().fg(theme::OVERLAY1)
}

fn stale_style() -> Style {
    Style::new().fg(theme::YELLOW)
}

fn reason_text(r: Reason) -> &'static str {
    r.text()
}

/// The row's short reason, and whether it is a stale warning: `goal
/// changed` first while the human hasn't seen a goal change, then the
/// forced-state reasons, else the first stale flag's why, else what the
/// newest report says the thread waits on or why it is parked. A thread
/// facts can't check reads `unverified` before that. The row's group already
/// names its state, so the reason never repeats it: with nothing to add it
/// is empty.
pub fn reason(s: &Shown) -> (String, bool) {
    let (text, stale) = state_reason(s);
    // A goal change the human hasn't seen leads, until they open the card.
    if !s.thread.goal_change_unseen() {
        (text, stale)
    } else if text.is_empty() {
        ("goal changed".into(), stale)
    } else {
        (format!("goal changed · {text}"), stale)
    }
}

/// The reason from the thread's state alone: a running gate, the forced
/// reasons, a stale flag, or what the report says; `unverified` first when
/// nothing checks the thread.
fn state_reason(s: &Shown) -> (String, bool) {
    // While a gate check runs, the row says so (yellow if stale; the card
    // says why).
    if s.resolved.state == ClaimedState::ReadyToClose
        && s.resolved.reasons.is_empty()
        && gate::current(&s.thread).is_some_and(|g| g.status == gate::Status::Gating)
    {
        return ("gating".into(), !s.resolved.stale.is_empty());
    }
    let (text, stale) = said(s);
    if !stale && s.resolved.reasons.is_empty() && s.resolved.unverified {
        let text = match text {
            Some(t) => format!("unverified · {t}"),
            None => "unverified".into(),
        };
        return (text, false);
    }
    (text.unwrap_or_default(), stale)
}

fn said(s: &Shown) -> (Option<String>, bool) {
    if let Some(forced) = forced(s) {
        return (Some(forced), false);
    }
    if let Some(st) = s.resolved.stale.first() {
        return (Some(st.why.clone()), true);
    }
    let claim = s.claim.as_ref();
    let said = claim
        .and_then(|c| c.waiting_on.clone())
        .or_else(|| claim.and_then(|c| c.park_reason.clone()))
        .filter(|t| !t.trim().is_empty() && t.trim() != "-");
    (said, false)
}

/// Why the state was forced to needs you, in a few words; `None` when it
/// wasn't.
fn forced(s: &Shown) -> Option<String> {
    if s.resolved.reasons.is_empty() {
        return None;
    }
    let parts: Vec<String> = s
        .resolved
        .reasons
        .iter()
        .map(|r| match (r, blocked_because(&s.thread)) {
            (Reason::GateBlocked, Some(why)) => format!("gate blocked: {why}"),
            _ => reason_text(*r).to_string(),
        })
        .collect();
    Some(parts.join(" · "))
}

/// Why the current gate round is blocked, from its first blocked check.
fn blocked_because(t: &crate::thread::Thread) -> Option<String> {
    gate::current(t)?
        .checks
        .into_iter()
        .find(|c| c.outcome == GateOutcome::Blocked)?
        .reason
}

/// The card's gate section: the newest round's status and age, then each
/// check with its report path or reason.
fn gate_lines(t: &crate::thread::Thread, w: usize, now: Time, l: &mut Vec<Line<'static>>) {
    let Some(g) = gate::latest(t) else {
        return;
    };
    let status = match g.status {
        gate::Status::Failed if g.failed_rounds >= 2 => "failed twice".to_string(),
        s => s.as_str().to_string(),
    };
    let when = match age(now, g.at) {
        a if a == "now" => "just now".to_string(),
        a => format!("{a} ago"),
    };
    let mut head = format!("Gate · {status} · {when}");
    if !g.current {
        head.push_str(" · before the newest report");
    }
    for x in wrap(&head, w) {
        l.push(Line::styled(x, dim()));
    }
    for c in &g.checks {
        let (mark, colour) = match c.outcome {
            GateOutcome::Pass => (Mark::Good, theme::GREEN),
            GateOutcome::Fail | GateOutcome::Blocked => (Mark::Bad, theme::RED),
            GateOutcome::Running => (Mark::Neutral, theme::OVERLAY1),
        };
        let what = gate::check_text(
            c.check,
            c.outcome,
            c.sha.as_deref(),
            c.diff_hash.as_deref(),
            None,
            None,
        );
        l.push(Line::from(vec![
            Span::styled(format!("{} ", mark.glyph()), Style::new().fg(colour)),
            Span::styled(ellipsize(&what, w.saturating_sub(2)), theme::normal_text()),
        ]));
        for note in c.reason.iter().chain(&c.report) {
            l.push(Line::styled(
                format!("  {}", ellipsize(note, w.saturating_sub(2))),
                theme::normal_text(),
            ));
        }
    }
}

/// Split `s` into lines of at most `w` cells, at spaces. A word wider than
/// `w` is cut with `…`.
pub fn wrap(s: &str, w: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for word in s.split_whitespace() {
        let word = ellipsize(word, w);
        if !cur.is_empty() && cur.width() + 1 + word.width() > w {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(&word);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn draw(f: &mut Frame, area: Rect, app: &mut App) {
    let now = app.clock.wall();
    let Some(panel) = app.threads.as_mut() else {
        return;
    };
    if panel.picker.is_some() {
        let lines = picker_lines(panel, area.width as usize);
        let sel = panel.picker.as_ref().map_or(0, |p| p.sel);
        // Keep the chosen thread on screen (the header takes two lines).
        let scroll = (sel + 3).saturating_sub(area.height as usize);
        f.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), area);
        return;
    }
    if let Some((top, lines)) = card_lines(panel, area.width as usize, now) {
        // The back row stays put; the rest scrolls under it.
        f.render_widget(
            Paragraph::new(top),
            Rect {
                height: area.height.min(1),
                ..area
            },
        );
        let body = Rect {
            y: area.y + area.height.min(1),
            height: area.height.saturating_sub(1),
            ..area
        };
        let max = lines.len().saturating_sub(body.height as usize);
        panel.card_scroll = panel.card_scroll.min(max);
        let scroll = panel.card_scroll as u16;
        f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), body);
        return;
    }
    let (lines, (start, end)) = list_lines(panel, area.width as usize, now);
    let h = area.height as usize;
    // Keep every line of the selected row on screen, its first line when
    // the row is taller than the pane.
    let scroll = end.saturating_sub(h).min(start);
    f.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), area);
}

/// The list's lines, and the lines the cursor's row takes (start, end).
fn list_lines(panel: &ThreadsPanel, w: usize, now: Time) -> (Vec<Line<'static>>, (usize, usize)) {
    // The top line is how old the facts are, yellow when the newest pull
    // failed. The group headers carry the counts.
    let facts = match panel.facts.fetched_at() {
        Some(at) => format!("facts {}", age(now, at)),
        None => "no facts yet".to_string(),
    };
    let st = if panel.facts.failing() {
        stale_style()
    } else {
        dim()
    };
    let mut lines = vec![Line::styled(ellipsize(&facts, w), st), Line::raw("")];
    for e in panel.error.iter().chain(&panel.notice) {
        lines.push(Line::styled(ellipsize(e, w), Style::new().fg(theme::RED)));
    }
    if let Some(q) = confirm_question(panel) {
        for x in wrap(&q, w) {
            lines.push(Line::styled(x, Style::new().fg(theme::YELLOW).bold()));
        }
    }
    let rows = panel.rows();
    if rows.is_empty() && panel.error.is_none() {
        lines.push(Line::styled("No open threads.", dim()));
    }
    let cursor = panel.selected();
    let mut sel = (0, 0);
    for (ri, r) in rows.iter().enumerate() {
        let selected = cursor == Some(ri);
        if let Row::Header(_) = r {
            if ri > 0 {
                lines.push(Line::raw(""));
            }
        }
        let start = lines.len();
        match *r {
            Row::Header(g) => {
                let arrow = if panel.collapsed.contains(&g) {
                    "▸"
                } else {
                    "▾"
                };
                // The label gives way before the count does.
                let count = panel.count(g).to_string();
                let room = w.saturating_sub(arrow.width() + count.width() + 2);
                let text = format!("{arrow} {} {count}", ellipsize(g.label(), room));
                let mut st = Style::new().fg(colour(g)).add_modifier(Modifier::BOLD);
                if selected {
                    st = st.add_modifier(Modifier::REVERSED);
                }
                lines.push(Line::styled(ellipsize(&text, w), st));
            }
            Row::Thread(i) => {
                let s = &panel.shown[i];
                let stripe = Span::styled("▌", Style::new().fg(colour(s.group)));
                let title_style = if selected {
                    Style::new().add_modifier(Modifier::REVERSED)
                } else {
                    theme::normal_text()
                };
                for x in title(&s.thread.goal, w.saturating_sub(1)) {
                    lines.push(Line::from(vec![
                        stripe.clone(),
                        Span::styled(x, title_style),
                    ]));
                }
                let (why, stale) = reason(s);
                let when = s.claim.as_ref().map(|c| age(now, c.at)).unwrap_or_default();
                let room = w.saturating_sub(1);
                let why = ellipsize(&why, room.saturating_sub(when.width() + 1));
                let gap = room.saturating_sub(why.width() + when.width());
                let st = if stale { stale_style() } else { dim() };
                lines.push(Line::from(vec![
                    stripe,
                    Span::styled(format!("{why}{}{when}", " ".repeat(gap)), st),
                ]));
            }
            Row::Evidence(i) => {
                evidence_lines(&mut lines, &panel.unclaimed[i], selected, w, now);
                if i + 1 == panel.unclaimed.len() {
                    lines.push(Line::styled(ellipsize(UNCLAIMED_HINT, w), dim()));
                }
            }
        }
        if selected {
            sel = (start, lines.len());
        }
    }
    if panel.skipped > 0 {
        lines.push(Line::raw(""));
        let n = panel.skipped;
        let text = if n == 1 {
            "1 thread file doesn't read".to_string()
        } else {
            format!("{n} thread files don't read")
        };
        lines.push(Line::styled(ellipsize(&text, w), stale_style()));
    }
    (lines, sel)
}

/// A row's title: the goal wrapped to at most two lines of `w` cells, the
/// second ending with `…` when the goal goes on.
fn title(goal: &str, w: usize) -> Vec<String> {
    let mut lines = wrap(goal, w);
    if lines.len() > 2 {
        lines.truncate(2);
        // Fits as is, or is cut a cell short to make room.
        lines[1] = ellipsize(&format!("{}…", lines[1]), w);
    }
    lines
}

/// One unclaimed piece of evidence: a striped title, then the striped
/// evidence name (marked when it came back after a dismissal) and the age
/// of its last activity.
fn evidence_lines(
    lines: &mut Vec<Line<'static>>,
    u: &Unclaimed,
    selected: bool,
    w: usize,
    now: Time,
) {
    let stripe = Span::styled("▌", Style::new().fg(colour(Group::Unclaimed)));
    let name = match &u.evidence {
        Evidence::Pr { repo, number } => format!("{repo}#{number}"),
        other => other.to_string(),
    };
    let title = u.entry.title.clone().unwrap_or_else(|| name.clone());
    let title_style = if selected {
        Style::new().add_modifier(Modifier::REVERSED)
    } else {
        theme::normal_text()
    };
    lines.push(Line::from(vec![
        stripe.clone(),
        Span::styled(ellipsize(&title, w.saturating_sub(1)), title_style),
    ]));
    let what = if u.resurfaced {
        format!("new activity · {name}")
    } else {
        name
    };
    let when = age(now, u.entry.updated_at.unwrap_or(u.entry.fetched_at));
    let room = w.saturating_sub(1);
    let what = ellipsize(&what, room.saturating_sub(when.width() + 1));
    let gap = room.saturating_sub(what.width() + when.width());
    lines.push(Line::from(vec![
        stripe,
        Span::styled(format!("{what}{}{when}", " ".repeat(gap)), dim()),
    ]));
}

/// `a`'s thread picker: the evidence, then the open threads to attach it
/// to, one line each with its group's stripe.
fn picker_lines(panel: &ThreadsPanel, w: usize) -> Vec<Line<'static>> {
    let Some(p) = &panel.picker else {
        return Vec::new();
    };
    let mut l = Vec::new();
    for x in wrap(&format!("Attach {} to:", p.evidence), w) {
        l.push(Line::styled(
            x,
            theme::normal_text().add_modifier(Modifier::BOLD),
        ));
    }
    l.push(Line::raw(""));
    for (i, id) in p.choices.iter().enumerate() {
        let Some(s) = panel.shown_by_id(id) else {
            continue;
        };
        let st = if i == p.sel {
            Style::new().add_modifier(Modifier::REVERSED)
        } else {
            theme::normal_text()
        };
        l.push(Line::from(vec![
            Span::styled("▌", Style::new().fg(colour(s.group))),
            Span::styled(ellipsize(&s.thread.goal, w.saturating_sub(1)), st),
        ]));
    }
    l.push(Line::raw(""));
    for x in wrap("Enter attach · Esc cancel", w) {
        l.push(Line::styled(x, dim()));
    }
    l
}

/// The card's back control, at the left of its top row. A click on it goes
/// back to the list ([`is_back`]).
pub const BACK: &str = "← Esc";

/// Whether a click at `(col, row)`, relative to the panel, is on the card's
/// back control.
pub fn is_back(col: u16, row: u16) -> bool {
    row == 0 && (col as usize) < BACK.width()
}

/// The card's top row: the back control at the left, the group and the age
/// of the newest report at the right. The group name gives way before the
/// age does.
fn card_top(s: &Shown, w: usize, now: Time) -> Line<'static> {
    let when = s
        .claim
        .as_ref()
        .map(|c| format!(" · {}", age(now, c.at)))
        .unwrap_or_default();
    let room = w.saturating_sub(BACK.width() + 1 + when.width());
    let group = ellipsize(s.group.label(), room);
    let gap = w.saturating_sub(BACK.width() + group.width() + when.width());
    Line::from(vec![
        Span::styled(BACK, dim()),
        Span::raw(" ".repeat(gap)),
        Span::styled(
            group,
            Style::new()
                .fg(colour(s.group))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(when, dim()),
    ])
}

/// The recall card for the panel's open thread: its top row, then the rest;
/// `None` when no card is open.
fn card_lines(
    panel: &ThreadsPanel,
    w: usize,
    now: Time,
) -> Option<(Line<'static>, Vec<Line<'static>>)> {
    let s = panel.card_thread()?;
    let label = |text: &str| Line::styled(text.to_string(), dim());
    let plain = |text: String| Line::styled(text, theme::normal_text());
    let mut l = vec![Line::raw(""), label("Goal")];
    for x in wrap(&s.thread.goal, w) {
        l.push(plain(x));
    }
    if s.thread.goal_changed() {
        for x in wrap(&format!("first goal: {}", s.thread.first_goal()), w) {
            l.push(label(&x));
        }
    }
    // Forced to needs you, the report's waiting-on is out of date: say
    // what forced it instead.
    if let Some(why) = forced(s) {
        for x in wrap(&why, w) {
            l.push(Line::styled(x, Style::new().fg(theme::RED)));
        }
    } else if let Some(on) = s.claim.as_ref().and_then(|c| c.waiting_on.as_deref()) {
        for x in wrap(&format!("→ {on}"), w) {
            l.push(plain(x));
        }
    }
    for st in &s.resolved.stale {
        for x in wrap(&format!("⚠ {}", st.why), w) {
            l.push(Line::styled(x, stale_style()));
        }
    }
    let claim = s.claim.as_ref();
    let priority = s
        .thread
        .priority
        .as_deref()
        .map(|p| panel.priorities.describe(p));
    // When the thread needs me, waiting on and Next say what to do;
    // progress is the agent's story and waits.
    let progress = claim
        .and_then(|c| c.progress.as_deref())
        .filter(|_| s.group != Group::NeedsYou);
    let fields = [
        ("Priority", priority.as_deref()),
        ("Progress", progress),
        ("Next", claim.and_then(|c| c.next.as_deref())),
        (
            "Parked because",
            claim.and_then(|c| c.park_reason.as_deref()),
        ),
    ];
    for (name, value) in fields {
        let Some(v) = value.filter(|v| !v.trim().is_empty() && v.trim() != "-") else {
            continue;
        };
        l.push(label(name));
        for x in wrap(v, w) {
            l.push(plain(x));
        }
    }
    let facts = crate::thread::facts::lines(&s.thread, &panel.facts);
    if s.resolved.unverified || !facts.is_empty() {
        let fetched = crate::thread::facts::checkable(&s.thread)
            .filter_map(|ev| panel.facts.get(ev).map(|e| e.fetched_at))
            .max();
        let head = match fetched {
            Some(at) => match age(now, at) {
                a if a == "now" => "Facts · just now".to_string(),
                a => format!("Facts · {a} old"),
            },
            None => "Facts".to_string(),
        };
        l.push(label(&head));
        // With evidence, its own lines say why it is unverified.
        if s.resolved.unverified && crate::thread::facts::checkable(&s.thread).next().is_none() {
            l.push(Line::from(vec![
                Span::styled("· ", dim()),
                Span::styled(
                    ellipsize("unverified: no evidence", w.saturating_sub(2)),
                    theme::normal_text(),
                ),
            ]));
        }
        for (mark, text) in facts {
            let colour = match mark {
                Mark::Good => theme::GREEN,
                Mark::Bad => theme::RED,
                Mark::Neutral => theme::OVERLAY1,
            };
            l.push(Line::from(vec![
                Span::styled(format!("{} ", mark.glyph()), Style::new().fg(colour)),
                Span::styled(ellipsize(&text, w.saturating_sub(2)), theme::normal_text()),
            ]));
        }
    }
    gate_lines(&s.thread, w, now, &mut l);
    let sessions: Vec<String> = s
        .thread
        .evidence
        .iter()
        .filter_map(|a| match &a.evidence {
            Evidence::Session(r) => Some(r.to_string()),
            _ => None,
        })
        .collect();
    if !sessions.is_empty() {
        l.push(label("Sessions"));
        for x in sessions {
            l.push(plain(ellipsize(&x, w)));
        }
    }
    if let Some(c) = claim {
        l.push(label("Last report"));
        let when = match age(now, c.at) {
            a if a == "now" => "just now".to_string(),
            a => format!("{a} ago"),
        };
        let text = format!("{when} by {}", c.by);
        l.push(plain(ellipsize(&text, w)));
    }
    if let Some(q) = confirm_question(panel) {
        l.push(Line::raw(""));
        for x in wrap(&q, w) {
            l.push(Line::styled(x, Style::new().fg(theme::YELLOW).bold()));
        }
    } else {
        let hints = hints(panel.confirmable(s));
        if !hints.is_empty() {
            l.push(Line::raw(""));
            for x in wrap(&hints.join(" · "), w) {
                l.push(label(&x));
            }
        }
    }
    if let Some(n) = &panel.notice {
        for x in wrap(n, w) {
            l.push(Line::styled(x, Style::new().fg(theme::RED)));
        }
    }
    Some((card_top(s, w, now), l))
}

/// `c`'s question, while it waits for y/n: `Confirm <goal>? y/n`.
fn confirm_question(panel: &ThreadsPanel) -> Option<String> {
    let id = panel.confirming.as_ref()?;
    let goal = panel
        .shown_by_id(id)
        .map_or(id.as_str(), |s| s.thread.goal.as_str());
    Some(format!("Confirm {goal}? y/n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_breaks_at_spaces_by_display_width() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("日本語 ok", 6), ["日本語", "ok"]);
        assert_eq!(wrap("abcdefghij", 4), ["abc…"]);
    }
}
