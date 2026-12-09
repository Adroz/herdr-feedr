//! Thread tokens on agent panes (SPEC §10.4): each pane herdr has an agent
//! in gets its thread's id and shown state as display-only metadata
//! (`pane.report_metadata`), so herdr's own agent list can show and group
//! by thread.

use super::live::{self, Live};
use super::{ClaimedState, Thread, Time};
use crate::tui::socket::Herdr;
use anyhow::Result;

/// The metadata source feedr reports as.
pub const SOURCE: &str = "herdr-feedr";
/// herdr's longest token lifetime: 24 h.
pub const TTL_MS: u64 = 86_400_000;
/// How often a long-running pane reports every token again, well inside
/// [`TTL_MS`].
pub const REFRESH: chrono::Duration = chrono::Duration::hours(6);
/// herdr caps a token value at 80 characters.
const MAX_VALUE: usize = 80;

pub type Tokens = Vec<(String, String)>;

/// One pane's tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneTokens {
    pub pane_id: String,
    pub tokens: Tokens,
}

/// The tokens for every pane herdr has an agent in whose session a thread
/// holds: `feedr_thread=<id>` and `feedr_state=<shown state>`. A session
/// on more than one thread takes the thread with the newest log entry.
/// In pane-id order.
pub fn plan(threads: &[(&Thread, ClaimedState)], live: &Live) -> Vec<PaneTokens> {
    let mut out = Vec::new();
    for agent in live.agents() {
        let owner = threads
            .iter()
            .filter(|(t, _)| {
                live::sessions(t)
                    .iter()
                    .any(|s| s.kind == agent.kind && s.id == agent.session_id)
            })
            .max_by(|(a, _), (b, _)| last_at(a).cmp(&last_at(b)).then(b.id.cmp(&a.id)));
        if let Some((t, state)) = owner {
            out.push(PaneTokens {
                pane_id: agent.pane_id.clone(),
                tokens: vec![
                    ("feedr_thread".into(), cap(&t.id)),
                    ("feedr_state".into(), state.as_str().into()),
                ],
            });
        }
    }
    out
}

/// Report each pane's tokens. Every pane is tried; the first error is
/// returned.
pub fn push(herdr: &mut dyn Herdr, plan: &[PaneTokens]) -> Result<()> {
    let mut first = None;
    for p in plan {
        if let Err(e) = herdr.report_metadata(&p.pane_id, SOURCE, &p.tokens, TTL_MS) {
            first.get_or_insert(e);
        }
    }
    first.map_or(Ok(()), Err)
}

/// After a CLI write: report tokens for every live thread, best effort.
/// herdr not answering is not an error; the tokens are display-only.
pub fn push_from_cli(store: &super::store::Store, now: Time) {
    let mut herdr = crate::tui::socket::UnixSocketClient::from_env();
    let Some(live) = Live::query(&mut herdr, now) else {
        return;
    };
    let Ok(mut threads) = store.list_live() else {
        return;
    };
    // The shown state includes what facts force; a cache that doesn't
    // read counts as empty here, as the tokens are best effort.
    let facts = super::facts::FactsCache::load(store.dir()).unwrap_or_default();
    if let Ok(all) = store.list_all() {
        super::matching::fill_joined(&mut threads, &all, &facts);
    }
    let ctx = super::resolve::Context {
        now,
        facts: &facts,
        live: Some(live.clone()),
    };
    let shown: Vec<(&Thread, ClaimedState)> = threads
        .iter()
        .map(|t| (t, super::resolve::resolve(t, &ctx).state))
        .collect();
    let _ = push(&mut herdr, &plan(&shown, &live));
}

fn last_at(t: &Thread) -> Option<Time> {
    t.entries().map(|s| s.at).max()
}

fn cap(s: &str) -> String {
    s.chars().take(MAX_VALUE).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::AgentRef;
    use crate::thread::{Author, Entry, Evidence};
    use crate::tui::fake_socket::FakeHerdrSocket;
    use crate::tui::socket::{AgentInfo, AgentStatus, UnixSocketClient};
    use serde_json::json;

    fn at(s: &str) -> Time {
        chrono::DateTime::parse_from_rfc3339(&format!("2026-01-15T{s}:00+00:00")).unwrap()
    }

    fn thread(id: &str, sessions: &[&str], last: &str) -> Thread {
        let mut t = Thread::new(id.into(), id.into(), at("06:00"));
        for s in sessions {
            let r = AgentRef::parse(&format!("claude:{s}")).unwrap();
            t.attach(Evidence::Session(r), at("06:00"), &Author::Me);
        }
        t.push(at(last), &Author::Me, Entry::Note { text: "x".into() });
        t
    }

    fn agent(pane: &str, session: &str) -> AgentInfo {
        AgentInfo {
            pane_id: pane.into(),
            kind: "claude".into(),
            session_id: session.into(),
            status: AgentStatus::Working,
        }
    }

    fn pairs(p: &PaneTokens) -> (String, Vec<String>) {
        (
            p.pane_id.clone(),
            p.tokens.iter().map(|(k, v)| format!("{k}={v}")).collect(),
        )
    }

    #[test]
    fn each_agent_pane_gets_its_threads_id_and_state() {
        let retry = thread("add-retry", &["a"], "07:00");
        let docs = thread("docs", &["b"], "07:00");
        let live = Live::from_agents(
            &[
                agent("w1:p7", "a"),
                agent("w1:p8", "b"),
                agent("w1:p9", "z"),
            ],
            at("09:00"),
        );
        let got: Vec<_> = plan(
            &[
                (&retry, ClaimedState::AgentWorking),
                (&docs, ClaimedState::ReadyToClose),
            ],
            &live,
        )
        .iter()
        .map(pairs)
        .collect();
        assert_eq!(
            got,
            [
                (
                    "w1:p7".to_string(),
                    vec![
                        "feedr_thread=add-retry".to_string(),
                        "feedr_state=agent-working".to_string()
                    ]
                ),
                (
                    "w1:p8".to_string(),
                    vec![
                        "feedr_thread=docs".to_string(),
                        "feedr_state=ready-to-close".to_string()
                    ]
                ),
            ],
            "an agent no thread holds gets no tokens"
        );
    }

    #[test]
    fn a_session_on_two_threads_takes_the_most_recently_active() {
        let older = thread("older", &["a"], "07:00");
        let newer = thread("newer", &["a"], "08:00");
        let live = Live::from_agents(&[agent("w1:p7", "a")], at("09:00"));
        let p = plan(
            &[
                (&older, ClaimedState::AgentWorking),
                (&newer, ClaimedState::WaitingOnMe),
            ],
            &live,
        );
        assert_eq!(pairs(&p[0]).1[0], "feedr_thread=newer");
    }

    #[test]
    fn push_reports_each_pane_through_the_socket_with_the_24_h_ttl() {
        let fake = FakeHerdrSocket::start();
        fake.reply("pane.report_metadata", json!({"type": "ok"}));
        let mut c = UnixSocketClient {
            socket_path: fake.path().to_path_buf(),
        };
        let retry = thread("add-retry", &["a"], "07:00");
        let live = Live::from_agents(&[agent("w1:p7", "a")], at("09:00"));
        push(
            &mut c,
            &plan(&[(&retry, ClaimedState::AgentWorking)], &live),
        )
        .unwrap();
        let reqs = fake.requests_for("pane.report_metadata");
        assert_eq!(reqs.len(), 1);
        assert_eq!(
            reqs[0]["params"],
            json!({"pane_id": "w1:p7", "source": "herdr-feedr", "ttl_ms": 86_400_000u64,
                   "tokens": {"feedr_thread": "add-retry", "feedr_state": "agent-working"}})
        );
    }

    #[test]
    fn push_tries_every_pane_and_returns_the_first_error() {
        let fake = FakeHerdrSocket::start(); // unscripted: every call fails
        let mut c = UnixSocketClient {
            socket_path: fake.path().to_path_buf(),
        };
        let t = thread("t", &["a", "b"], "07:00");
        let live = Live::from_agents(&[agent("w1:p7", "a"), agent("w1:p8", "b")], at("09:00"));
        assert!(push(&mut c, &plan(&[(&t, ClaimedState::AgentWorking)], &live)).is_err());
        assert_eq!(fake.requests_for("pane.report_metadata").len(), 2);
    }
}
