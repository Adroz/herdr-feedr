//! Drawing the threads pane (SPEC §10.2): the grouped list, or one thread's
//! recall card in its place.

use super::{hints, Group, Row, Shown, ThreadsPanel, UNCLAIMED_HINT};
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

/// A duration as the pane shows ages: `now`, `5m`, `2h`, `3d`, `2w`.
pub fn age(now: Time, then: Time) -> String {
    let mins = (now - then).num_minutes().max(0);
    match mins {
        0 => "now".into(),
        1..=59 => format!("{mins}m"),
        60..=1439 => format!("{}h", mins / 60),
        1440..=20159 => format!("{}d", mins / 1440),
        _ => format!("{}w", mins / 10080),
    }
}

fn reason_text(r: Reason) -> &'static str {
    match r {
        Reason::CiRed => "CI red",
        Reason::ChangesRequested => "changes requested",
        Reason::Conflicted => "conflicted",
        Reason::TicketComment => "ticket comment",
        Reason::GateFailedTwice => "gate failed twice",
        Reason::GateBlocked => "gate blocked",
    }
}

/// The row's short reason, and whether it is a stale warning: the
/// forced-state reasons, else the first stale flag's why, else what the
/// newest report says the thread waits on. A thread facts can't check
/// reads `unverified · ` before that.
pub fn reason(s: &Shown) -> (String, bool) {
    // While a gate check runs, the row says so (yellow if stale; the card
    // says why).
    if s.resolved.state == ClaimedState::ReadyToClose
        && s.resolved.reasons.is_empty()
        && gate::current(&s.thread).is_some_and(|g| g.status == gate::Status::Gating)
    {
        return (
            "ready to close · gating".into(),
            !s.resolved.stale.is_empty(),
        );
    }
    let (text, stale) = said(s);
    if !stale && s.resolved.reasons.is_empty() && s.resolved.unverified {
        return (format!("unverified · {text}"), false);
    }
    (text, stale)
}

fn said(s: &Shown) -> (String, bool) {
    if let Some(forced) = forced(s) {
        return (forced, false);
    }
    if let Some(st) = s.resolved.stale.first() {
        return (st.why.clone(), true);
    }
    let claim = s.claim.as_ref();
    let said = claim
        .and_then(|c| c.waiting_on.clone())
        .or_else(|| claim.and_then(|c| c.park_reason.clone()));
    let text = said.unwrap_or_else(|| {
        match s.resolved.state {
            ClaimedState::WaitingOnMe => "needs you",
            ClaimedState::WaitingOnOthers => "waiting",
            ClaimedState::AgentWorking => "working",
            ClaimedState::ReadyToClose => "ready to close",
            ClaimedState::Parked => "parked",
            ClaimedState::Done => "done",
        }
        .to_string()
    });
    (text, false)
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
    let lines = if panel.card.is_some() {
        card_lines(panel, area.width as usize, now)
    } else {
        Vec::new()
    };
    if !lines.is_empty() {
        let max = lines.len().saturating_sub(area.height as usize);
        panel.card_scroll = panel.card_scroll.min(max);
        let scroll = panel.card_scroll as u16;
        f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), area);
        return;
    }
    let (lines, sel_line) = list_lines(panel, area.width as usize, now);
    let h = area.height as usize;
    // Keep both lines of the selected row on screen.
    let scroll = (sel_line + 2).saturating_sub(h);
    f.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), area);
}

/// The list's lines, and the line the cursor is on.
fn list_lines(panel: &ThreadsPanel, w: usize, now: Time) -> (Vec<Line<'static>>, usize) {
    let need = panel.count(Group::NeedsYou);
    let working = panel.count(Group::AgentWorking);
    let head = ellipsize(&format!("{need} need you"), w);
    let rest = ellipsize(
        &format!(" · {working} working"),
        w.saturating_sub(head.width()),
    );
    let mut top = Line::from(vec![
        Span::styled(
            head,
            Style::new().fg(theme::RED).add_modifier(Modifier::BOLD),
        ),
        Span::styled(rest, dim()),
    ]);
    // How old the facts are; yellow when the newest pull failed.
    if let Some(at) = panel.facts.fetched_at() {
        let room = w.saturating_sub(top.width());
        let st = if panel.facts.failing() {
            stale_style()
        } else {
            dim()
        };
        let text = ellipsize(&format!(" · facts {}", age(now, at)), room);
        top.push_span(Span::styled(text, st));
    }
    let mut lines = vec![top, Line::raw("")];
    for e in panel.error.iter().chain(&panel.notice) {
        lines.push(Line::styled(ellipsize(e, w), Style::new().fg(theme::RED)));
    }
    let rows = panel.rows();
    if rows.is_empty() && panel.error.is_none() {
        lines.push(Line::styled("No open threads.", dim()));
    }
    let sel = panel.selected();
    let mut sel_line = 0;
    for (ri, r) in rows.iter().enumerate() {
        let selected = sel == Some(ri);
        if let Row::Header(_) = r {
            if ri > 0 {
                lines.push(Line::raw(""));
            }
        }
        if selected {
            sel_line = lines.len();
        }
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
                lines.push(Line::from(vec![
                    stripe.clone(),
                    Span::styled(ellipsize(&s.thread.goal, w.saturating_sub(1)), title_style),
                ]));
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
    (lines, sel_line)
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

/// The recall card for the panel's open thread; empty when it has none.
fn card_lines(panel: &ThreadsPanel, w: usize, now: Time) -> Vec<Line<'static>> {
    let Some(s) = panel.card_thread() else {
        return Vec::new();
    };
    let label = |text: &str| Line::styled(text.to_string(), dim());
    let plain = |text: String| Line::styled(text, theme::normal_text());
    let mut l = vec![label("← Esc back"), Line::raw("")];
    for x in wrap(&s.thread.id, w) {
        l.push(Line::styled(
            x,
            theme::normal_text().add_modifier(Modifier::BOLD),
        ));
    }
    let when = s
        .claim
        .as_ref()
        .map(|c| format!(" · {}", age(now, c.at)))
        .unwrap_or_default();
    l.push(Line::from(vec![
        Span::styled(
            s.group.label().to_string(),
            Style::new()
                .fg(colour(s.group))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(when, dim()),
    ]));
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
    let fields = [
        ("Goal", Some(s.thread.goal.as_str())),
        ("Priority", priority.as_deref()),
        ("Progress", claim.and_then(|c| c.progress.as_deref())),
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
    if let Some(c) = claim {
        l.push(label("Last report"));
        let when = match age(now, c.at) {
            a if a == "now" => "just now".to_string(),
            a => format!("{a} ago"),
        };
        let text = format!("{when} by {}", c.by);
        l.push(plain(ellipsize(&text, w)));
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
    let hints = hints();
    if !hints.is_empty() {
        l.push(Line::raw(""));
        for x in wrap(&hints.join(" · "), w) {
            l.push(label(&x));
        }
    }
    if let Some(n) = &panel.notice {
        for x in wrap(n, w) {
            l.push(Line::styled(x, Style::new().fg(theme::RED)));
        }
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Time {
        chrono::DateTime::parse_from_rfc3339(s).unwrap()
    }

    #[test]
    fn ages_read_in_the_largest_whole_unit() {
        let now = t("2026-01-15T09:00:00+00:00");
        for (then, want) in [
            ("2026-01-15T08:59:30+00:00", "now"),
            ("2026-01-15T08:55:00+00:00", "5m"),
            ("2026-01-15T07:00:00+00:00", "2h"),
            ("2026-01-12T09:00:00+00:00", "3d"),
            ("2025-12-25T09:00:00+00:00", "3w"),
            ("2026-01-15T10:00:00+00:00", "now"),
        ] {
            assert_eq!(age(now, t(then)), want, "{then}");
        }
    }

    #[test]
    fn wrap_breaks_at_spaces_by_display_width() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("日本語 ok", 6), ["日本語", "ok"]);
        assert_eq!(wrap("abcdefghij", 4), ["abc…"]);
    }
}
