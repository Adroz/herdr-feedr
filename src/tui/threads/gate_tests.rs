//! The done gate in the threads pane (SPEC §10.9): the gating row and the
//! card's gate result.

use crate::feed::AgentRef;
use crate::thread::{Author, ClaimedState, Entry, GateCheck, GateOutcome, Thread, Time};
use crate::tui::driver::Driver;
use crossterm::event::{KeyCode, KeyModifiers};

/// The driver's wall clock: 2026-01-15 09:00 UTC.
fn ago(mins: i64) -> Time {
    chrono::DateTime::parse_from_rfc3339("2026-01-15T09:00:00+00:00").unwrap()
        - chrono::Duration::minutes(mins)
}

fn by(session: &str) -> Author {
    Author::Session(AgentRef::parse(&format!("claude:{session}")).unwrap())
}

fn report(t: &mut Thread, state: ClaimedState, mins: i64) {
    t.push(
        ago(mins),
        &by("worker"),
        Entry::Report {
            state,
            waiting_on: None,
            progress: None,
            next: None,
            evidence: Vec::new(),
            reason: None,
        },
    );
}

fn gate(t: &mut Thread, check: GateCheck, outcome: GateOutcome, mins: i64, note: Option<&str>) {
    let (report, reason) = match outcome {
        GateOutcome::Blocked => (None, note.map(str::to_string)),
        _ => (note.map(str::to_string), None),
    };
    t.push(
        ago(mins),
        &by("overseer"),
        Entry::Gate {
            check,
            outcome,
            sha: Some("abc1234def".into()),
            diff_hash: None,
            covers: Vec::new(),
            report,
            reason,
        },
    );
}

/// "Add retry", claiming ready to close 30 minutes ago.
fn ready() -> Thread {
    let mut t = Thread::new("add-retry".into(), "Add retry".into(), ago(120));
    report(&mut t, ClaimedState::AgentWorking, 90);
    report(&mut t, ClaimedState::ReadyToClose, 30);
    t
}

/// Open the card of the one thread listed, opening its group first if it
/// starts collapsed.
fn open_card(d: &mut Driver) {
    if d.screen()[2].starts_with('▸') {
        d.key(KeyCode::Enter, KeyModifiers::NONE);
    }
    d.key(KeyCode::Down, KeyModifiers::NONE);
    d.key(KeyCode::Enter, KeyModifiers::NONE);
}

#[test]
fn a_row_reads_gating_while_a_check_runs() {
    let mut t = ready();
    gate(&mut t, GateCheck::FreshEyes, GateOutcome::Running, 5, None);
    let d = Driver::threads(&[t], 46, 12);
    let screen = d.screen();
    assert_eq!(screen[2], "▾ Ready to close 1");
    assert_eq!(screen[4], "▌gating                                    30m");
}

#[test]
fn the_card_shows_the_latest_gate_result() {
    let mut t = ready();
    gate(
        &mut t,
        GateCheck::FreshEyes,
        GateOutcome::Pass,
        10,
        Some("/r/fresh-eyes.md"),
    );
    gate(
        &mut t,
        GateCheck::Verify,
        GateOutcome::Fail,
        5,
        Some("/r/verify.md"),
    );
    for w in [20, 46] {
        let mut d = Driver::threads(std::slice::from_ref(&t), w, 24);
        open_card(&mut d);
        insta::assert_snapshot!(format!("threads_card_gate_{w}"), d.screen().join("\n"));
    }
    let mut d = Driver::threads(&[t], 46, 24);
    open_card(&mut d);
    let card = d.screen();
    let g = card.iter().position(|l| l.starts_with("Gate")).unwrap();
    assert_eq!(card[g], "Gate · failed · 5m ago");
    assert_eq!(card[g + 1], "✓ fresh-eyes pass on abc1234");
    assert_eq!(card[g + 2], "  /r/fresh-eyes.md");
    assert_eq!(card[g + 3], "✗ verify fail on abc1234");
    assert_eq!(card[g + 4], "  /r/verify.md");
    // The thread is back with its agent after one failed round.
    assert!(card[0].ends_with("Agent working · 30m"), "{card:#?}");
}

#[test]
fn a_blocked_gate_puts_the_thread_in_needs_you_with_the_reason() {
    let mut t = ready();
    gate(
        &mut t,
        GateCheck::Verify,
        GateOutcome::Blocked,
        5,
        Some("dev environment down"),
    );
    let d = Driver::threads(&[t], 46, 12);
    let screen = d.screen();
    assert_eq!(screen[2], "▾ Needs you 1");
    assert_eq!(screen[4], "▌gate blocked: dev environment down        30m");
}

#[test]
fn a_second_failed_round_puts_the_thread_in_needs_you() {
    let mut t = ready();
    gate(
        &mut t,
        GateCheck::Verify,
        GateOutcome::Fail,
        25,
        Some("/r/1.md"),
    );
    report(&mut t, ClaimedState::ReadyToClose, 20);
    gate(
        &mut t,
        GateCheck::Verify,
        GateOutcome::Fail,
        5,
        Some("/r/2.md"),
    );
    let mut d = Driver::threads(&[t], 46, 24);
    assert_eq!(d.screen()[2], "▾ Needs you 1");
    assert_eq!(
        d.screen()[4],
        "▌gate failed twice                         20m"
    );
    open_card(&mut d);
    let card = d.screen();
    assert!(
        card.contains(&"Gate · failed twice · 5m ago".to_string()),
        "{card:#?}"
    );
    assert!(card.contains(&"  /r/2.md".to_string()), "{card:#?}");
}
