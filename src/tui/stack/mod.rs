//! Stacked placement (SPEC §10.13): the threads panel above the feed in
//! the feed sidebar pane, with a divider row between them.
//!
//! This is the routing layer over the two panels. [`draw`] picks what the
//! frame shows (the feed, the threads panel, or both) and [`handle_event`]
//! sends each terminal event to one panel: keys to the focused one, mouse
//! events to the one under the pointer. Each panel keeps its own key map
//! (`input::translate` for the feed, `threads::translate` for threads).

#[cfg(test)]
mod tests;

use crate::tui::app::App;
use crate::tui::{input, theme, threads, view};
use crossterm::event::{Event, KeyCode, KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The panel keys go to when both are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Threads,
    Feed,
}

/// The feed sidebar's stacking state.
pub struct Stack {
    /// The threads panel is shown above the feed.
    pub shown: bool,
    /// The threads panel's share of the pane's height, in (0, 1).
    pub share: f64,
    pub focus: Focus,
    /// A left press on the divider is being dragged.
    dragging: bool,
    /// Where the divider's position is kept between runs.
    state_path: PathBuf,
}

/// The sidebar state file, in feedr's config dir.
pub const STATE_FILE: &str = "sidebar-state.json";

/// What the sidebar keeps between runs.
#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    /// The threads panel's share of the stacked pane's height.
    divider: Option<f64>,
}

impl Stack {
    /// A stack whose divider starts where `state_path` kept it (the
    /// default when the file is missing or doesn't read).
    pub fn load(shown: bool, state_path: PathBuf) -> Self {
        let share = std::fs::read_to_string(&state_path)
            .ok()
            .and_then(|s| serde_json::from_str::<State>(&s).ok())
            .and_then(|s| s.divider)
            .unwrap_or(DEFAULT_SHARE);
        Stack {
            shown,
            share: clamp_share(share),
            focus: Focus::Feed,
            dragging: false,
            state_path,
        }
    }

    fn save(&self) -> anyhow::Result<()> {
        let state = State {
            divider: Some(self.share),
        };
        crate::feed::write::write_atomic(
            &self.state_path,
            &format!("{}\n", serde_json::to_string(&state)?),
        )
    }
}

/// The divider's position when none is kept.
pub const DEFAULT_SHARE: f64 = 0.5;
/// The fewest rows each panel keeps while the pane has room for them.
const MIN_THREADS_ROWS: u16 = 3;
const MIN_FEED_ROWS: u16 = 5;

fn clamp_share(share: f64) -> f64 {
    if share.is_finite() {
        share.clamp(0.05, 0.95)
    } else {
        DEFAULT_SHARE
    }
}

/// Where the panels sit in a stacked pane. Shared by [`draw`] and
/// [`handle_event`], so drawn and hit-tested rows can never drift apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackLayout {
    pub threads: Rect,
    pub divider: Rect,
    pub feed: Rect,
}

pub fn layout(area: Rect, share: f64) -> StackLayout {
    let h = area.height;
    let hi = h.saturating_sub(1 + MIN_FEED_ROWS);
    let want = (share * f64::from(h)).round() as u16;
    let top = if hi >= MIN_THREADS_ROWS {
        want.clamp(MIN_THREADS_ROWS, hi)
    } else {
        hi
    };
    let divider_h = u16::from(h > top);
    StackLayout {
        threads: Rect {
            height: top,
            ..area
        },
        divider: Rect {
            y: area.y + top,
            height: divider_h,
            ..area
        },
        feed: Rect {
            y: area.y + top + divider_h,
            height: h - top - divider_h,
            ..area
        },
    }
}

/// The share that puts the divider on `row`, as far as each panel's
/// minimum allows (so the kept share is where the divider is drawn).
fn drag_share(frame: Rect, row: u16) -> f64 {
    let h = f64::from(frame.height.max(1));
    let want = f64::from(row.saturating_sub(frame.y)) / h;
    let top = layout(frame, want).threads.height;
    clamp_share(f64::from(top) / h)
}

/// What the frame shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shows {
    Feed,
    Threads,
    Stacked,
}

fn shows(app: &App) -> Shows {
    match (&app.stack, &app.threads) {
        (Some(s), Some(_)) if s.shown && !app.collapsed => Shows::Stacked,
        (None, Some(_)) => Shows::Threads,
        _ => Shows::Feed,
    }
}

pub fn draw(f: &mut Frame, app: &mut App) {
    match shows(app) {
        Shows::Feed => view::draw(f, app),
        Shows::Threads => threads::view::draw(f, f.area(), app),
        Shows::Stacked => {
            let Some(stack) = app.stack.as_ref() else {
                return;
            };
            let l = layout(f.area(), stack.share);
            draw_divider(f, l.divider, stack.focus);
            threads::view::draw(f, l.threads, app);
            // Last: the feed's modals cover the whole frame.
            view::draw_in(f, l.feed, app);
        }
    }
}

/// A rule across the pane, labelled with the focused panel.
fn draw_divider(f: &mut Frame, area: Rect, focus: Focus) {
    if area.height == 0 {
        return;
    }
    let label = match focus {
        Focus::Threads => " ▲ threads ",
        Focus::Feed => " ▼ feed ",
    };
    let w = area.width as usize;
    let label = view::ellipsize(label, w.saturating_sub(2));
    let used = 2 + unicode_width::UnicodeWidthStr::width(label.as_str());
    let rule = Style::new().fg(theme::OVERLAY0);
    let line = Line::from(vec![
        Span::styled("─".repeat(w.min(2)), rule),
        Span::styled(
            label,
            Style::new().fg(theme::MAUVE).add_modifier(Modifier::BOLD),
        ),
        Span::styled("─".repeat(w.saturating_sub(used)), rule),
    ]);
    f.render_widget(Paragraph::new(line), area);
}

/// Route one terminal event (no modal open) to the panel it is for.
/// `frame` is the whole pane.
pub fn handle_event(app: &mut App, ev: &Event, frame: Rect) {
    match shows(app) {
        Shows::Threads => threads::handle_event(app, ev, frame),
        Shows::Feed => {
            if is_switch_key(ev) && app.threads.is_some() {
                if let Some(stack) = app.stack.as_mut() {
                    stack.shown = true;
                    return;
                }
            }
            feed_event(app, ev, frame)
        }
        Shows::Stacked => stacked_event(app, ev, frame),
    }
}

/// `t` shows or hides the stacked threads panel. Neither panel's key map
/// uses it.
fn is_switch_key(ev: &Event) -> bool {
    matches!(ev, Event::Key(k) if k.kind != KeyEventKind::Release && k.code == KeyCode::Char('t'))
}

/// Hand `ev` to the feed drawn in `area`: mouse positions are made
/// relative to the area, as `input::translate` expects.
fn feed_event(app: &mut App, ev: &Event, area: Rect) {
    let local = match ev {
        Event::Mouse(m) => Event::Mouse(MouseEvent {
            column: m.column.saturating_sub(area.x),
            row: m.row.saturating_sub(area.y),
            ..*m
        }),
        other => other.clone(),
    };
    if let Some(action) = input::translate(&local, app, (area.width, area.height)) {
        app.apply(action);
    }
}

fn stacked_event(app: &mut App, ev: &Event, frame: Rect) {
    let Some(stack) = app.stack.as_mut() else {
        return;
    };
    let l = layout(frame, stack.share);
    match ev {
        Event::Key(k) if k.kind != KeyEventKind::Release => {
            if is_switch_key(ev) {
                stack.shown = false;
                stack.focus = Focus::Feed;
                return;
            }
            if k.code == KeyCode::BackTab {
                stack.focus = match stack.focus {
                    Focus::Threads => Focus::Feed,
                    Focus::Feed => Focus::Threads,
                };
                return;
            }
            match stack.focus {
                Focus::Threads => threads::handle_event(app, ev, l.threads),
                Focus::Feed => feed_event(app, ev, l.feed),
            }
        }
        Event::Mouse(m) => {
            let pressed = m.kind == MouseEventKind::Down(MouseButton::Left);
            if stack.dragging {
                match m.kind {
                    MouseEventKind::Drag(MouseButton::Left) => {
                        stack.share = drag_share(frame, m.row);
                    }
                    MouseEventKind::Up(MouseButton::Left) => {
                        stack.dragging = false;
                        stack.share = drag_share(frame, m.row);
                        if let Err(e) = stack.save() {
                            app.status_msg = Some(format!("divider not kept: {e:#}"));
                        }
                    }
                    _ => {}
                }
                return;
            }
            if pressed && l.divider.height > 0 && m.row == l.divider.y {
                stack.dragging = true;
            } else if m.row >= l.feed.y {
                if pressed {
                    stack.focus = Focus::Feed;
                }
                feed_event(app, ev, l.feed);
            } else if m.row < l.threads.y + l.threads.height && pressed {
                stack.focus = Focus::Threads;
                threads::handle_event(app, ev, l.threads);
            }
        }
        _ => {}
    }
}
