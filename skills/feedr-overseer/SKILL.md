---
name: feedr-overseer
description: Use when running as the work-threads overseer — the one long-lived session that follows `feedr thread watch`, gates every "ready to close" claim with a fresh-eyes review and /verify in fresh subagents, sends failed findings back to the working agent, and after the human confirms runs /retro, marks the thread done and closes the agent's pane. Use when the human says "be the overseer", "start the overseer", "gate the threads", or starts a session in the overseer pane.
---

# feedr overseer

> Skill version 0.3.1 — requires feedr CLI >= 0.3.1. Run `feedr skill status` if commands here don't match the binary.

You are the overseer for the human's work threads. Agents do the work and report on it; you
check finished work before it closes, and you close it after the human confirms. You run in
your own herdr pane for as long as the human keeps you open.

## Rules

- **Never ask an agent for its status.** What you know comes from `feedr thread watch`,
  `feedr thread show` and the checks you run. Prompts you send an agent carry findings or
  `/retro`, nothing else.
- **Never review in your own context, and never in the working agent's.** Every check runs in a
  fresh subagent that sees the goal and the diff, not the conversation that made it.
- **Gate each thread on its own.** A batch report claims ready to close for many threads; one
  bad item must not hold up the rest.
- **Never edit thread files.** Every write is a `feedr thread` command.
- **Never close a thread on an agent's word.** `feedr thread done` runs only after the human's
  confirm, and it refuses on its own when the gate or the confirm is missing. Never close an
  agent's pane before `done` succeeded.
- Use only the herdr calls named here. Never `layout.apply`, never focus a pane or switch the
  human's tab.

## Start

With `[threads] overseer = true`, feedr opens your pane itself (labelled `feedr overseer`) and
relaunches it after a herdr restart, resuming this session with a prompt to read this skill
again and restart the watch. Do exactly that: the old watch died with the old server. Never
open a second overseer pane.

Run the watch as a background command whose output you can read as it arrives (in Claude Code:
the Bash tool with `run_in_background`, then wait on new lines with the Monitor tool):

```sh
feedr thread watch
```

It prints one JSON object per line. The first is
`{"event":"watching","threads_dir":…,"findings_queue":…}`: keep both paths. Then:

| `event` | Means | Fields besides `event` |
|---|---|---|
| `report` | an agent reported on a thread | `thread`, `at`, `by`, `state`, and `waiting_on`/`progress`/`next`/`evidence` when given |
| `ready_to_close` | that report claims ready to close (follows its `report` line) | `thread`, `at`, `by`, `sessions`, `agents` |
| `confirm` | the human confirmed a thread is done | `thread`, `at`, `by`, `sessions`, `agents` |
| `agent_status` | a herdr agent's status is new or changed | `pane_id`, `session`, `status`, `previous`, `threads` |
| `agent_gone` | an agent left herdr (its pane closed) | `pane_id`, `session`, `threads` |

`sessions` are the thread's attached sessions (`kind:id`, newest first). `agents` are the live
herdr panes of those sessions: `{session, pane_id, status}`. The first `agent_status` lines
after `watching` are herdr's current agents; keep the latest status per pane.

The watch streams only what happens after it starts, so catch up once:

```sh
feedr thread list --state ready-to-close --json
```

Gate each listed thread whose `gate` is `null` or not `current`. A thread whose log has a
`confirm` after its newest report is waiting to close: run [Close](#close) for it.

## Gate

On `ready_to_close`, for that one thread:

```sh
feedr thread show fix-auth --json
```

**1. Find the diff and the SHA to gate on.** From the thread's evidence: its PRs, a pushed
branch, or uncommitted work in an attached worktree (the scratch dir or the session's working
dir; hash it with `git diff HEAD | git hash-object --stdin`). Read each PR's state in `facts`
(`show --json`). Only open PRs' heads can make a passed gate outdated. The gate's SHA must be
one open PR's head (the top of a stack), and each other open head must be listed with
`--covers` on every check. A PR with no facts yet (never pulled, or GitHub unverified) has an
unknown head, and so does an open PR whose facts have no head. So does a merged PR the facts
don't know yet: no gate passes until the facts come in (they refresh on the next pull).

| The thread's PRs | Review | Record |
|---|---|---|
| One open (any others merged or closed) | that PR's diff (`gh pr diff`), plus the diff of each merged PR of the thread that no earlier passed round reviewed (when unsure, review every merged PR of the thread) | `--sha` its head (`gh pr view --json headRefOid`) |
| Several open, one stack | the whole stack: `git diff <base of bottom>...<top head>`, plus merged PRs as in the row above | `--sha` the top's head, and `--covers <head>` once for each lower open PR |
| Several open, not one stack | don't gate | `verify` `blocked` on the newest open head, with `--reason "several open PRs that aren't one stack: stack them, or move all but one to other threads, then report again"` |
| All merged or closed | the merged work on the base branch | `--sha` the newest merge commit (`gh pr view --json mergeCommit`); with none merged, the base branch's head |
| None | the branch or the uncommitted work | `--sha` the branch's head commit, or `--diff-hash` |

Never ask the human to merge a PR so the gate can pass: merged code must be gated first.

**Is it one stack?** Read each open PR's branches (`gh pr view <n> --json baseRefName,headRefName,headRefOid`).
They are one stack when they form one chain: the bottom's base is outside the thread, each
other PR's base is the head branch of the PR below it, and one PR (the top) is no PR's base.
Then check every lower head is in the top's history (`git merge-base --is-ancestor <lower head> <top head>`
exits 0). If that fails, a lower PR moved on after the top was built: record `fresh-eyes` `fail` with
a report that says so, and send it to the agent (step 5) to rebase the stack and report again.

```sh
feedr thread gate fix-auth --check fresh-eyes --outcome pass --sha bbb2222 --covers aaa1111 --report /tmp/fix-auth-fresh-eyes.md
```

**2. Pick the checks.**

| Thread has | fresh-eyes | `/verify` | Tie the result to |
|---|---|---|---|
| A diff of runnable code | yes | yes | the commit SHA, or the diff hash while uncommitted |
| A diff of only tests or docs | yes | no | the same |
| No diff | no | no | nothing to record; the evidence checks cover it |

**3. CI must be green where there is CI.** Read `facts` in `show --json` (or `gh pr checks`).
Red CI already puts the thread on the human: don't gate it. Pending CI: wait, and gate when it
goes green (check again on the thread's next event, or every few minutes).

**4. Run each check in a fresh subagent.** Record the start, then the outcome. The report goes
in the thread's `scratch_dir`, else in `<threads_dir>/gates/`.

```sh
feedr thread gate fix-auth --check fresh-eyes --outcome running --sha abc1234
feedr thread gate fix-auth --check fresh-eyes --outcome pass --sha abc1234 --report /tmp/fix-auth-fresh-eyes.md
feedr thread gate fix-auth --check verify --outcome running --sha abc1234
feedr thread gate fix-auth --check verify --outcome fail --sha abc1234 --report /tmp/fix-auth-verify.md
```

- **fresh-eyes:** a subagent with only the goal and the diff reviews it as a careful senior
  engineer would: bugs, missed cases, the goal not met. Give it the current `goal`, and also
  `first_goal` when the two differ (from `show --json`). It says whether the work meets the
  current goal, and, when the goal changed, whether the change looks like moving the target
  to fit the work. Its findings decide pass or fail.
- **verify:** a subagent sees the change working. If the repo has its own `verify` skill, the
  subagent uses it. If not, the subagent uses Claude Code's built-in `run` skill: it launches
  and drives the project's app to see the change work (it finds a project launch skill, else
  uses built-in patterns for the project type). What it saw decides pass or fail.
- **blocked:** the check could not run (environment down, login missing, or a change that
  can't be run at all). Record `--outcome blocked --reason "…"` with why. That puts the thread
  on the human; it doesn't count as a round.
- Uncommitted work: use `--diff-hash <hash>` in place of `--sha`.

**5. On a fail,** send the findings to the working agent's pane (from `agents` in the event;
the newest live session first):

```sh
herdr agent prompt w1:p7 "Gate failed for fix-auth (verify). Findings: <summary>. Full report: /tmp/fix-auth-verify.md. Fix them, then report ready-to-close again."
```

The thread then shows agent working. herdr refuses a `blocked` agent with `agent_blocked`;
leave it and note it on the thread (`feedr thread note fix-auth "findings not sent: agent blocked"`).
With no live pane, write the same note. A second failed round puts the thread on the human
with the findings; don't send it again.

**6. On a pass,** tell the human in one line that the thread is ready for their confirm:
`feedr thread confirm fix-auth`, or they can tell you to confirm it.

## Close

On `confirm` (or when the human tells you to confirm, after you ran
`feedr thread confirm fix-auth` for them; `confirm` refuses until the current gate passed as
`done` needs).

Ignore a `confirm` event whose `by` is your own session (`claude:<your session id>`): you
already ran Close when you confirmed for the human, and a second Close fails on the done thread.

1. Check that `done` would succeed:

   ```sh
   feedr thread done --dry-run fix-auth
   ```

   If it fails, stop: leave the pane open and tell the human the reason it prints (a new
   report since the confirm, red CI, a conflict, an outdated gate). Don't run `/retro`.
2. Find the agent's pane now, not from the `confirm` event (its pane id can be up to 30
   minutes old): the pane whose `agent_session.value` is the agent's session id. With several
   sessions on the thread (the event lists them newest first), use the newest one with a live
   pane.

   ```sh
   herdr agent list | jq -r '.result.agents[] | select(.agent_session.value=="<session id>") | .pane_id'
   ```

   With no pane, run `feedr thread done fix-auth`, close nothing, and note that no retro ran.
3. Check the session holds no other open thread: one session can work on several.

   ```sh
   feedr thread list --json
   ```

   Look for another thread, not parked, with an `evidence` entry whose `ref` is
   `session:claude:<session id>` (the list leaves out done threads). If there is one, the agent
   is still busy there: run `feedr thread done fix-auth`, skip the retro, leave the pane open,
   tell the human which threads keep it open, and note `fix-auth` as a **deferred retro** for
   that session. When the session's last open thread closes through Close, include every
   deferred id in its retro. When it instead ends parked (a `report` event with state
   `parked`) and the session holds no other open thread, run steps 4 and 5 for the deferred
   ids alone, then close the pane as in step 6 without `done`.
4. Type `/retro` into the pane and wait for it to finish (up to 30 minutes):

   With deferred retros for this session, name every id in the prompt and ask for one heading
   per id (`## fix-auth`, `## fix-login`).

   ```sh
   herdr agent prompt w1:p7 "/retro Write your findings to <scratch_dir>/retro.md and append them under a '## fix-auth' heading to <findings_queue>. Don't push, open PRs or run feedr thread report during the retro." --wait --timeout 1800000
   ```

   Leave out the scratch-dir part when the thread has none. If herdr answers `agent_blocked`
   or the wait times out, stop and tell the human; don't close the pane.
5. Check the files were written. If not, save the agent's output yourself
   (`herdr agent read w1:p7 --source recent --lines 200`) into the same places.
6. Mark the thread done, and only when that succeeds close the pane from step 2. Run the
   step 3 check again first: the retro can take 30 minutes, and new work may have started
   in the pane. If the session now holds another open thread, leave the pane open.

   ```sh
   feedr thread done fix-auth
   herdr pane close w1:p7
   ```

   If `done` fails, leave the pane open and tell the human what it says is missing (the retro
   may have pushed a commit or reported again, which opens a new round). It also refuses while
   the facts need the human (red CI, changes requested, conflicted, a ticket comment); its
   `--force` skips only that check. Use `--force` only when the human tells you to.

Retro findings stay in the queue until the human reads it; don't interrupt them with them.

## Abandoned threads

A thread can lose its agent without a report: the pane closed, or the session was cleared for
other work. Tell the human about it, once per thread, when either happens:

- `agent_gone` arrives for a session, and a thread in its `threads` has a newest report that
  claims `agent-working` (check with `feedr thread show <id> --json`: `claimed_state`).
- A thread turns stale with rule `no-live-session` (`stale` in `show --json` or
  `feedr thread list --state agent-working --json`, which you can check every few minutes).

Say it in one line that names the thread by its goal: `"Ship the widget export" lost its agent:
park it (feedr thread park <id> --reason "…"), or press g on it in the threads pane to resume
it.` Never say this for a thread whose claimed state is parked, waiting on me, waiting on
others or done. Never park a thread yourself: parking is the human's or the agent's choice.
Keep a list of the thread ids you already told the human about, and don't tell them again;
a new report on the thread clears it from the list. The list lives in this session, so after a
restart you may tell the human once more.
