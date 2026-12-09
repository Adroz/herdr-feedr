//! Agent liveness (SPEC §10.4): which sessions herdr has in a pane, which
//! of them are `working`, and when each was last seen working.
//!
//! herdr reports only the current status, so the last-working times are
//! kept here, from the updates this process sees. A process that starts
//! cold knows none of them; the resolver then counts from the thread's
//! newest report.

use super::{Thread, Time};
use crate::feed::AgentRef;
use crate::tui::socket::{AgentInfo, AgentStatus, Herdr};
use std::collections::HashMap;

#[derive(Debug, Clone, Default)]
pub struct Live {
    /// herdr's agents, keyed by `kind:session-id`.
    agents: HashMap<String, AgentInfo>,
    last_working: HashMap<String, Time>,
}

fn key(kind: &str, id: &str) -> String {
    format!("{kind}:{id}")
}

impl Live {
    pub fn from_agents<'a>(agents: impl IntoIterator<Item = &'a AgentInfo>, now: Time) -> Self {
        let mut live = Live::default();
        live.update(agents, now);
        live
    }

    /// Ask herdr for its agents now. `None` when herdr doesn't answer:
    /// liveness is then unknown, not "nothing live".
    pub fn query(herdr: &mut dyn Herdr, now: Time) -> Option<Self> {
        herdr.list_agents().ok().map(|a| Live::from_agents(&a, now))
    }

    /// Replace the agent set with herdr's latest. A session working before
    /// or now was last seen working at `now`.
    pub fn update<'a>(&mut self, agents: impl IntoIterator<Item = &'a AgentInfo>, now: Time) {
        let next: HashMap<String, AgentInfo> = agents
            .into_iter()
            .map(|a| (key(&a.kind, &a.session_id), a.clone()))
            .collect();
        for (k, a) in self.agents.iter().chain(next.iter()) {
            if a.status == AgentStatus::Working {
                self.last_working.insert(k.clone(), now);
            }
        }
        self.agents = next;
    }

    /// The session's agent, when herdr has it in a pane.
    pub fn agent(&self, session: &AgentRef) -> Option<&AgentInfo> {
        self.agents.get(&key(&session.kind, &session.id))
    }

    pub fn working(&self, session: &AgentRef) -> bool {
        self.agent(session)
            .is_some_and(|a| a.status == AgentStatus::Working)
    }

    pub fn last_working(&self, session: &AgentRef) -> Option<Time> {
        self.last_working
            .get(&key(&session.kind, &session.id))
            .copied()
    }

    /// Every agent herdr has, in pane-id order.
    pub fn agents(&self) -> Vec<&AgentInfo> {
        let mut v: Vec<&AgentInfo> = self.agents.values().collect();
        v.sort_by(|a, b| a.pane_id.cmp(&b.pane_id));
        v
    }
}

/// A thread's attached sessions, newest attached first.
pub fn sessions(t: &Thread) -> Vec<AgentRef> {
    let mut v: Vec<(usize, &super::Attached)> = t
        .evidence
        .iter()
        .enumerate()
        .filter(|(_, a)| matches!(a.evidence, super::Evidence::Session(_)))
        .collect();
    // Later in the list wins a tie: it was attached after.
    v.sort_by(|(i, a), (j, b)| b.attached_at.cmp(&a.attached_at).then(j.cmp(i)));
    v.into_iter()
        .filter_map(|(_, a)| match &a.evidence {
            super::Evidence::Session(r) => Some(r.clone()),
            _ => None,
        })
        .collect()
}
