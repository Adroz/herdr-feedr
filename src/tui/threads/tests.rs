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
fn the_top_line_holds_only_the_facts_age() {
    // No counts: the group headers carry them.
    let d = Driver::threads(&board(), 46, 24);
    assert_eq!(d.screen()[0], "no facts yet");
    let mut d = Driver::threads(&[bump_with_pr()], 46, 12);
    d.write_facts(&red_and_conflicted());
    d.push(AppEvent::FactsChanged);
    assert_eq!(d.screen()[0], "facts 3m");
    assert_eq!(d.cell_fg(0, 0), crate::tui::theme::OVERLAY1);
}

#[test]
fn an_empty_store_says_so() {
    let d = Driver::threads(&[], 30, 6);
    assert_eq!(d.screen()[..3], ["no facts yet", "", "No open threads."]);
}

#[test]
fn a_row_is_a_striped_title_then_a_reason_and_age() {
    let d = Driver::threads(&board(), 24, 24);
    let screen = d.screen();
    let at = screen
        .iter()
        .position(|l| l.starts_with("▌Add retry"))
        .unwrap();
    assert_eq!(screen[at], "▌Add retry to the upload");
    assert_eq!(screen[at + 1], "▌client");
    assert_eq!(screen[at + 2], "▌unverified · you: r… 2d");
    assert_eq!(d.cell_fg(0, at as u16), crate::tui::theme::RED, "stripe");
    let bump = screen.iter().position(|l| l.starts_with("▌Bump")).unwrap();
    assert_eq!(screen[bump + 1], "▌dependency");
    assert_eq!(screen[bump + 2], "▌unverified · review… 1h");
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
    for c in ['a', 'd', 'p', 's', 'R'] {
        d.key(KeyCode::Char(c), KeyModifiers::NONE);
        assert_eq!(d.screen(), list, "{c} on the list");
    }
    enter(&mut d);
    let card = d.screen();
    for c in ['a', 'd', 'p', 's', 'R'] {
        d.key(KeyCode::Char(c), KeyModifiers::NONE);
        assert_eq!(d.screen(), card, "{c} on the card");
    }
    assert!(d.herdr_calls().is_empty(), "{:?}", d.herdr_calls());
    assert!(d.thread_runs().is_empty(), "{:?}", d.thread_runs());
    for hint in ["attach", "dismiss"] {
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
    assert_eq!(screen[2], "▾ Needs you 3");
    assert_eq!(screen[4], "▌unverified                                now");
    assert_eq!(screen[3], "▌Brand new thread", "newest report first");
    // Still on "Rename config keys", now one row further down.
    enter(&mut d);
    assert!(d.screen().contains(&"Rename config keys".to_string()));
    assert!(renamed < screen.iter().position(|l| l.contains("Rename")).unwrap());
}

#[test]
fn a_card_closes_when_its_thread_is_finished_elsewhere() {
    let mut d = Driver::threads(&board(), 46, 24);
    down(&mut d, 2); // "Add retry", below the newer "Rename config keys"
    enter(&mut d);
    assert!(d
        .screen()
        .contains(&"Add retry to the upload client".to_string()));
    let mut done = board().remove(0);
    report(&mut done, ClaimedState::Done, 0, |_| {});
    d.write_thread(&done);
    d.push(AppEvent::ThreadsChanged);
    assert_eq!(d.screen()[2], "▾ Needs you 1", "back on the list");
}

#[test]
fn the_cursor_scrolls_the_list_to_keep_the_row_in_view() {
    let d0 = Driver::threads(&board(), 46, 8);
    assert_eq!(d0.screen()[0], "no facts yet");
    let mut d = Driver::threads(&board(), 46, 8);
    down(&mut d, 4); // Ready to close header, then "Docs: install guide"
    let screen = d.screen();
    assert!(
        screen.iter().any(|l| l == "▌Docs: install guide"),
        "{screen:#?}"
    );
    let at = screen
        .iter()
        .position(|l| l == "▌Docs: install guide")
        .unwrap();
    assert_eq!(
        screen[at + 1],
        "▌unverified                                 1h"
    );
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

// --- Facts (SPEC §10.3) ----------------------------------------------------

use crate::thread::facts::{CiStatus, Fact, FactEntry, FactsCache, PrState, ReviewDecision};

/// A cache holding `facts` for `ev`, pulled `mins` ago.
fn facts(entries: &[(&str, Vec<Fact>)], mins: i64) -> FactsCache {
    let mut c = FactsCache::default();
    let list = entries
        .iter()
        .map(|(ev, facts)| {
            let ev: Evidence = ev.parse().unwrap();
            let url = match &ev {
                Evidence::Pr { repo, number } => {
                    Some(format!("https://github.com/{repo}/pull/{number}"))
                }
                _ => None,
            };
            (
                ev,
                FactEntry {
                    source: "github".into(),
                    fetched_at: ago(mins),
                    url,
                    title: None,
                    updated_at: None,
                    facts: facts.clone(),
                },
            )
        })
        .collect();
    c.replace_source("github", list, ago(mins));
    c
}

fn open_pr(draft: bool) -> Fact {
    Fact::Pr {
        state: PrState::Open,
        draft,
    }
}

/// "Bump the parser dependency" says waiting on others, with PR #18.
fn bump_with_pr() -> Thread {
    let mut t = thread(
        "bump-parser",
        "Bump the parser dependency",
        ClaimedState::WaitingOnOthers,
        90,
    );
    waiting_on(&mut t, "reviewer");
    t.attach("pr:acme/widgets#18".parse().unwrap(), ago(90), &agent());
    t
}

fn red_and_conflicted() -> FactsCache {
    facts(
        &[(
            "pr:acme/widgets#18",
            vec![
                open_pr(false),
                Fact::Ci {
                    status: CiStatus::Red,
                },
                Fact::Review {
                    decision: None,
                    requested: vec!["@octo-reviewer".into()],
                },
                Fact::Merge { conflicted: true },
            ],
        )],
        3,
    )
}

#[test]
fn facts_that_need_me_force_the_thread_into_needs_you_with_the_reason() {
    let mut d = Driver::threads(&[bump_with_pr()], 46, 12);
    assert!(d.screen().contains(&"▾ Waiting on others 1".to_string()));
    d.write_facts(&red_and_conflicted());
    d.push(AppEvent::FactsChanged);
    let screen = d.screen();
    assert_eq!(screen[0], "facts 3m");
    assert_eq!(screen[2], "▾ Needs you 1");
    assert_eq!(screen[3], "▌Bump the parser dependency");
    assert_eq!(screen[4], "▌CI red · conflicted                        1h");
    assert_eq!(d.cell_fg(0, 3), crate::tui::theme::RED);
}

#[test]
fn the_card_lists_facts_one_per_line_with_their_age() {
    let mut d = Driver::threads(&[bump_with_pr()], 46, 30);
    d.write_facts(&red_and_conflicted());
    d.push(AppEvent::FactsChanged);
    down(&mut d, 1);
    enter(&mut d);
    insta::assert_snapshot!("threads_card_facts_46", d.screen().join("\n"));
    let screen = d.screen();
    assert!(
        !screen.contains(&"→ reviewer".to_string()),
        "facts force needs you, so the old waiting-on line goes: {screen:#?}"
    );
    assert_eq!(screen[4], "CI red · conflicted");
    let at = screen.iter().position(|l| l == "Facts · 3m old").unwrap();
    assert_eq!(
        screen[at + 1..at + 5],
        [
            "· PR #18 open",
            "✗ CI red",
            "· review asked of @octo-reviewer",
            "✗ conflicted",
        ]
    );
    assert_eq!(d.cell_fg(0, at as u16 + 2), crate::tui::theme::RED);
}

#[test]
fn a_thread_the_facts_cannot_check_reads_unverified_before_any_pull() {
    let docs = thread(
        "docs-install-guide",
        "Docs: install guide",
        ClaimedState::WaitingOnOthers,
        120,
    );
    let d = Driver::threads(&[docs, bump_with_pr()], 46, 30);
    let screen = d.screen();
    let at = screen
        .iter()
        .position(|l| l == "▌Docs: install guide")
        .unwrap();
    assert_eq!(
        screen[at + 1],
        "▌unverified                                 2h"
    );
}

#[test]
fn a_thread_the_facts_cannot_check_reads_unverified_once_there_are_facts() {
    let docs = thread(
        "docs-install-guide",
        "Docs: install guide",
        ClaimedState::WaitingOnOthers,
        120,
    );
    let mut d = Driver::threads(&[docs, bump_with_pr()], 46, 30);
    d.write_facts(&facts(&[("pr:acme/widgets#18", vec![open_pr(false)])], 1));
    d.push(AppEvent::FactsChanged);
    let screen = d.screen();
    let at = screen
        .iter()
        .position(|l| l == "▌Docs: install guide")
        .unwrap();
    assert_eq!(
        screen[at + 1],
        "▌unverified                                 2h"
    );
    let bump = screen.iter().position(|l| l.starts_with("▌Bump")).unwrap();
    assert_eq!(
        screen[bump + 1],
        "▌reviewer                                   1h"
    );

    // The card says so under Facts.
    down(&mut d, 2);
    enter(&mut d);
    let card = d.screen();
    assert!(
        card.contains(&"Docs: install guide".to_string()),
        "{card:#?}"
    );
    let f = card.iter().position(|l| l == "Facts").unwrap();
    assert_eq!(card[f + 1], "· unverified: no evidence");
}

#[test]
fn a_stale_report_turns_the_reason_yellow_and_keeps_the_state() {
    let mut t = thread(
        "add-retry",
        "Add retry to the upload client",
        ClaimedState::ReadyToClose,
        30,
    );
    t.attach("pr:acme/widgets#12".parse().unwrap(), ago(30), &agent());
    let mut d = Driver::threads(&[t], 46, 12);
    d.write_facts(&facts(
        &[(
            "pr:acme/widgets#12",
            vec![
                open_pr(false),
                Fact::Review {
                    decision: Some(ReviewDecision::Approved),
                    requested: vec![],
                },
            ],
        )],
        1,
    ));
    d.push(AppEvent::FactsChanged);
    let screen = d.screen();
    assert_eq!(screen[2], "▾ Ready to close 1");
    assert_eq!(screen[4], "▌says ready, PR #12 still open             30m");
    assert_eq!(d.cell_fg(1, 4), crate::tui::theme::YELLOW);
}

#[test]
fn forced_reasons_win_over_a_stale_flag_on_the_row_and_the_card_keeps_both() {
    let mut t = thread(
        "add-retry",
        "Add retry to the upload client",
        ClaimedState::ReadyToClose,
        30,
    );
    t.attach("pr:acme/widgets#12".parse().unwrap(), ago(30), &agent());
    let mut d = Driver::threads(&[t], 46, 30);
    d.write_facts(&facts(
        &[(
            "pr:acme/widgets#12",
            vec![
                open_pr(false),
                Fact::Ci {
                    status: CiStatus::Red,
                },
                Fact::Merge { conflicted: true },
            ],
        )],
        1,
    ));
    d.push(AppEvent::FactsChanged);
    let screen = d.screen();
    assert_eq!(screen[2], "▾ Needs you 1");
    assert_eq!(screen[4], "▌CI red · conflicted                       30m");
    assert_ne!(
        d.cell_fg(1, 4),
        crate::tui::theme::YELLOW,
        "not a stale warning"
    );
    down(&mut d, 1);
    enter(&mut d);
    let card = d.screen();
    let stale = card
        .iter()
        .position(|l| l == "⚠ says ready, PR #12 still open")
        .unwrap_or_else(|| panic!("{card:#?}"));
    assert_eq!(d.cell_fg(0, stale as u16), crate::tui::theme::YELLOW);
}

#[test]
fn r_re_pulls_the_thread_and_o_opens_its_pr() {
    let mut d = Driver::threads(&[bump_with_pr()], 46, 24);
    // On the group header, neither key has a thread to act on.
    d.key(KeyCode::Char('r'), KeyModifiers::NONE);
    d.key(KeyCode::Char('o'), KeyModifiers::NONE);
    assert!(d.thread_runs().is_empty());

    down(&mut d, 1);
    d.key(KeyCode::Char('r'), KeyModifiers::NONE);
    d.key(KeyCode::Char('o'), KeyModifiers::NONE);
    enter(&mut d);
    d.key(KeyCode::Char('r'), KeyModifiers::NONE);
    assert_eq!(
        d.thread_runs(),
        [
            "feedr thread pull bump-parser",
            "open https://github.com/acme/widgets/pull/18",
            "feedr thread pull bump-parser",
        ]
    );
    assert!(
        d.screen()
            .iter()
            .any(|l| l.contains("r re-pull · o open PR")),
        "{:#?}",
        d.screen()
    );
    assert!(d.herdr_calls().is_empty());
}

#[test]
fn o_does_nothing_on_a_thread_without_a_pr() {
    let mut d = Driver::threads(&board(), 46, 24);
    down(&mut d, 1);
    d.key(KeyCode::Char('o'), KeyModifiers::NONE);
    assert!(d.thread_runs().is_empty(), "{:?}", d.thread_runs());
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
        "▌unverified                                 2h",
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
        "▌says working, no live session for 2h       2h"
    );
    assert_eq!(d.cell_fg(1, r as u16 + 1), crate::tui::theme::YELLOW);

    // The session starts working: the flag goes.
    d.push(AppEvent::AgentStatus {
        pane_id: "w1:p7".into(),
        status: AgentStatus::Working,
    });
    assert_eq!(
        d.screen()[r + 1],
        "▌unverified                                 2h"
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
            .any(|l| l.contains("says working, no live session for 16m")),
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

#[test]
fn a_card_only_thread_without_a_ticket_token_reads_unverified_by_its_card() {
    let mut card = thread(
        "board-card",
        "Board card work",
        ClaimedState::WaitingOnOthers,
        120,
    );
    card.attach("ticket:1200".parse().unwrap(), ago(120), &agent());
    let mut d = Driver::threads(&[card, bump_with_pr()], 46, 30);
    let mut c = facts(&[("pr:acme/widgets#18", vec![open_pr(false)])], 1);
    c.source_unverified("tickets", "no token in the keychain".into());
    d.write_facts(&c);
    d.push(AppEvent::FactsChanged);
    let screen = d.screen();
    let at = screen.iter().position(|l| l == "▌Board card work").unwrap();
    assert!(screen[at + 1].starts_with("▌unverified "), "{screen:#?}");

    down(&mut d, 2);
    enter(&mut d);
    let shown = d.screen();
    let f = shown.iter().position(|l| l == "Facts").unwrap();
    assert_eq!(
        shown[f + 1..f + 2],
        ["· ticket:1200 unverified: no token in the key…".to_string()]
    );
}

// --- Unclaimed evidence (SPEC §10.6) ----------------------------------------

use crate::thread::matching::IgnoreList;

/// Facts for "Bump the parser" (#18, owned) and two PRs no thread owns:
/// #30 with `requested` reviewers, and #31 on the branch "rename-keys".
fn with_unclaimed(requested: &[&str]) -> FactsCache {
    let mut c = facts(
        &[
            ("pr:acme/widgets#18", vec![open_pr(false)]),
            (
                "pr:acme/widgets#30",
                vec![
                    open_pr(false),
                    Fact::Review {
                        decision: None,
                        requested: requested.iter().map(|s| s.to_string()).collect(),
                    },
                ],
            ),
            (
                "pr:acme/gadgets#31",
                vec![
                    open_pr(true),
                    Fact::Branch {
                        name: "rename-keys".into(),
                    },
                ],
            ),
        ],
        2,
    );
    for (k, title, mins) in [
        ("pr:acme/widgets#30", "Quick typo fix", 20),
        ("pr:acme/gadgets#31", "Rename gadget keys", 3 * 60),
    ] {
        let e = c.entries.get_mut(k).unwrap();
        e.title = Some(title.into());
        e.updated_at = Some(ago(mins));
    }
    c
}

/// The driver's list with the facts above, the Unclaimed group opened.
fn unclaimed_open(w: u16, h: u16) -> Driver {
    let mut d = Driver::threads(&[bump_with_pr()], w, h);
    d.write_facts(&with_unclaimed(&["@octo-reviewer"]));
    d.push(AppEvent::FactsChanged);
    // Header "Waiting on others", its thread, then the Unclaimed header.
    down(&mut d, 2);
    enter(&mut d);
    d
}

#[test]
fn evidence_no_thread_owns_shows_in_the_unclaimed_group() {
    let mut d = Driver::threads(&[bump_with_pr()], 46, 24);
    d.write_facts(&with_unclaimed(&["@octo-reviewer"]));
    d.push(AppEvent::FactsChanged);
    assert!(
        d.screen().contains(&"▸ Unclaimed evidence 2".to_string()),
        "{:#?}",
        d.screen()
    );
    for w in [20, 46] {
        let d = unclaimed_open(w, 24);
        insta::assert_snapshot!(format!("threads_unclaimed_{w}"), d.screen().join("\n"));
    }
    let d = unclaimed_open(46, 24);
    let screen = d.screen();
    let at = screen
        .iter()
        .position(|l| l == "▾ Unclaimed evidence 2")
        .unwrap();
    assert_eq!(
        screen[at + 1..at + 6],
        [
            "▌Quick typo fix",
            "▌acme/widgets#30                           20m",
            "▌Rename gadget keys",
            "▌acme/gadgets#31                            3h",
            "a attach · d dismiss",
        ]
    );
    assert_eq!(d.cell_fg(0, at as u16 + 1), crate::tui::theme::MAUVE);
}

#[test]
fn a_branch_a_thread_names_takes_the_pr_out_of_unclaimed() {
    let mut t = bump_with_pr();
    t.tags = vec!["branch:rename-keys".into()];
    let mut d = Driver::threads(&[t], 46, 24);
    d.write_facts(&with_unclaimed(&[]));
    d.push(AppEvent::FactsChanged);
    assert!(d.screen().contains(&"▸ Unclaimed evidence 1".to_string()));
}

#[test]
fn a_pr_a_thread_owns_by_its_branch_forces_its_state_and_o_opens_it() {
    let mut t = thread(
        "rename-keys",
        "Rename config keys",
        ClaimedState::WaitingOnOthers,
        30,
    );
    waiting_on(&mut t, "reviewer");
    t.tags = vec!["branch:rename-keys".into()];
    let mut d = Driver::threads(&[t], 46, 24);
    let mut c = with_unclaimed(&[]);
    c.entries
        .get_mut("pr:acme/gadgets#31")
        .unwrap()
        .facts
        .push(Fact::Merge { conflicted: true });
    d.write_facts(&c);
    d.push(AppEvent::FactsChanged);
    let screen = d.screen();
    assert_eq!(screen[2], "▾ Needs you 1", "{screen:#?}");
    assert_eq!(screen[4], "▌conflicted                                30m");
    down(&mut d, 1);
    d.key(KeyCode::Char('o'), KeyModifiers::NONE);
    assert_eq!(
        d.thread_runs(),
        ["open https://github.com/acme/gadgets/pull/31"]
    );
    enter(&mut d);
    assert!(
        d.screen().contains(&"✗ conflicted".to_string()),
        "{:#?}",
        d.screen()
    );
}

#[test]
fn d_dismisses_the_evidence_under_the_cursor() {
    let mut d = unclaimed_open(46, 24);
    down(&mut d, 1);
    d.key(KeyCode::Char('d'), KeyModifiers::NONE);
    assert_eq!(d.thread_runs(), ["feedr thread dismiss pr:acme/widgets#30"]);
}

#[test]
fn a_attaches_the_evidence_to_a_thread_picked_from_a_list() {
    let mut d = unclaimed_open(46, 24);
    let rename = thread(
        "rename-config-keys",
        "Rename config keys",
        ClaimedState::WaitingOnMe,
        30,
    );
    d.write_thread(&rename);
    d.push(AppEvent::ThreadsChanged);
    down(&mut d, 2); // the second unclaimed PR, #31
    d.key(KeyCode::Char('a'), KeyModifiers::NONE);
    insta::assert_snapshot!("threads_attach_picker_46", d.screen().join("\n"));

    // Esc closes the picker and runs nothing.
    d.key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(d.thread_runs().is_empty());
    assert!(d.screen().contains(&"▾ Unclaimed evidence 2".to_string()));

    d.key(KeyCode::Char('a'), KeyModifiers::NONE);
    down(&mut d, 1);
    enter(&mut d);
    assert_eq!(
        d.thread_runs(),
        ["feedr thread attach bump-parser pr:acme/gadgets#31"]
    );
    assert!(
        d.screen().contains(&"▾ Unclaimed evidence 2".to_string()),
        "back on the list"
    );
}

#[test]
fn a_and_d_do_nothing_on_a_thread_or_its_card() {
    let mut d = unclaimed_open(46, 24);
    d.key(KeyCode::Up, KeyModifiers::NONE);
    d.key(KeyCode::Up, KeyModifiers::NONE);
    let list = d.screen();
    for c in ['a', 'd'] {
        d.key(KeyCode::Char(c), KeyModifiers::NONE);
        assert_eq!(d.screen(), list, "{c} on a thread");
    }
    enter(&mut d);
    let card = d.screen();
    for c in ['a', 'd'] {
        d.key(KeyCode::Char(c), KeyModifiers::NONE);
        assert_eq!(d.screen(), card, "{c} on the card");
    }
    assert!(d.thread_runs().is_empty(), "{:?}", d.thread_runs());
}

#[test]
fn dismissed_evidence_comes_back_marked_when_something_new_happens() {
    let mut d = unclaimed_open(46, 24);
    let dir = d.threads_dir();
    let store = crate::thread::store::Store::new(dir.clone());
    let facts = with_unclaimed(&["@octo-reviewer"]);
    let ev: Evidence = "pr:acme/widgets#30".parse().unwrap();
    let mut list = IgnoreList::default();
    list.dismiss(&ev, facts.get(&ev), ago(1), &Author::Me);
    list.save(&store.lock().unwrap(), &dir).unwrap();
    d.push(AppEvent::ThreadsChanged);
    assert!(
        d.screen().contains(&"▾ Unclaimed evidence 1".to_string()),
        "{:#?}",
        d.screen()
    );

    // A new review request brings it back.
    d.write_facts(&with_unclaimed(&["@octo-reviewer", "@octo-lead"]));
    d.push(AppEvent::FactsChanged);
    let screen = d.screen();
    let at = screen
        .iter()
        .position(|l| l == "▾ Unclaimed evidence 2")
        .unwrap();
    assert_eq!(
        screen[at + 2],
        "▌new activity · acme/widgets#30            20m"
    );
}

/// The panel's watch sends `FactsChanged` for the facts cache and
/// `ThreadsChanged` for the priorities list, in either placement (#66, #74).
#[test]
fn the_watch_reports_the_facts_cache_and_the_priorities_list() {
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let threads = dir.path().join("threads");
    let list = dir.path().join("priorities.md");
    std::fs::write(&list, "- [ ] one\n").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let _w = super::watch(&threads, Some(&list), &tx).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    while rx.try_recv().is_ok() {}

    crate::feed::write::write_atomic(&list, "- [ ] two\n").unwrap();
    let ev = rx.recv_timeout(Duration::from_secs(5)).expect("an event");
    assert_eq!(ev, AppEvent::ThreadsChanged);
    std::thread::sleep(Duration::from_millis(300));
    while rx.try_recv().is_ok() {}

    crate::feed::write::write_atomic(&threads.join(crate::thread::facts::FILE), "{}").unwrap();
    let ev = rx.recv_timeout(Duration::from_secs(5)).expect("an event");
    assert_eq!(ev, AppEvent::FactsChanged);
}

// --- Row reasons say only what the group doesn't ---------------------------

#[test]
fn a_row_reason_never_repeats_its_group_state() {
    // Unverified threads keep the word, without the state after it.
    let d = Driver::threads(&board(), 46, 30);
    let screen = d.screen();
    let under = |title: &str| {
        let at = screen
            .iter()
            .position(|l| l.starts_with(&format!("▌{title}")))
            .unwrap_or_else(|| panic!("{title}: {screen:#?}"));
        screen[at + 1].clone()
    };
    assert_eq!(
        under("Rename config keys"),
        "▌unverified                                 6h"
    );
    assert_eq!(
        under("Add retry"),
        "▌unverified · you: rebase and fix CI        2d"
    );
    assert_eq!(
        under("Docs: install guide"),
        "▌unverified                                 1h"
    );

    // A checked thread with nothing to add reads just its age, in every
    // group.
    for state in [
        ClaimedState::WaitingOnMe,
        ClaimedState::WaitingOnOthers,
        ClaimedState::AgentWorking,
        ClaimedState::Parked,
    ] {
        let mut t = thread("bump-parser", "Bump the parser dependency", state, 90);
        t.attach("pr:acme/widgets#18".parse().unwrap(), ago(90), &agent());
        let mut d = Driver::threads(&[t], 46, 12);
        d.write_facts(&facts(&[("pr:acme/widgets#18", vec![open_pr(false)])], 1));
        d.push(AppEvent::FactsChanged);
        if d.screen()[2].starts_with('▸') {
            enter(&mut d);
        }
        assert_eq!(
            d.screen()[4],
            "▌                                           1h",
            "{state:?}: {:#?}",
            d.screen()
        );
    }
}

// --- The goal wraps to two lines --------------------------------------------

/// Two threads needing me, the newer with a goal too long for two lines of
/// a narrow pane.
fn long_goals() -> Vec<Thread> {
    vec![
        thread(
            "zip-import",
            "Teach the importer to accept zipped exports from the old admin tool",
            ClaimedState::WaitingOnMe,
            5,
        ),
        thread(
            "add-retry",
            "Add retry to the upload client",
            ClaimedState::WaitingOnMe,
            60,
        ),
    ]
}

#[test]
fn a_row_title_wraps_to_two_lines_and_ends_with_an_ellipsis() {
    let d = Driver::threads(&long_goals(), 24, 24);
    assert_eq!(
        d.screen()[3..9],
        [
            "▌Teach the importer to",
            "▌accept zipped exports…",
            "▌unverified           5m",
            "▌Add retry to the upload",
            "▌client",
            "▌unverified           1h",
        ]
    );
    assert_eq!(d.cell_fg(0, 4), crate::tui::theme::RED, "stripe on line 2");
}

#[test]
fn the_cursor_reverses_every_title_line_and_scrolls_the_whole_row_into_view() {
    let mut d = Driver::threads(&long_goals(), 24, 6);
    down(&mut d, 1);
    let screen = d.screen();
    let at = screen
        .iter()
        .position(|l| l == "▌Teach the importer to")
        .unwrap();
    for line in [at, at + 1] {
        assert!(
            d.cell_reversed(1, line as u16),
            "line {line} reversed: {screen:#?}"
        );
    }
    assert!(!d.cell_reversed(1, at as u16 + 2), "the reason is not");

    down(&mut d, 1);
    let screen = d.screen();
    assert_eq!(
        screen[3..],
        [
            "▌Add retry to the upload",
            "▌client",
            "▌unverified           1h",
        ],
        "the whole row is on screen: {screen:#?}"
    );
}

// --- The recall card ---------------------------------------------------------

/// "Add retry", which says it waits on me, with every narrative field.
fn add_retry_waiting_on_me(state: ClaimedState) -> Thread {
    let mut t = thread(
        "add-retry",
        "Add retry to the upload client",
        ClaimedState::AgentWorking,
        3 * 60,
    );
    report(&mut t, state, 2 * 60, |e| {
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
    t
}

fn open_first_card(d: &mut Driver) {
    if d.screen()[2].starts_with('▸') {
        enter(d);
    }
    down(d, 1);
    enter(d);
}

#[test]
fn the_card_opens_with_back_and_the_state_then_the_goal_and_ends_with_the_last_report() {
    let mut d = Driver::threads(
        &[add_retry_waiting_on_me(ClaimedState::WaitingOnMe)],
        46,
        24,
    );
    open_first_card(&mut d);
    let card = d.screen();
    assert_eq!(card[0], "← Esc                           Needs you · 2h");
    assert_eq!(d.cell_fg(0, 0), crate::tui::theme::OVERLAY1);
    assert_eq!(d.cell_fg(32, 0), crate::tui::theme::RED);
    assert!(!card.contains(&"add-retry".to_string()), "no id: {card:#?}");
    assert_eq!(card[2..4], ["Goal", "Add retry to the upload client"]);
    // The human acts on it: Waiting on and Next say what to do, not
    // Progress.
    assert!(!card.contains(&"Progress".to_string()), "{card:#?}");
    assert!(card.contains(&"Next".to_string()), "{card:#?}");
    let last = card.iter().position(|l| l == "Last report").unwrap();
    assert_eq!(card[last + 1], "2h ago by claude:0198f3ab");
    assert_eq!(card[last + 2], "", "then the key hints: {card:#?}");
}

#[test]
fn the_card_shows_progress_while_the_thread_is_not_waiting_on_me() {
    let mut d = Driver::threads(
        &[add_retry_waiting_on_me(ClaimedState::AgentWorking)],
        46,
        24,
    );
    open_first_card(&mut d);
    let card = d.screen();
    assert_eq!(card[0], "← Esc                       Agent working · 2h");
    let at = card.iter().position(|l| l == "Progress").unwrap();
    assert_eq!(card[at + 1], "Draft PR open; tests green locally.");
}

#[test]
fn facts_forcing_needs_you_hide_progress_on_the_card() {
    let mut t = bump_with_pr();
    report(&mut t, ClaimedState::WaitingOnOthers, 90, |e| {
        if let Entry::Report { progress, .. } = e {
            *progress = Some("Bumped and tested.".into());
        }
    });
    let mut d = Driver::threads(&[t], 46, 30);
    open_first_card(&mut d);
    assert!(
        d.screen().contains(&"Progress".to_string()),
        "not forced yet"
    );
    d.write_facts(&red_and_conflicted());
    d.push(AppEvent::FactsChanged);
    let card = d.screen();
    assert!(card[0].ends_with("Needs you · 1h"), "{card:#?}");
    assert!(!card.contains(&"Progress".to_string()), "{card:#?}");
}

#[test]
fn a_click_on_back_leaves_the_card_and_the_rest_of_its_row_does_not() {
    let mut d = Driver::threads(
        &[add_retry_waiting_on_me(ClaimedState::WaitingOnMe)],
        46,
        24,
    );
    down(&mut d, 1);
    let list = d.screen();
    enter(&mut d);
    let card = d.screen();
    d.click(20, 0);
    assert_eq!(d.screen(), card, "past the back control");
    d.click(3, 0);
    assert_eq!(d.screen(), list);
}

#[test]
fn the_back_row_stays_on_top_while_a_tall_card_scrolls() {
    let mut d = Driver::threads(&[add_retry_waiting_on_me(ClaimedState::WaitingOnMe)], 20, 8);
    down(&mut d, 1);
    let list = d.screen();
    enter(&mut d);
    for _ in 0..30 {
        d.key(KeyCode::Down, KeyModifiers::NONE);
    }
    let card = d.screen();
    assert!(card[0].starts_with("← Esc"), "{card:#?}");
    assert!(card.last().unwrap().contains("o open PR"), "{card:#?}");
    d.click(0, 0);
    assert_eq!(d.screen(), list);
}

// --- Goal changes (SPEC §10.2) -----------------------------------------------

/// "Add retry", waiting on me, whose goal an agent changed after it started.
fn add_retry_with_goal_changed() -> Thread {
    let mut t = add_retry_waiting_on_me(ClaimedState::WaitingOnMe);
    t.goal = "Add retry and backoff to every network client".into();
    t.push(
        ago(60),
        &agent(),
        Entry::Goal {
            from: "Add retry to the upload client".into(),
            to: t.goal.clone(),
        },
    );
    t
}

#[test]
fn a_changed_goal_reads_goal_changed_on_the_row_until_its_card_opens() {
    let mut d = Driver::threads(&[add_retry_with_goal_changed()], 46, 24);
    let screen = d.screen();
    let at = screen
        .iter()
        .position(|l| l.starts_with("▌Add retry and backoff"))
        .unwrap_or_else(|| panic!("{screen:#?}"));
    assert!(
        screen[at + 1].starts_with("▌goal changed · "),
        "{:?}",
        screen[at + 1]
    );
    down(&mut d, 1);
    enter(&mut d);
    assert_eq!(d.thread_runs(), ["feedr thread seen add-retry"]);
    insta::assert_snapshot!("threads_card_goal_changed_46", d.screen().join("\n"));
    let card = d.screen();
    assert!(
        card.contains(&"first goal: Add retry to the upload client".to_string()),
        "{card:#?}"
    );

    // The seen entry lands in the store; the row drops `goal changed` but
    // the card still shows the first goal.
    d.key(KeyCode::Esc, KeyModifiers::NONE);
    let mut seen = add_retry_with_goal_changed();
    seen.push(ago(0), &Author::Me, Entry::GoalSeen);
    d.write_thread(&seen);
    d.push(AppEvent::ThreadsChanged);
    let screen = d.screen();
    assert!(
        !screen.iter().any(|l| l.contains("goal changed")),
        "{screen:#?}"
    );
    enter(&mut d);
    assert_eq!(d.thread_runs().len(), 1, "a seen change is not sent again");
    assert!(d.screen().iter().any(|l| l.starts_with("first goal:")));
}

#[test]
fn a_goal_never_changed_shows_no_first_goal_and_runs_nothing() {
    let mut d = Driver::threads(
        &[add_retry_waiting_on_me(ClaimedState::WaitingOnMe)],
        46,
        24,
    );
    down(&mut d, 1);
    enter(&mut d);
    assert!(d.thread_runs().is_empty());
    assert!(!d.screen().iter().any(|l| l.starts_with("first goal")));
}
