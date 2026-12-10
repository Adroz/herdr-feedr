//! Stacked placement through the headless driver (SPEC §10.13): the
//! threads panel above the feed in one sidebar pane, the divider between
//! them, and which panel a key goes to.

use crate::feed::AgentRef;
use crate::thread::{Author, ClaimedState, Entry, Thread, Time};
use crate::tui::driver::Driver;
use crossterm::event::{KeyCode, KeyModifiers};

const FEED: &str = "# Feed\n\n- [ ] Alpha\n- [ ] Beta\n";

fn ago(mins: i64) -> Time {
    chrono::DateTime::parse_from_rfc3339("2026-01-15T09:00:00+00:00").unwrap()
        - chrono::Duration::minutes(mins)
}

fn thread(id: &str, goal: &str, state: ClaimedState, mins: i64) -> Thread {
    let mut t = Thread::new(id.into(), goal.into(), ago(mins + 60));
    let by = Author::Session(AgentRef::parse("claude:0198f3ab").unwrap());
    t.push(
        ago(mins),
        &by,
        Entry::Report {
            state,
            waiting_on: None,
            progress: None,
            next: None,
            evidence: Vec::new(),
            reason: None,
        },
    );
    t
}

fn threads() -> Vec<Thread> {
    vec![
        thread("add-retry", "Add retry", ClaimedState::WaitingOnMe, 30),
        thread("docs", "Docs: install", ClaimedState::ReadyToClose, 90),
    ]
}

fn line_of(d: &Driver, text: &str) -> usize {
    d.screen()
        .iter()
        .position(|l| l.contains(text))
        .unwrap_or_else(|| panic!("{text:?} not on screen: {:#?}", d.screen()))
}

#[test]
fn stacked_draws_threads_above_a_divider_above_the_feed() {
    let d = Driver::stacked(FEED, &threads(), 30, 20);
    let s = d.screen();
    assert_eq!(s[2], "▾ Needs you 1", "{s:#?}");
    let divider = line_of(&d, "─");
    assert!(line_of(&d, "Add retry") < divider);
    assert!(line_of(&d, "[ ] Alpha") > divider);
    assert!(s[19].ends_with('«'), "feed status row at the foot: {s:#?}");
    insta::assert_snapshot!("stacked_30x20", s.join("\n"));
}

#[test]
fn keys_go_to_the_feed_until_shift_tab_focuses_the_threads() {
    let mut d = Driver::stacked(FEED, &threads(), 30, 20);
    // Feed focused: `a` opens the create modal.
    d.key(KeyCode::Char('a'), KeyModifiers::NONE);
    assert!(
        d.screen().iter().any(|l| l.contains("New item")),
        "{:#?}",
        d.screen()
    );
    d.key(KeyCode::Esc, KeyModifiers::NONE);

    d.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert!(d.screen()[line_of(&d, "─")].contains("▲ threads"));
    let before = d.screen();
    // Threads focused: `a` is attach (not built), so nothing happens.
    d.key(KeyCode::Char('a'), KeyModifiers::NONE);
    assert_eq!(d.screen(), before);
    // ↓ and Enter move in the threads list and open a card.
    d.key(KeyCode::Down, KeyModifiers::NONE);
    d.key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(d.screen()[0].starts_with("← Esc"), "{:#?}", d.screen());
    assert!(
        d.screen().iter().any(|l| l.contains("[ ] Alpha")),
        "feed still shown"
    );

    d.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert!(d.screen()[line_of(&d, "─")].contains("▼ feed"));
    d.key(KeyCode::Char('q'), KeyModifiers::NONE);
    assert!(d.exit_requested());
}

#[test]
fn a_click_focuses_the_panel_under_it_and_feed_clicks_land_on_feed_rows() {
    let mut d = Driver::stacked(FEED, &threads(), 30, 20);
    d.click(5, 3); // a thread row
    assert!(d.screen()[line_of(&d, "─")].contains("▲ threads"));
    let alpha = line_of(&d, "[ ] Alpha") as u16;
    d.click(6, alpha); // the title zone of Alpha, below the divider
    assert!(
        d.screen().iter().any(|l| l.contains("Edit item")),
        "{:#?}",
        d.screen()
    );
    d.key(KeyCode::Esc, KeyModifiers::NONE);
    let beta = line_of(&d, "[ ] Beta") as u16;
    d.click(1, beta); // Beta's checkbox
    assert_eq!(d.feed(), "# Feed\n\n- [ ] Alpha\n- [~] Beta\n");
}

#[test]
fn a_click_on_the_card_back_control_goes_back_in_the_stack() {
    let mut d = Driver::stacked(FEED, &threads(), 30, 20);
    d.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    d.key(KeyCode::Down, KeyModifiers::NONE);
    let list = d.screen();
    d.key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(d.screen()[0].starts_with("← Esc"), "{:#?}", d.screen());
    d.click(2, 0);
    assert_eq!(d.screen(), list);
}

#[test]
fn dragging_the_divider_moves_it_and_a_new_sidebar_keeps_it() {
    let mut d = Driver::stacked(FEED, &threads(), 30, 20);
    let from = line_of(&d, "─") as u16;
    assert_eq!(from, 10);
    d.drag(&[(4, from), (4, 8), (4, 6)]);
    assert_eq!(line_of(&d, "─"), 6, "{:#?}", d.screen());
    insta::assert_snapshot!("stacked_30x20_dragged_up", d.screen().join("\n"));

    // The feed below didn't take the drag as a click.
    assert_eq!(d.feed(), FEED);
    // Each panel keeps a few rows: a drag past the top stops short of it.
    d.drag(&[(4, 6), (4, 0)]);
    assert_eq!(line_of(&d, "─"), 3);

    let again = Driver::stacked_with_state(FEED, &threads(), 30, 20, &d.sidebar_state());
    assert_eq!(line_of(&again, "─"), 3, "{:#?}", again.screen());
}

#[test]
fn t_switches_between_the_stack_and_the_feed_alone_and_keeps_the_divider() {
    let mut d = Driver::stacked(FEED, &threads(), 30, 20);
    d.drag(&[(4, 10), (4, 7)]);
    d.key(KeyCode::BackTab, KeyModifiers::SHIFT); // threads focused
    d.key(KeyCode::Char('t'), KeyModifiers::NONE);
    let s = d.screen();
    assert_eq!(s[0], "[ ] Alpha", "{s:#?}");
    assert!(!s.iter().any(|l| l.contains("Needs you") || l.contains('─')));
    // The feed alone takes the keys: `a` creates.
    d.key(KeyCode::Char('a'), KeyModifiers::NONE);
    assert!(d.screen().iter().any(|l| l.contains("New item")));
    d.key(KeyCode::Esc, KeyModifiers::NONE);

    d.key(KeyCode::Char('t'), KeyModifiers::NONE);
    assert_eq!(line_of(&d, "─"), 7, "{:#?}", d.screen());
    assert_eq!(d.screen()[2], "▾ Needs you 1");
}

#[test]
fn the_threads_pane_on_its_own_ignores_t() {
    let mut d = Driver::threads(&threads(), 30, 20);
    let before = d.screen();
    insta::assert_snapshot!("own_pane_30x20", before.join("\n"));
    d.key(KeyCode::Char('t'), KeyModifiers::NONE);
    assert_eq!(d.screen(), before);
}

/// A feed-only user never gets a threads dir: the stacked panel reads and
/// watches the store only once `t` first shows it (#76).
#[test]
fn the_hidden_threads_panel_reads_nothing_until_t_shows_it() {
    let mut d = Driver::feed_with_hidden_threads(FEED, 30, 20);
    d.advance(std::time::Duration::from_secs(120));
    assert!(!d.threads_dir().exists(), "created before it was shown");
    assert_eq!(d.screen()[0], "[ ] Alpha");
    d.key(KeyCode::Char('t'), KeyModifiers::NONE);
    assert!(d.threads_dir().is_dir(), "watched once shown");
    assert_eq!(d.screen()[0], "no facts yet", "{:#?}", d.screen());
}
