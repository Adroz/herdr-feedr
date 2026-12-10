//! Go to a thread's session (SPEC §10.4): `feedr thread goto <id>` and the
//! threads pane's `g` key share this one function.

use super::live::Live;
use super::Thread;
use crate::feed::AgentRef;
use crate::tui::socket::Herdr;
use anyhow::{bail, Result};

/// What `goto` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Went {
    /// The session is live in a pane, and herdr now shows that pane.
    Focused { session: AgentRef, pane_id: String },
    /// No attached session is live: the newest one was resumed in a new
    /// tab, as the feed sidebar's @agent click does.
    Resumed { session: AgentRef },
}

impl std::fmt::Display for Went {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Went::Focused { session, pane_id } => write!(f, "focused {session} in {pane_id}"),
            Went::Resumed { session } => write!(f, "resumed {session} in a new tab"),
        }
    }
}

/// Focus the pane of the newest attached session herdr has live, or resume
/// the newest attached session in a new tab. "Newest" is by attach time.
/// `live` is `None` when herdr's agent list couldn't be read: a live
/// session then looks gone, and resuming it would run it twice, so goto
/// resumes nothing.
pub fn goto(t: &Thread, live: Option<&Live>, herdr: &mut dyn Herdr) -> Result<Went> {
    let sessions = t.sessions();
    let Some(live) = live else {
        match sessions.first() {
            None => bail!("thread {} has no session to go to", t.id),
            Some(s) => bail!(
                "herdr's agent list is unavailable, so feedr can't tell whether {s} \
                 is live; it resumes nothing. If it isn't live, resume manually: {}",
                crate::tui::socket::resume_hint(s)
            ),
        }
    };
    if let Some((session, pane_id)) = sessions
        .iter()
        .find_map(|s| live.agent(s).map(|a| (s.clone(), a.pane_id.clone())))
    {
        herdr.focus_agent(&pane_id)?;
        return Ok(Went::Focused { session, pane_id });
    }
    let Some(session) = sessions.into_iter().next() else {
        bail!("thread {} has no session to go to", t.id);
    };
    herdr
        .open_resume_tab(&session.kind, &session.id)
        .map_err(|e| {
            anyhow::anyhow!(
                "{e} — resume manually: {}",
                crate::tui::socket::resume_hint(&session)
            )
        })?;
    Ok(Went::Resumed { session })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread::test_support::at;
    use crate::thread::{Author, Evidence};
    use crate::tui::fake_socket::FakeHerdrSocket;
    use crate::tui::socket::{Herdr, UnixSocketClient};
    use serde_json::json;

    /// A thread with `claude:old` attached at 07:00 and `claude:new` at 08:00.
    fn thread() -> Thread {
        let mut t = Thread::new("add-retry".into(), "Add retry".into(), at("06:00"));
        for (id, when) in [("old", "07:00"), ("new", "08:00")] {
            let s = AgentRef::parse(&format!("claude:{id}")).unwrap();
            t.attach(Evidence::Session(s), at(when), &Author::Me);
        }
        t
    }

    fn client(fake: &FakeHerdrSocket) -> UnixSocketClient {
        UnixSocketClient {
            socket_path: fake.path().to_path_buf(),
        }
    }

    fn agent(pane: &str, session: &str) -> serde_json::Value {
        json!({"pane_id": pane, "agent": "claude", "agent_status": "idle",
               "agent_session": {"value": session}})
    }

    /// herdr's agents, read through the socket client as `goto` callers do.
    fn live(c: &mut UnixSocketClient) -> Live {
        Live::query(c, at("09:00")).expect("fake herdr answers")
    }

    #[test]
    fn goto_focuses_the_newest_live_session() {
        let fake = FakeHerdrSocket::start();
        fake.reply(
            "agent.list",
            json!({"agents": [agent("w1:p3", "old"), agent("w1:p7", "new")]}),
        );
        fake.reply("agent.focus", json!({"type": "ok"}));
        let mut c = client(&fake);
        let l = live(&mut c);
        let went = goto(&thread(), Some(&l), &mut c).unwrap();
        assert_eq!(went.to_string(), "focused claude:new in w1:p7");
        let focus = fake.requests_for("agent.focus");
        assert_eq!(focus.len(), 1);
        assert_eq!(focus[0]["params"], json!({"target": "w1:p7"}));
        assert!(fake.requests_for("tab.create").is_empty());
    }

    #[test]
    fn goto_skips_a_newer_session_that_is_gone() {
        let fake = FakeHerdrSocket::start();
        fake.reply("agent.list", json!({"agents": [agent("w1:p3", "old")]}));
        fake.reply("agent.focus", json!({"type": "ok"}));
        let mut c = client(&fake);
        let l = live(&mut c);
        let went = goto(&thread(), Some(&l), &mut c).unwrap();
        assert_eq!(went.to_string(), "focused claude:old in w1:p3");
    }

    #[test]
    fn goto_resumes_the_newest_session_in_a_new_tab_when_none_is_live() {
        let fake = FakeHerdrSocket::start();
        fake.reply("agent.list", json!({"agents": []}));
        fake.reply(
            "tab.create",
            json!({"tab": {"tab_id": "w1:t9"}, "pane_id": "w1:p9"}),
        );
        fake.reply("agent.start", json!({"type": "ok"}));
        let mut c = client(&fake);
        let l = live(&mut c);
        let went = goto(&thread(), Some(&l), &mut c).unwrap();
        assert_eq!(went.to_string(), "resumed claude:new in a new tab");
        let start = fake.requests_for("agent.start");
        assert_eq!(start[0]["params"]["pane_id"], "w1:p9");
        assert_eq!(start[0]["params"]["args"], json!(["--resume", "new"]));
        assert!(fake.requests_for("agent.focus").is_empty());
    }

    #[test]
    fn goto_without_herdrs_agent_list_resumes_nothing() {
        let fake = FakeHerdrSocket::start();
        fake.reply(
            "tab.create",
            json!({"tab": {"tab_id": "w1:t9"}, "pane_id": "w1:p9"}),
        );
        let mut c = client(&fake);
        let e = goto(&thread(), None, &mut c).unwrap_err();
        assert!(
            e.to_string().contains("herdr's agent list is unavailable"),
            "{e}"
        );
        assert!(
            e.to_string()
                .contains("resume manually: claude --resume new"),
            "{e}"
        );
        assert!(fake.requests_for("tab.create").is_empty());
    }

    #[test]
    fn goto_without_sessions_or_herdr_says_why() {
        let fake = FakeHerdrSocket::start();
        let mut c = client(&fake);
        let mut t = thread();
        t.evidence.clear();
        let e = goto(&t, None, &mut c).unwrap_err();
        assert_eq!(e.to_string(), "thread add-retry has no session to go to");

        // herdr refuses the resume: the error carries the manual command.
        let e = goto(&thread(), Some(&Live::default()), &mut c).unwrap_err();
        assert!(
            e.to_string()
                .contains("resume manually: claude --resume new"),
            "{e}"
        );
        assert!(c.list_agents().is_err(), "unscripted agent.list fails");
    }
}
