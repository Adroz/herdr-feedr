# herdr-feedr

A markdown-backed to-do feed shown as a sidebar in herdr, shared between a human and the agents that pull work from it.

## Language

**Today**:
The human's current focus: at most three uncompleted items, flagged in the feed and shown together at the top of the sidebar. Leaves no trace once an item is done.
_Avoid_: Priority (that is a thread's goal link), starred, pinned, focus list

**Thread**:
One piece of the human's work with one goal, such as a fix, its PR, its ticket and its deploy. It owns its evidence and keeps a log of reports and notes. Its id is a short slug of the goal, fixed when it starts.
_Avoid_: Task, job, workstream, item (an item is a line in the feed)

**Evidence**:
A thing a thread owns that facts can be pulled for: a PR, a ticket-board card, a deploy build or an agent session. Each PR, card and deploy has one owner thread; a session can be evidence on many.
_Avoid_: Link, artifact, attachment

**Unclaimed evidence**:
Evidence that no thread owns, such as a PR opened outside any thread.

**Report**:
A log entry in which an agent states a thread's claimed state, who it waits on, its progress and its next move, with any evidence it attaches. Stamped with the time and the session that wrote it. The newest report sets the claimed state.
_Avoid_: Status update, check-in

**Note**:
A one-line log entry that changes no state, for a thread with no live agent.

**Claimed state**:
The state the newest report gives: waiting on me, waiting on others, agent working, ready to close, parked or done. The shown state can differ when facts force it.

**Waiting on me**:
The thread needs the human. Facts that need the human (red CI, changes requested, a merge conflict, a ticket comment for them) force this state whatever the report says.

**Waiting on others**:
The thread waits on someone else, such as a reviewer or CI, named in its report.

**Agent working**:
An agent session attached to the thread is doing its work now.

**Ready to close**:
The agent says the goal is met. The thread becomes done only after the done gate passes and the human confirms.

**Confirm**:
The human's word that a ready-to-close thread may finish. It counts only when given through a channel no agent can write: the threads pane, or a terminal outside the agent's pane. An agent never confirms its own thread.
_Avoid_: Approve, sign off

**Parked**:
Work ended on purpose before its goal was met, with a reason. Final, like done; the log is kept.

**Done**:
A thread whose gate passed and whose finish the human confirmed. Final.

**Stale**:
A flag on a thread whose report the facts disagree with, such as "agent working" with no live session. It never changes the state.

**Facts**:
What the puller last fetched about a thread's evidence, such as a PR's CI result or review decision. Kept in a cache apart from the threads; agents never write facts.
_Avoid_: Status (that is a report's word)

**Puller**:
The background loop that fetches facts from GitHub, CI and the ticket board into the facts cache.

**Unverified**:
A thread with no evidence facts can check (no PR, ticket or deploy), so nothing checks its reports.

**Gate**:
The checks a ready-to-close thread passes before it can be done: a fresh-eyes review and a verify run, in fresh sessions.

**First goal**:
The goal a thread started with. When the goal is changed later, the card shows the first goal under the current one, and the row reads `goal changed` until the human opens the card.

**Priority**:
An optional slug linking a thread to one goal in the human's priorities list. Separate from a thread's tags.
_Avoid_: Today (the feed's focus flag)

**Archived**:
A done or parked thread moved out of the view. It keeps its log and its evidence, and is no longer pulled.

**Herdr app**:
The herdr that feedr runs inside: its own window, where feedr is a mod. Its terminals run in herdr-core.
_Avoid_: Host, standalone app, desktop herdr, herdr-core (that is what runs the app's terminals)

**Terminal herdr**:
The herdr that runs in a terminal, where feedr is a plugin. feedr leaves it at the cutover.
_Avoid_: TUI herdr, old herdr, classic herdr

**Mod**:
The part of feedr that the Herdr app runs to draw the sidebar. It shows what feedr gives it and sends each change back to feedr; it holds no rules of its own.
_Avoid_: Plugin (that is terminal herdr's word), extension, panel

**Cutover**:
The one move of the human's daily work from terminal herdr to the Herdr app. Until it, feedr on terminal herdr keeps working; after it, the terminal-only parts of feedr are removed.
_Avoid_: Migration, switch-over

**Probe**:
A command from the human's config that feedr runs on a timer to learn the state of something outside feedr, such as a remote dev box. Shown as a row at the bottom of the sidebar. "Probe state" is a plain phrase, not a term.
_Avoid_: Status (a report's word, and an agent's), check (the gate's word)

**Probe action**:
A command from the config that changes the probed thing, such as starting it. One runs at a time, across every sidebar.
_Avoid_: Command, verb

**Destroying action**:
A probe action that is asked first, because it destroys the probed thing, such as giving it back to a pool.
