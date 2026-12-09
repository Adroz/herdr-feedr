//! The threads pane through the headless driver (SPEC §10.2): what a user
//! sees and what keys do.

use crate::feed::AgentRef;
use crate::thread::{Author, ClaimedState, Entry, Evidence, Thread, Time};
use crate::tui::driver::Driver;
use crate::tui::AppEvent;
use crossterm::event::{KeyCode, KeyModifiers};

/// The driver's wall clock: 2026-01-15 09:00 UTC.
fn ago(mins: i64) -> Time {
    chrono::DateTime::parse_from_rfc3339("2026-01-15T09:00:00+00:00").unwrap()
        - chrono::Duration::minutes(mins)
}

fn agent() -> Author {
    Author::Session(AgentRef::parse("claude:0198f3ab").unwrap())
}

/// A thread whose one report claims `state`, `mins` minutes ago.
fn thread(id: &str, goal: &str, state: ClaimedState, mins: i64) -> Thread {
    let mut t = Thread::new(id.into(), goal.into(), ago(mins + 60));
    report(&mut t, state, mins, |_| {});
    t
}

/// Append a report claiming `state`, `mins` ago, by the agent; `fill`
/// sets its narrative fields.
fn report(t: &mut Thread, state: ClaimedState, mins: i64, fill: impl FnOnce(&mut Entry)) {
    let mut e = Entry::Report {
        state,
        waiting_on: None,
        progress: None,
        next: None,
        evidence: Vec::new(),
        reason: None,
    };
    fill(&mut e);
    t.push(ago(mins), &agent(), e);
}

fn waiting_on(t: &mut Thread, who: &str) {
    let mut c = t.log.pop().unwrap();
    if let crate::thread::LogEntry::Known(s) = &mut c {
        if let Entry::Report { waiting_on, .. } = &mut s.entry {
            *waiting_on = Some(who.into());
        }
    }
    t.log.push(c);
}

/// One thread in each state, and a done one that isn't listed.
fn board() -> Vec<Thread> {
    let mut rebase = thread(
        "add-retry",
        "Add retry to the upload client",
        ClaimedState::WaitingOnMe,
        2 * 24 * 60,
    );
    waiting_on(&mut rebase, "you: rebase and fix CI");
    let review = thread(
        "rename-config-keys",
        "Rename config keys",
        ClaimedState::WaitingOnMe,
        6 * 60,
    );
    let docs = thread(
        "docs-install-guide",
        "Docs: install guide",
        ClaimedState::ReadyToClose,
        60,
    );
    let mut bump = thread(
        "bump-parser",
        "Bump the parser dependency",
        ClaimedState::WaitingOnOthers,
        90,
    );
    waiting_on(&mut bump, "reviewer");
    let batch = thread(
        "fix-12-widgets",
        "Batch: fix 12 widgets",
        ClaimedState::AgentWorking,
        10,
    );
    let mut theme = thread(
        "theme-follow-up",
        "Theme follow-up",
        ClaimedState::AgentWorking,
        8 * 24 * 60,
    );
    report(&mut theme, ClaimedState::Parked, 7 * 24 * 60, |e| {
        if let Entry::Report { reason, .. } = e {
            *reason = Some("stacked on add-retry".into());
        }
    });
    let shipped = thread("shipped", "Shipped already", ClaimedState::Done, 5);
    vec![rebase, review, docs, bump, batch, theme, shipped]
}

fn enter(d: &mut Driver) {
    d.key(KeyCode::Enter, KeyModifiers::NONE);
}

fn down(d: &mut Driver, n: usize) {
    for _ in 0..n {
        d.key(KeyCode::Down, KeyModifiers::NONE);
    }
}

#[test]
fn groups_show_in_fixed_order_with_the_quiet_ones_collapsed() {
    for w in [20, 46] {
        let d = Driver::threads(&board(), w, 24);
        insta::assert_snapshot!(format!("threads_list_{w}"), d.screen().join("\n"));
    }
    let screen = Driver::threads(&board(), 46, 24).screen();
    let headers: Vec<&str> = screen
        .iter()
        .map(|l| l.as_str())
        .filter(|l| l.starts_with('▾') || l.starts_with('▸'))
        .collect();
    assert_eq!(
        headers,
        [
            "▾ Needs you 2",
            "▾ Ready to close 1",
            "▾ Waiting on others 1",
            "▸ Agent working 1",
            "▸ Parked 1",
        ]
    );
    assert!(
        !screen.iter().any(|l| l.contains("Shipped")),
        "done is not listed"
    );
}

#[test]
fn the_top_line_counts_who_needs_you_and_what_is_working() {
    let d = Driver::threads(&board(), 46, 24);
    assert_eq!(d.screen()[0], "2 need you · 1 working");
    assert_eq!(d.cell_fg(0, 0), crate::tui::theme::RED);
}

#[test]
fn an_empty_store_says_so() {
    let d = Driver::threads(&[], 30, 6);
    assert_eq!(
        d.screen()[..3],
        ["0 need you · 0 working", "", "No open threads."]
    );
}

#[test]
fn a_row_is_a_striped_title_then_a_reason_and_age() {
    let d = Driver::threads(&board(), 24, 24);
    let screen = d.screen();
    let at = screen
        .iter()
        .position(|l| l.starts_with("▌Add retry"))
        .unwrap();
    assert_eq!(screen[at], "▌Add retry to the uploa…");
    assert_eq!(screen[at + 1], "▌you: rebase and fix… 2d");
    assert_eq!(d.cell_fg(0, at as u16), crate::tui::theme::RED, "stripe");
    let bump = screen.iter().position(|l| l.starts_with("▌Bump")).unwrap();
    assert_eq!(screen[bump + 1], "▌reviewer             1h");
    assert_eq!(d.cell_fg(0, bump as u16), crate::tui::theme::PEACH);
}

#[test]
fn enter_on_a_header_toggles_its_group() {
    let mut d = Driver::threads(&board(), 46, 24);
    // The cursor starts on the first header.
    enter(&mut d);
    assert_eq!(d.screen()[2], "▸ Needs you 2");
    assert!(!d.screen().iter().any(|l| l.contains("Add retry")));
    enter(&mut d);
    assert_eq!(d.screen()[2], "▾ Needs you 2");

    // Tab walks headers: Needs you → Ready → Others → Agent working.
    for _ in 0..3 {
        d.key(KeyCode::Tab, KeyModifiers::NONE);
    }
    enter(&mut d);
    insta::assert_snapshot!("threads_agent_working_open", d.screen().join("\n"));
    assert!(d.screen().contains(&"▾ Agent working 1".to_string()));
}

#[test]
fn enter_on_a_thread_opens_its_recall_card_and_esc_goes_back() {
    let mut t = thread(
        "add-retry",
        "Add retry to the upload client",
        ClaimedState::AgentWorking,
        3 * 60,
    );
    report(&mut t, ClaimedState::WaitingOnMe, 2 * 60, |e| {
        if let Entry::Report {
            waiting_on,
            progress,
            next,
            ..
        } = e
        {
            *waiting_on = Some("you: rebase and fix CI".into());
            *progress = Some("Draft PR open; tests green locally.".into());
            *next = Some("Rebase, get CI green, mark ready.".into());
        }
    });
    t.attach(
        Evidence::Session(AgentRef::parse("claude:0198f3ab").unwrap()),
        ago(3 * 60),
        &agent(),
    );
    t.attach("pr:acme/widgets#12".parse().unwrap(), ago(3 * 60), &agent());
    for w in [20, 46] {
        let mut d = Driver::threads(std::slice::from_ref(&t), w, 24);
        let list = d.screen();
        down(&mut d, 1);
        enter(&mut d);
        insta::assert_snapshot!(format!("threads_card_{w}"), d.screen().join("\n"));
        d.key(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(d.screen(), list);
    }
}

#[test]
fn keys_not_built_yet_do_nothing_and_have_no_hint() {
    let mut d = Driver::threads(&board(), 46, 24);
    down(&mut d, 1);
    let list = d.screen();
    for c in ['r', 'o', 'a', 'd', 'p', 's', 'R'] {
        d.key(KeyCode::Char(c), KeyModifiers::NONE);
        assert_eq!(d.screen(), list, "{c} on the list");
    }
    enter(&mut d);
    let card = d.screen();
    for c in ['r', 'o', 'a', 'd', 'p', 's', 'R'] {
        d.key(KeyCode::Char(c), KeyModifiers::NONE);
        assert_eq!(d.screen(), card, "{c} on the card");
    }
    assert!(d.herdr_calls().is_empty(), "{:?}", d.herdr_calls());
    for hint in ["re-pull", "open PR", "attach", "dismiss"] {
        assert!(!card.iter().any(|l| l.contains(hint)), "{hint} hinted");
    }
    assert!(!d.exit_requested());
}

#[test]
fn q_quits() {
    let mut d = Driver::threads(&board(), 46, 24);
    d.key(KeyCode::Char('q'), KeyModifiers::NONE);
    assert!(d.exit_requested());
}

#[test]
fn the_pane_reloads_when_the_store_changes_and_keeps_the_cursor() {
    let mut d = Driver::threads(&board(), 46, 24);
    down(&mut d, 1); // onto "Rename config keys", the newer report
    let renamed = d
        .screen()
        .iter()
        .position(|l| l.contains("Rename"))
        .unwrap();

    let fresh = thread(
        "brand-new",
        "Brand new thread",
        ClaimedState::WaitingOnMe,
        0,
    );
    d.write_thread(&fresh);
    assert!(
        !d.screen().iter().any(|l| l.contains("Brand new")),
        "nothing reloads before the watcher says so"
    );
    d.push(AppEvent::ThreadsChanged);
    let screen = d.screen();
    assert_eq!(screen[0], "3 need you · 1 working");
    assert_eq!(screen[4], "▌needs you                                 now");
    assert_eq!(screen[3], "▌Brand new thread", "newest report first");
    // Still on "Rename config keys", now one row further down.
    enter(&mut d);
    assert!(d.screen().contains(&"rename-config-keys".to_string()));
    assert!(renamed < screen.iter().position(|l| l.contains("Rename")).unwrap());
}

#[test]
fn a_card_closes_when_its_thread_is_finished_elsewhere() {
    let mut d = Driver::threads(&board(), 46, 24);
    down(&mut d, 2); // "Add retry", below the newer "Rename config keys"
    enter(&mut d);
    assert!(d.screen().contains(&"add-retry".to_string()));
    let mut done = board().remove(0);
    report(&mut done, ClaimedState::Done, 0, |_| {});
    d.write_thread(&done);
    d.push(AppEvent::ThreadsChanged);
    assert_eq!(d.screen()[0], "1 need you · 1 working");
}

#[test]
fn the_cursor_scrolls_the_list_to_keep_the_row_in_view() {
    let d0 = Driver::threads(&board(), 46, 8);
    assert_eq!(d0.screen()[0], "2 need you · 1 working");
    let mut d = Driver::threads(&board(), 46, 8);
    down(&mut d, 4); // Ready to close header, then "Docs: install guide"
    let screen = d.screen();
    assert!(
        screen.iter().any(|l| l == "▌Docs: install guide"),
        "{screen:#?}"
    );
    assert!(screen.iter().any(|l| l.starts_with("▌ready to close")));
}

#[test]
fn a_report_made_this_minute_reads_just_now_on_the_card() {
    let t = thread("fresh", "Fresh thread", ClaimedState::WaitingOnMe, 0);
    let mut d = Driver::threads(&[t], 46, 24);
    down(&mut d, 1);
    enter(&mut d);
    assert!(
        d.screen()
            .contains(&"just now by claude:0198f3ab".to_string()),
        "{:#?}",
        d.screen()
    );
}

// ---- Liveness and go to session (SPEC §10.4) ----

use crate::tui::socket::{AgentInfo, AgentStatus};

fn herdr_agent(pane: &str, session: &str, status: AgentStatus) -> AgentInfo {
    AgentInfo {
        pane_id: pane.into(),
        kind: "claude".into(),
        session_id: session.into(),
        status,
    }
}

/// An agent-working thread reported 2 h ago by `claude:0198f3ab`, which
/// is attached.
fn working_thread() -> Thread {
    let mut t = thread(
        "add-retry",
        "Add retry to the upload client",
        ClaimedState::AgentWorking,
        2 * 60,
    );
    t.attach(
        Evidence::Session(AgentRef::parse("claude:0198f3ab").unwrap()),
        ago(2 * 60),
        &agent(),
    );
    t
}

/// The Agent working group, opened.
fn open_working(d: &mut Driver) {
    enter(d);
}

fn calls_but_tokens(d: &Driver) -> Vec<String> {
    d.herdr_calls()
        .into_iter()
        .filter(|c| !c.starts_with("report_metadata") && c != "list_panes")
        .collect()
}

#[test]
fn says_working_with_an_idle_session_shows_the_stale_reason_in_yellow() {
    let mut d = Driver::threads(&[working_thread()], 46, 12);
    open_working(&mut d);
    let row = |d: &Driver| {
        d.screen()
            .iter()
            .position(|l| l.starts_with("▌Add retry"))
            .unwrap()
    };
    assert_eq!(
        d.screen()[row(&d) + 1],
        "▌working                                    2h",
        "liveness unknown until herdr answers: no flag"
    );
    d.push(AppEvent::Agents(vec![herdr_agent(
        "w1:p7",
        "0198f3ab",
        AgentStatus::Idle,
    )]));
    insta::assert_snapshot!("threads_stale_no_live_session", d.screen().join("\n"));
    let r = row(&d);
    assert_eq!(
        d.screen()[r + 1],
        "▌says working, no live session for 2 h      2h"
    );
    assert_eq!(d.cell_fg(1, r as u16 + 1), crate::tui::theme::YELLOW);

    // The session starts working: the flag goes.
    d.push(AppEvent::AgentStatus {
        pane_id: "w1:p7".into(),
        status: AgentStatus::Working,
    });
    assert_eq!(
        d.screen()[r + 1],
        "▌working                                    2h"
    );
}

#[test]
fn the_stale_flag_appears_as_time_passes_without_any_event() {
    let mut t = working_thread();
    // Reported 10 minutes ago: not stale yet.
    t.log.clear();
    report(&mut t, ClaimedState::AgentWorking, 10, |_| {});
    let mut d = Driver::threads(&[t], 46, 12);
    open_working(&mut d);
    d.push(AppEvent::Agents(vec![]));
    assert!(!d.screen().iter().any(|l| l.contains("says working")));
    d.advance(std::time::Duration::from_secs(6 * 60));
    assert!(
        d.screen()
            .iter()
            .any(|l| l.contains("says working, no live session for 16 min")),
        "{:#?}",
        d.screen()
    );
}

#[test]
fn g_on_the_card_focuses_the_live_session_and_is_hinted() {
    let mut d = Driver::threads(&[working_thread()], 46, 24);
    d.push(AppEvent::Agents(vec![herdr_agent(
        "w1:p7",
        "0198f3ab",
        AgentStatus::Working,
    )]));
    open_working(&mut d);
    down(&mut d, 1);
    enter(&mut d);
    assert!(d.screen().iter().any(|l| l.contains("g go to session")));
    d.key(KeyCode::Char('g'), KeyModifiers::NONE);
    assert_eq!(calls_but_tokens(&d), ["focus_agent w1:p7"]);
}

#[test]
fn g_on_a_list_row_with_no_live_session_resumes_it_in_a_new_tab() {
    let mut d = Driver::threads(&[working_thread()], 46, 24);
    d.push(AppEvent::Agents(vec![]));
    open_working(&mut d);
    down(&mut d, 1);
    d.key(KeyCode::Char('g'), KeyModifiers::NONE);
    assert_eq!(
        calls_but_tokens(&d),
        [
            "create_tab resume claude",
            "agent_start feedr-resume-0198f3ab claude w9:p9 --resume 0198f3ab",
        ]
    );
}

#[test]
fn g_on_a_header_or_a_thread_with_no_session_does_nothing_but_say_so() {
    let mut d = Driver::threads(&board(), 46, 24);
    d.key(KeyCode::Char('g'), KeyModifiers::NONE);
    assert!(calls_but_tokens(&d).is_empty());
    down(&mut d, 1);
    let mut t = board().remove(1);
    t.evidence.clear();
    d.write_thread(&t);
    d.push(AppEvent::ThreadsChanged);
    d.key(KeyCode::Char('g'), KeyModifiers::NONE);
    assert!(calls_but_tokens(&d).is_empty());
    assert!(
        d.screen()
            .iter()
            .any(|l| l.contains("rename-config-keys has no session")),
        "{:#?}",
        d.screen()
    );
}

#[test]
fn agent_panes_get_thread_tokens_on_change_and_again_before_the_ttl() {
    let mut d = Driver::threads(&[working_thread()], 46, 24);
    let tokens = |d: &Driver| -> Vec<String> {
        d.herdr_calls()
            .into_iter()
            .filter(|c| c.starts_with("report_metadata"))
            .collect()
    };
    assert!(tokens(&d).is_empty(), "no agents known yet");
    d.push(AppEvent::Agents(vec![herdr_agent(
        "w1:p7",
        "0198f3ab",
        AgentStatus::Working,
    )]));
    let want = "report_metadata w1:p7 herdr-feedr feedr_thread=add-retry \
                feedr_state=agent-working ttl=86400000";
    assert_eq!(tokens(&d), [want]);

    // Nothing changed: no repeat within the refresh period.
    d.advance(std::time::Duration::from_secs(60 * 60));
    assert_eq!(tokens(&d).len(), 1);

    // A new state is reported at once.
    let mut t = working_thread();
    report(&mut t, ClaimedState::WaitingOnMe, 0, |_| {});
    d.write_thread(&t);
    d.push(AppEvent::ThreadsChanged);
    assert_eq!(
        tokens(&d).last().unwrap(),
        "report_metadata w1:p7 herdr-feedr feedr_thread=add-retry \
         feedr_state=waiting-on-me ttl=86400000"
    );

    // Unchanged tokens are reported again before the 24 h TTL runs out.
    let n = tokens(&d).len();
    d.advance(std::time::Duration::from_secs(6 * 60 * 60 + 60));
    assert_eq!(tokens(&d).len(), n + 1);
}

#[test]
fn the_card_shows_the_priority_and_its_text() {
    let mut t = thread(
        "port-importer",
        "Port the importer",
        ClaimedState::WaitingOnMe,
        30,
    );
    t.priority = Some("ship-v2".into());
    let list = "- [ ] {ship-v2} Ship v2 of the importer\n";
    for w in [20, 46] {
        let mut d = Driver::threads_with_priorities(std::slice::from_ref(&t), list, w, 24);
        down(&mut d, 1);
        enter(&mut d);
        insta::assert_snapshot!(format!("threads_card_priority_{w}"), d.screen().join("\n"));
    }
    let mut d = Driver::threads_with_priorities(&[t], list, 46, 24);
    down(&mut d, 1);
    enter(&mut d);
    let screen = d.screen();
    let at = screen.iter().position(|l| l == "Priority").unwrap();
    assert_eq!(screen[at + 1], "ship-v2 — Ship v2 of the importer");
}

#[test]
fn a_slug_gone_from_the_list_reads_unknown_priority() {
    let mut t = thread(
        "port-importer",
        "Port the importer",
        ClaimedState::WaitingOnMe,
        30,
    );
    t.priority = Some("ship-v2".into());
    let mut d = Driver::threads_with_priorities(&[t.clone()], "- [ ] {hire} Hire\n", 46, 24);
    down(&mut d, 1);
    enter(&mut d);
    assert!(
        d.screen()
            .contains(&"ship-v2 — unknown priority".to_string()),
        "{:#?}",
        d.screen()
    );

    // No list at all reads the same, and is not an error.
    let mut d = Driver::threads(&[t], 46, 24);
    down(&mut d, 1);
    enter(&mut d);
    assert!(d
        .screen()
        .contains(&"ship-v2 — unknown priority".to_string()));
}

#[test]
fn the_list_is_re_read_when_the_store_reloads() {
    let mut t = thread(
        "port-importer",
        "Port the importer",
        ClaimedState::WaitingOnMe,
        30,
    );
    t.priority = Some("ship-v2".into());
    let mut d = Driver::threads_with_priorities(&[t], "- [ ] {ship-v2} Ship v2\n", 46, 24);
    std::fs::write(d.priorities_path(), "- [ ] {ship-v2} Ship v2 by March\n").unwrap();
    d.push(AppEvent::ThreadsChanged);
    down(&mut d, 1);
    enter(&mut d);
    assert!(d
        .screen()
        .contains(&"ship-v2 — Ship v2 by March".to_string()));
}

#[test]
fn groups_stay_by_state_whatever_the_priority() {
    let mut threads = board();
    for t in &mut threads {
        t.priority = Some("ship-v2".into());
    }
    let list = "- [ ] {ship-v2} Ship v2\n";
    assert_eq!(
        Driver::threads_with_priorities(&threads, list, 46, 24).screen(),
        Driver::threads(&board(), 46, 24).screen()
    );
}
