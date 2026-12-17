# herdr-feedr — v1 Specification

The feed rack for your herd: a markdown-backed to-do sidebar for [Herdr](https://herdr.dev), shared between you and your coding agents. You keep a plain to-do list; agents pull work from it, add their own, and report back — all through one file you can always open in any editor.

Decided via the wayfinder map ([#1](https://github.com/Adroz/herdr-feedr/issues/1)); each section links its ticket.

## 1. The feed file ([#5](https://github.com/Adroz/herdr-feedr/issues/5), [#9](https://github.com/Adroz/herdr-feedr/issues/9))

One **global** markdown file. Default `~/.config/herdr-feedr/feed.md`; overridable with `feed_path` in plugin config. Per-project feeds are a future direction, not v1.

Format — a GitHub-flavored markdown checklist:

```markdown
# Feed

- [ ] Fix auth redirect loop
  Repro: expired session → login → bounces forever.
  Suspect token expiry check uses `<` not `<=`.
- [~] Migrate CI to GitHub Actions @agent(claude:0198f3ab-7c2e-4b8d)
  Keep CircleCI config until parity confirmed.
- [x] Bump Node to 22

## Later

- [ ] Evaluate pnpm catalogs

## Agent

- [?] Add retry to flaky deploy test @agent(claude:0198f3ab-7c2e-4b8d)
  Done: PR #12. Two green runs.
```

- **Item** = `- [<state>] Title` line. **States**: `[ ]` open · `[~]` in progress · `[?]` awaiting review · `[x]` done.
- **Title** = rest of the line minus trailing `@key(value)` tokens. The sidebar shows only this line.
- **Body** = following lines indented two spaces: freeform markdown (fenced code allowed, keep the indent). Context for whoever works the item; hidden in the sidebar list.
- **Agent link** = trailing `@agent(<kind>:<session-id>)` token. One per item; the latest claim replaces it.
- **Today** = trailing `@today` token ([#22](https://github.com/Adroz/herdr-feedr/issues/22)): the human's current focus. At most three uncompleted (`[ ]`/`[~]`/`[?]`) items carry it; the item stays in its home section. Any transition to `[x]` strips it in the same write, so the file keeps no trace of past focus. A hand-edited file with more than three is honoured, never rewritten.
- **Sections** = `##` headings, optional, in your order. Top-to-bottom is your priority order.
- **Archive** = a `# Done` region at the bottom of the file, holding swept items under mirrored `##` section names, bodies kept, each stamped `@done(YYYY-MM-DD)` (see §2a).
- The file is always valid markdown a human can edit directly.
- feedr never silently changes formatting it didn't need to touch: `[X]` reads as done and is kept as typed unless that item changes; CRLF and a missing trailing newline are preserved; tab-indented bodies are accepted.

## 2. Provenance and completion authority ([#7](https://github.com/Adroz/herdr-feedr/issues/7))

- **Human-created** items live in your sections. Only you write their `[x]` — even when an agent did the work. An agent finishing one writes `[?]` plus a body evidence note (PR link, test results) via `feedr review --note`; you review and tick.
- **Agent-created** items live in the reserved `## Agent` section. Agents may close them `[x]` themselves.
- Provenance = who *initiated*, not who typed: "add X to my list" said to an agent lands in your sections with your authority.
- **Today** is set and unset by the human only (edit/create modal or hand edit). Agents read it; no CLI command writes it.

## 2a. Sweep and archive ([#10](https://github.com/Adroz/herdr-feedr/issues/10))

Sweeping clears completed items from the active list while keeping history:

- **Manual only** — the sidebar's broom button or `feedr sweep`. Only `[x]` items move; `[?]` stays (awaiting review). No auto-sweep.
- Swept **human-created** items move to the `# Done` region (mirrored section names, bodies kept, `@done(YYYY-MM-DD)` stamped).
- Swept **agent-created** items are **deleted**, not archived.

## 3. The sidebar ([#2](https://github.com/Adroz/herdr-feedr/issues/2), [#6](https://github.com/Adroz/herdr-feedr/issues/6))

A ratatui TUI in a herdr plugin pane, docked with the herdr-beads pattern: open as `split` beside the focused pane, move it to the `[sidebar] side` edge (`left` by default, or `right`), and resize it to `width` (a share of the tab, default 0.18) capped at `max_width` (default 46 columns). Herdr plugin v1 has no native dock, so:

- The pane is **per-tab** (at the configured edge of the tab's pane grid; herdr's own sidebar is app chrome and can sit further out).
- `auto_dock = false` by default; `true` docks the sidebar on every `tab.created`.
- The launcher (`open-feedr`, `feedr sidebar --dock`) is idempotent per tab (reopen ≡ focus), which also recovers the pane after a herdr server restart (plugin panes revive as plain shells). The tab is the focused pane's in `pane list`: if it already has a sidebar, that one is focused; otherwise a new one docks there. A sidebar in another tab is never focused or moved (focusing it would switch the visible tab).

Rendering: sections as headers; one line per item — state glyph + title, ellipsized under ~20 cols; agent-linked items show an `@agent` sub-line with a **live status glyph** (working/blocked/done from herdr socket events — display only, never written to the file).

Interactions:

- **Checkbox click** advances state: `[ ]`→`[~]`→`[x]`→`[ ]`. On a `[?]` item, click = accept → `[x]`. Clicks never produce `[?]` (that's the agent's signal).
- **Title click** opens an edit modal (TUI overlay): title and body both editable.
- **`+` row / `a`** opens the same modal empty — Category (topmost, with a suggestion
  dropdown over existing and archived section names; free text creates a new `##`
  section), title, optional body. An empty Category lands the item at the end of the
  first human section. Editing an item's Category moves it to the end of the target
  section; clearing it moves the item to the uncategorized region. Reserved names
  (Agent, Done, Feed) are rejected. Delete lives in the modal, with confirm. See
  `docs/superpowers/specs/2026-09-16-category-field-design.md`.
- **`e`** opens the feed file in `$EDITOR` for bulk edits and reordering.
- **`@agent` sub-line click**: pane open → focus it (`agent.focus`); pane gone → open a new tab resuming that session (kind prefix selects the command, e.g. `claude --resume <id>`).
- **`«` button** collapses to a ~3-col rail showing `»`; click restores the previous width; one glyph per probe (§11.4) sits above `»` (implemented as resize — no hide-without-close in plugin v1). Native drag-resize works as on any pane.
- **Broom button** runs a sweep (§2a).
- **Bottom-pinned `Done (n)` row**: click opens a read-only modal viewing the `# Done` archive. Probe rows (§11) sit directly above it.
- **File button**: view the feed internally (plaintext modal, read-only) or open it externally in `$EDITOR`.
- **`toggle-feedr`** plugin action (user-bindable, `feedr sidebar --toggle`) fully closes the focused tab's sidebar, or opens one there like the launcher. Other tabs' sidebars are left alone.
- Refresh is automatic: file-watch on the feed + socket event subscription. No refresh key. The sidebar never steals focus on open.

Additions ([#22](https://github.com/Adroz/herdr-feedr/issues/22)):

- **Today panel**: a bordered ` Today ` block fixed above the list, no count; each item is a checkbox + title row with its category on an indented muted sub-line. Today items appear only there, in file order. Hidden when empty; outline turns red when over cap (hand edit). The edit and create modals show `☆/★ Today` in their top border, toggled by Ctrl+T or a click on the label and applied on save; a new item is added and marked in one write. A fourth mark is refused with "Today full — unmark one first", at the toggle and again on save if Today filled meanwhile (nothing is written; the modal stays open with the toggle reset).
- **Outside click**: closes read-only modals; closes a clean edit modal like Esc; a dirty edit modal stays open with "unsaved — Esc to discard, Ctrl+S to save"; an open dropdown closes first; ConfirmDelete cancels. The click never falls through to the list.
- **Copy**: feedr owns copy-on-select in edit fields and the read-only viewers (not the list). Mouse-up after a drag copies; double-click selects a word (herdr's rules) and triple-click a logical line, both copying immediately; Ctrl+C still works. Writes OSC 52, then pbcopy/wl-copy/xclip; status "Copied N chars". Cmd+C is not available (macOS terminals swallow it); herdr copy mode (`prefix+[`) is the fallback.
- **Paste**: bracketed paste; newlines become spaces in Title/Category, kept in Body.
- **Auto-close**: when the sidebar is the only pane left in its tab (other feedr sidebars/popups don't count as company), it exits, closing the tab and, if last, the workspace. If it was the last pane anywhere in herdr it calls `server.stop` so herdr quits. Armed only after company is seen — in a `layout.updated` for its tab, or in its first successful `pane.list`, tried at startup and on each layout until one succeeds (the layout from opening the sidebar fires before it subscribes); ~400 ms debounce plus a `pane.list` re-check; each new event subscription (a replaced stream drops its unread `layout.updated`) re-judges its tab from `pane.list`; never closes on a failed query, and a pane it can't identify because the query failed never arms it. Feedr panes are recognised by their terminal title `feedr-sidebar` (which the sidebar sets on itself), because herdr 0.9.3's `pane.list` carries no plugin identity and no zoom flag; zoomed panes and overlays are listed like any other pane, so they count as company. `[sidebar] auto_close` and `quit_herdr_when_last` (both default true) opt out.
- Auto-dock restores the user's focus after placing a sidebar.
- **Sidebars survive a herdr restart.** herdr restores a sidebar pane as a bare shell (it saves the pane's cwd and label, not its command). A `[[startup]]` hook relaunches the sidebar in each such pane, in place: same pane id, same slot, no focus change. A pane counts only if it is labelled `feedr`, sits in the plugin root, has no feedr title, and has nothing but an idle shell in the foreground. A pane labelled `feedr threads` gets the threads pane the same way (§10.2). With `[threads] overseer = true`, a pane labelled `feedr overseer` gets the overseer (§10.10) the same way, in any cwd, unless herdr already lists an agent in it. Widths are left as restored. A shell still starting when the hook's wait runs out is relaunched the next time a tab is focused (a `tab.focused` hook, which also refits each relaunched sidebar's width); the two hooks never run at the same time. A pane that is still an idle shell a few seconds after the `exec` line was typed gets the line again, unless its screen already shows it. `feedr revive-sidebars --fit` does the same by hand and also refits each sidebar's width.

## 4. The `feedr` CLI ([#8](https://github.com/Adroz/herdr-feedr/issues/8))

The same binary as the TUI. Subcommands are the machine interface to the feed:

`feedr list` · `feedr show <item>` · `feedr whoami` · `feedr claim <item>` · `feedr unclaim <item>` · `feedr add [--agent-owned] <title>` · `feedr review <item> --note <line>` · `feedr done <item>` · `feedr sweep` · `feedr skill install|status` · `feedr thread <verb>` (work threads, §10) · `feedr probe act|dismiss` (hidden, the sidebar's; §11.6)

- `claim` writes `[~]` and stamps `@agent(<kind>:<session-id>)`. The agent ref resolves in order: `--agent <kind>:<id>` > `FEEDR_AGENT` > `herdr pane current` (only when `HERDR_ENV=1`) > `CLAUDE_CODE_SESSION_ID` → `claude:<uuid>` — the last verified identical to herdr's `agent_session.value`, so the common case needs no socket call and identity also resolves outside herdr. When none yields an id, `claim` fails non-zero naming the sources tried; it never claims untagged, because an unlinked claim is a dead link the sidebar can't jump from.
- `whoami` prints the resolved ref and its source.
- `list` and `show` flag Today items. Item lookup prefers an exact case-insensitive title match over substring matches.
- `unclaim` releases a claim: it clears the `@agent` tag and returns the item to `[ ]`, so it reads as takeable again. Only an **in-progress** item can be released — once work has been handed back (`[?]`) or closed (`[x]`), the tag is the record of who did it, not a lock. Authority mirrors §2: an agent releases only its own claim; `--as-human` (what the sidebar uses) releases anyone's.
- `review` writes `[?]`; `done` writes `[x]` — permitted only per §2 authority. Both take a repeatable `--note <line>` that appends evidence to the item's body in the same write as the state change; `--note` is **required** on `review`, since `[?]` without its reason is what §2 exists to prevent.
- All writes go through one parser/writer shared with the sidebar (see §6).

## 5. The skill ([#4](https://github.com/Adroz/herdr-feedr/issues/4), [#8](https://github.com/Adroz/herdr-feedr/issues/8), [#12](https://github.com/Adroz/herdr-feedr/issues/12))

`skills/herdr-feedr/SKILL.md` — the agent's interface to the feed, expressed as "run the `feedr` CLI":

- Agents normally arrive with context (a named task, or a task to create). A context-free invocation lists open items and **asks**; it never auto-grabs.
- Claim before working; finish per §2 (`review` + evidence on human-created, `done` on agent-created); add follow-up work with `add --agent-owned`.
- A context-free invocation lists Today items first and suggests them.
- Body, in order: the golden rule (**never edit the feed file directly** — every read and write goes through the CLI, or §6's atomicity is void); identity via `feedr whoami`, stopping to ask if it fails rather than claiming untagged; claim-or-ask; `add --agent-owned` for follow-up work; finish by §2 authority (`--human` is off-limits to agents); `sweep` and the `# Done` archive are human-only; one worked example.
- Delivery (herdr has no skill mechanism; plugin `skills/` dirs are inert convention): the **binary owns it**. It ships two skills, each installed the same way under its own name: `herdr-feedr` (this section) and `feedr-overseer` (§10.10). `--refresh-only` judges each on its own, so refreshing one never creates the other. `skills/herdr-feedr/SKILL.md` is the in-repo source of truth, embedded with `include_str!` so `feedr skill install` works from an installed binary with no checkout.
  - `feedr skill install` writes exactly two paths and no others: `~/.agents/skills/herdr-feedr/` (canonical) and `~/.claude/skills/herdr-feedr/` (symlink into `~/.agents` when absent, copy when symlinking fails, overwrite when a real dir is already there). It prints every path written.
  - `scripts/fetch-or-build.sh` (the plugin's build step) runs `feedr skill install --refresh-only`, which refreshes copies that already exist and **never creates** them — so herdr's reinstall-to-update flow refreshes an installed skill, while `herdr plugin install` never plants files in `$HOME` unasked.
  - First install stays explicit and is documented two ways: `npx skills add Adroz/herdr-feedr -g` (agent-neutral primary) or `feedr skill install` (no Node needed). An AGENTS.md paste-in block is the fallback for runners without skill support.
- Versioning: one number across crate, `herdr-plugin.toml`, and skill, stamped as a visible body line (`> Skill version 0.1.0 — requires feedr CLI >= 0.1.0.`) rather than a frontmatter key. `feedr skill status` reports each installed copy's path, stamped version, binary version, and OK/STALE; there are no ambient drift warnings. `tests/skill.rs` asserts that every `feedr ...` line in each skill parses against the real clap command, that every non-hidden subcommand appears in the skill, and that the three versions match.

## 5a. Claim liveness and release (sidebar)

- The `@agent` sub-line shows a **live marker** when that session appears in the herdr socket's agent list. Presence *is* liveness; the reported status only refines the glyph, so a live agent reporting an unknown status still reads as live. Absence of a marker asserts **nothing** — an agent working outside herdr, or a claim predating a herdr restart, is indistinguishable from a dead one, and the sidebar must not label either as dead.
- `feedr list` and `feedr show` print the same signal as text: a claimed item's tag reads `@claude:abc (live)` when the socket confirms that session. Agents read the feed through the CLI and never see the sidebar, so the marker has to reach them there. The socket is consulted only inside herdr (`HERDR_ENV`), and any failure means no marker — liveness is a hint, never a reason for `list` to fail or hang.
- The edit modal carries a **`[ Release ]` button**, shown only while the item is claimed, sitting between Cancel and Delete in both the button row and the tab ring. It needs no confirmation step (unlike Delete): releasing is reversible — re-claiming restores the link. The sidebar releases with human authority.

## 6. Concurrency ([#8](https://github.com/Adroz/herdr-feedr/issues/8), map fog)

You and agents edit the same file at the same time; that's the point. How nothing gets lost:

- Every sidebar action and every CLI command **reads the file fresh, applies its one change, and writes the whole file back atomically** (temp file + rename — the file on disk is never half-written). Interleaved small edits — you ticking a box while an agent claims an item — all land.
- The sidebar re-reads on every file change, so it always shows current state.
- Every read-modify-write holds an advisory `flock` on a sibling `feed.md.lock`, so concurrent CLI and sidebar writers never lose an update. Reads (`list`, `show`, the sidebar's redraw) don't lock. A writer that can't get the lock in time fails with an error naming the lock file rather than hanging: the CLI waits up to 5 s (`FEEDR_LOCK_TIMEOUT_MS` overrides, for the CLI only) and exits non-zero; the sidebar, which can't redraw while it waits, waits only 250 ms, drops the action and says the feed is busy.
- The one loseable case: a whole-file `$EDITOR` session held open while something else writes — the editor's save wins over anything written since the buffer opened. Accepted for v1; keep editor sessions short. Everyday edits go through the safe path.

## 7. Agent status plumbing ([#3](https://github.com/Adroz/herdr-feedr/issues/3))

From the herdr socket API (`~/.config/herdr/herdr.sock`, NDJSON): `pane.list`/`agent.list` for agent kind, status, and `agent_session` UUID; `events.subscribe` for live status changes; `agent.focus` for navigation. Pushed frames are `{"event": …, "data": {"type": …}}`; `layout.updated` (tab id + panes) drives auto-close, and `server.stop` quits herdr when the sidebar was the last pane. Task-plan transcript replay (TaskCreate/TaskUpdate) is **not needed in v1** — agents surface their work by writing to the feed via the CLI; the socket supplies only statuses, the join key, and focus.

## 8. Implementation ([#9](https://github.com/Adroz/herdr-feedr/issues/9))

Rust. One static binary: ratatui sidebar + `feedr` CLI. Packaging copies the plugin-ecosystem conventions (`herdr-plugin.toml` manifest, fetch-or-build script, platform matrix) with repo topics carrying `todo`/`task` keywords for registry search. Theming: none in v1 — follow the terminal palette.

## 9. Out of scope / future

- Herdr core changes.
- Per-project feed scoping/sectioning (future direction; v1 is global-only).
- Sidebar-initiated "send item to agent" (spawn) — v2 candidate; v1 links are created by claims.
- Drag-reorder in the TUI (reorder via `$EDITOR`).
- Task-plan transcript mirroring.

## 10. Work threads ([#63](https://github.com/Adroz/herdr-feedr/issues/63))

A **thread** is one piece of the human's work with one goal. It owns its evidence (PRs, ticket-board cards, deploy builds, agent sessions) and keeps a log. Agents push the narrative with `feedr thread report`; a puller adds facts; a sidebar pane shows threads grouped by state. Terms are defined in `GLOSSARY.md`. Each subsection below belongs to one ticket; a subsection marked _not built yet_ is reserved.

### 10.1 Store and verbs ([#64](https://github.com/Adroz/herdr-feedr/issues/64))

**Store.** One JSON file per thread, `<threads dir>/<id>.json`. The threads dir is `FEEDR_THREADS_DIR` if set, else `[threads] dir` in `config.toml`, else `<config dir>/threads`. Archived threads go to `archive/` beneath it (§10.12). The file holds the fields first (id, goal, created time, tags, priority, scratch dir, evidence), then the log. The file format is internal: read threads through `show --json` and `list --json`, never the files. Unknown fields and log entries of unknown kinds are kept as written, so an older feedr never drops what a newer one wrote.

**Writes.** Every write goes through the CLI and holds one store-wide `flock` on `<threads dir>/store.lock` (the feed lock module, §6: same 5 s wait and `FEEDR_LOCK_TIMEOUT_MS`) from before the read until after the atomic rename. One lock covers the store because a batch report writes many files and an id must be unique across the live and archive dirs. Readers don't lock.

**Ids.** The first five words of the goal, lower-case ASCII letters and digits joined by `-`, cut at a word to at most 32 characters (`thread` if nothing is left). When a live or archived thread has the id, `-2`, `-3`, … is added. The id is fixed when the thread starts: changing the goal never changes it.

**Log.** Each entry has `at` (RFC 3339) and `by` (`kind:session-id`, or `me` for the human), and one `kind`: `report`, `note`, `attach`, `dismiss`, `gate`, `confirm`, `steer`, `goal` or `goal_seen`. Times come from the CLI's clock: the local time, or `FEEDR_NOW` (an RFC 3339 time) when set, for tests.

**Claimed state.** Read from the log, not stored as a field. The newest `report` gives the claimed state and who it waits on. `progress` and `next` are the newest values any report gave, so a report that leaves them out doesn't erase them. The **shown state** is the claimed state until facts arrive (§10.3). Done and parked are final: a final thread takes no more reports and can't be parked again; notes still land.

**Identity.** The author resolves like `feedr claim` (§4): `--agent` > `FEEDR_AGENT` > `herdr pane current` > `CLAUDE_CODE_SESSION_ID`. `report` fails when nothing resolves, because the session must be stamped. `start`, `note` and `park` fall back to `me`. A report attaches the reporting session to the thread as `session:<kind>:<id>` evidence.

**Pane.** When a session is attached from inside herdr (`HERDR_PANE_ID` set), by its own report, `attach` or the SessionStart hook, its evidence records `pane`, the herdr pane the command ran in; a later report or attach of the same session from another pane moves it. `attach` records it for any session it names, because after `/clear` the new session attaches itself while its identity may still resolve to the old one. The SessionStart hook reads it (§10.5).

**Goal changes.** The goal is what the done gate checks the work against, so a change stays visible. `set <id> goal` with a new goal appends a `goal` entry `{from, to}` by the resolved author (else `me`); setting the same goal writes nothing, and a done or parked thread's goal can't change. A thread's **first goal** is the `from` of its first `goal` entry, else its goal. A change is **unseen** while the newest `goal` entry is newer than the newest `goal_seen` entry. `feedr thread seen <id>` (hidden; the threads pane runs it, §10.2) appends a `goal_seen` entry by `me` when a change is unseen, and writes nothing otherwise. `show` prints `first goal: …` when it differs from the goal and `goal changed, not seen yet` while a change is unseen.

**Evidence** is written `pr:owner/repo#12`, `ticket:<id>`, `deploy:<pipeline>/<build>` or `session:<kind>:<id>`. A GitHub PR URL is accepted and stored as `pr:`. Every evidence argument (`--evidence` on `start` and `report`, and `attach`'s arguments) takes one item or a comma-separated list, and may be repeated: `--evidence pr:a/b#81,pr:a/b#82` is two items. Items are trimmed and empty ones dropped. No evidence form contains a comma, GitHub PR URLs included.

**Verbs:**

- `feedr thread start <goal> [--state S] [--waiting-on W] [--progress P] [--next N] [--evidence E]… [--tag T]… [--scratch-dir D] [--priority P]` creates a thread and prints its id. Its first log entry is a report (state `agent-working` unless `--state` says otherwise).
- `feedr thread report <id> --state S [--waiting-on W] [--progress P] [--next N] [--evidence E]…` appends a report and attaches its evidence. `S` is `waiting-on-me`, `waiting-on-others` (needs `--waiting-on`), `agent-working` or `ready-to-close`. Parked and done have their own verbs.
- `feedr thread report --batch` reads a JSON list on stdin, one entry per thread: `{"id", "state", "waiting_on"?, "progress"?, "next"?, "evidence"?: [..]}`. Unknown keys are refused, and so is a list that names one thread twice (`report --batch names thread <id> twice`). Every entry is checked and every thread loaded before any is written, so a bad entry fails the whole call. The session is attached to every thread in the list. It prints each id.
- `feedr thread note <id> <text>` appends a one-line note.
- `feedr thread set <id> goal|tags|scratch-dir <value>…` sets a field (a new goal also logs a `goal` entry, above). `tags` takes any number of values (none clears them). `priority` takes one slug (none clears it; §10.11).
- `feedr thread park <id> --reason <why>` appends a `parked` report with the reason.
- `feedr thread show <id> [--json]` prints the thread and its whole log.
- `feedr thread list [--json] [--state S]… [--tag T]… [--priority P] [--done-since D] [--archived]` prints threads, newest activity first: by default every live thread except done ones; `--state` picks states, each `--tag` must match, and `--priority` keeps threads linked to that slug. `--done-since` and `--archived` are §10.12.

**JSON** (`show --json`, and each element of `list --json`). These names are a contract for scripts, the overseer and the weekly report: `id`, `goal`, `first_goal`, `goal_change_unseen`, `state` (shown), `claimed_state`, `waiting_on`, `progress`, `next`, `last_report` (`{at, by}`), `park_reason`, `reasons` (why a state was forced, §10.3), `stale` (`[{rule, why}]`, §10.3), `evidence` (`[{ref, attached_at, attached_by, pane?}]`), `tags`, `priority`, `scratch_dir`, `created_at`, `archived` (§10.12), `log`. States are spelled `waiting-on-me`, `waiting-on-others`, `agent-working`, `ready-to-close`, `parked`, `done`.

`attach`, `dismiss` and `list --unclaimed` are §10.6. `archive` and the `list --done-since` and `--archived` filters are §10.12. `watch` and `overseer ensure` are §10.10. `prompt`, `start-session` and `refresh` are reserved names for steering and are not declared.

### 10.2 Sidebar: groups, rows, recall card ([#65](https://github.com/Adroz/herdr-feedr/issues/65))

**Pane.** `feedr threads` runs the threads pane in the terminal: the sidebar's loop (§3) with the threads panel in place of the feed. The manifest's `feedr-threads` `[[panes]]` entry opens it as a split. It sets its terminal title to `feedr-threads`, so `sidebar --dock` never takes it for the feed sidebar, and auto-close counts it as a feedr pane, not company. After a herdr restart, the `[[startup]]` hook relaunches it in place, like a sidebar (§3). Outside a tty it fails like `feedr sidebar`.

**Reading.** The pane reads every live thread from the store (§10.1) and resolves its shown state with the time from the sidebar's clock. It reloads when a `.json` file in the threads dir changes or the priorities list (§10.11) changes (feedr's file watcher on the dirs, coalesced to one reload per loop step). A change to the facts cache arrives as its own event, in either placement (§10.13), and also reloads. A thread file that doesn't read is skipped, and a yellow line at the foot of the list counts the skipped files. Done threads are not listed.

**List.** The top line holds only how old the facts are (§10.3); the group headers carry the counts. Then the groups, in this fixed order: **Needs you** (waiting on me, red), **Ready to close** (green), **Waiting on others** (peach), **Agent working** (lavender), **Parked** (grey), **Unclaimed evidence** (mauve, §10.6). An empty group is not shown. Agent working, Parked and Unclaimed evidence start collapsed. A header reads `▾ <group> <count>` (open) or `▸ <group> <count>` (collapsed); when the pane is narrow the group name is cut with `…` before the count is. Within a group, threads with the newest activity come first. Each thread takes two or three lines, each starting with a `▌` stripe in its group's colour: the goal, wrapped at spaces to at most two lines, the second ending with `…` when the goal goes on; then a short reason and, right-aligned, the age of the newest report (`now`, `5m`, `2h`, `3d`, `2w`). The reason never repeats the state its group already names. While the thread's goal change is unseen (§10.1) it starts `goal changed` (then ` · ` and the rest, when there is any). The rest is the reasons the state was forced (`CI red · conflicted`), else the first stale flag's why (yellow; the card still lists every stale flag), else who the newest report says the thread waits on, or its park reason. With nothing to add the line holds just the age. With no open threads the list reads `No open threads.`

**Cursor.** The cursor starts on the first row and stays on the same header or thread across reloads. A thread that collapses out of view leaves the cursor on its header; a thread that is gone moves it to the first row. The cursor's row is drawn reversed on every goal line, and the list scrolls to keep all the row's lines on screen.

**Recall card.** Enter on a thread replaces the list with its card, and, when its goal change is unseen, runs `feedr thread seen <id>` in the background as the human (as `a` runs `attach`, §10.6), which clears `goal changed` from the row; Esc (or Enter, or Backspace) goes back to the list, as does a left click on the back control. The card's top row stays put while the rest scrolls: `← Esc` (dim, the back control) at the left and, right-aligned, the group (in its colour, bold) and the age of the newest report (`Needs you · 10m`); when the pane is narrow the group name is cut with `…` before the age is. Then, top to bottom: Goal, followed by a dim `first goal: <first goal>` when the goal has changed from it (§10.1); `→ <waiting on>`, or, when the state was forced to needs you, the forcing reasons in red (`CI red · conflicted`) in its place; one yellow `⚠ <why>` line per stale flag; then Priority, Progress, Next and Parked because, each a dim label over its wrapped value, skipping empty ones; Facts (§10.3); Gate (§10.9); Sessions (the attached `kind:session-id` evidence, one per line); Last report (`<age> ago by <author>`, or `just now by <author>`); and a hint line of the built keys below. Progress is left out while the thread is in Needs you (waiting on me, or forced there by facts): waiting on and Next say what to do. ↑/↓ scroll a card taller than the pane. If the thread is finished or archived while its card is open, the pane goes back to the list.

**Keys.** The key map is fixed: `↑`/`k`, `↓`/`j`, `Tab` (next group header), `Enter`, `Esc`, `q` (quit), `g` go to session (§10.4), `r` re-pull and `o` open PR (§10.3), `a` attach and `d` dismiss (§10.6), `c` confirm (§10.9), `p` prompt, `s` start session and `R` refresh (reserved for steering). A key whose feature isn't built does nothing and is left out of the hints. Today `p`, `s` and `R` are not built. `a` and `d` act only on unclaimed evidence rows, so the card never hints them.

### 10.3 GitHub facts, forced state and stale rules ([#66](https://github.com/Adroz/herdr-feedr/issues/66))

**Facts cache.** `<threads dir>/facts.cache.json`, written only by the puller (`thread puller` and `thread pull`) under its own lock (`facts.cache.json.lock`, atomic rename); agents never write it, and thread files never hold facts. Tests may seed it, so its shape is a contract: `{"sources": {<source>: {"fetched_at"?, "error"?, "unverified"?}}, "entries": {<evidence>: {"source", "fetched_at", "url"?, "title"?, "updated_at"?, "facts": [...]}}}`. `sources.<name>.fetched_at` is the source's last pull that worked, `error` why its newest pull failed, and `unverified` why the source can't pull at all (§10.8). Each fact is tagged by `fact`: `{"fact": "pr", "state": "open"|"merged"|"closed", "draft"}`, `{"fact": "ci", "status": "green"|"red"|"pending"}`, `{"fact": "review", "decision"?: "approved"|"changes-requested"|"review-required", "requested"?: ["@login", …]}`, `{"fact": "merge", "conflicted"}`, `{"fact": "head", "sha"}`, `{"fact": "branch", "name"}` (the PR's head branch), `{"fact": "mention", "at"}` (the newest comment that mentions me) and `{"fact": "join", "evidence", "via"}` (this evidence goes with that one, §10.6). A fact of a kind feedr doesn't know is ignored. A full pull of a source replaces that source's entries only; a failed pull keeps them and records `error`. A cache that doesn't read is warned about and treated as empty.

**GitHub source.** One GraphQL search, `is:pr is:open author:@me` plus `[threads.github] search` from `config.toml` (for example `"org:acme"`), run as `gh api graphql` (`FEEDR_GH_BIN` overrides `gh`). For each PR it records its state and draft flag, the CI rollup of its head commit (`SUCCESS` green, `FAILURE`/`ERROR` red, `PENDING`/`EXPECTED` pending), the review decision and requested reviewers, whether it conflicts (`mergeable` `CONFLICTING` or `mergeStateStatus` `DIRTY`; `MERGEABLE` means not; `UNKNOWN` records nothing), its head SHA and head branch, its URL, title and last update. Some repos leave the review decision or merge state empty; for them, `[threads.github.labels]` maps a label (matched ignoring case) to a fact: `"<label>" = "ci-red" | "changes-requested" | "conflicted"`. A mapped label wins over what GitHub says. Every PR the search finds is cached, owned by a thread or not. The same pull then looks up by number every PR a live thread holds (attached, or owned by branch or join, §10.6) that the search missed: a teammate's PR, or one merged or closed since. Those entries are part of GitHub's full pull, so they stay in the cache and the card reads `✓ PR #12 merged` or `✗ PR #12 closed`, not `not pulled`.

**Puller.** `feedr thread puller` (hidden) pulls GitHub every 2 minutes, for ever. Before each pull it archives done and parked threads that finished more than 14 days ago (§10.12). It holds `<threads dir>/puller.lock` while it runs; a second puller exits 0 at once, silently. `--once` pulls once and exits. It fails if the CI or GitHub pull fails, with the error of each source that failed. A ticket board error does not fail it (§10.8); it goes to stderr. The plugin's `[[startup]]` hook starts it detached in the background before it revives the sidebars. It never calls herdr, but when started with `HERDR_SOCKET_PATH` set (as herdr starts it), it exits 0 before a pull once nothing accepts a connection at that socket, so it stops within one loop of herdr stopping. A `gh` call that runs longer than 60 s is killed and fails that pull, as `curl` stops after 30 s.

**Re-pull.** `feedr thread pull <id>` looks up the thread's PRs by number, fetches its cards (§10.8) and its deploys (§10.7) now, attached or owned by branch or join, and merges only their entries, so it also records a PR that is merged or closed. It tries every source; a source without config or a token is skipped. If a source fails, it fails with the error of each source that failed. It prints `<id>: pulled 1 PR, 1 ticket, 1 deploy` (only the counts above 0), `<id>: pulled nothing` when no source answered, or `<id>: nothing to pull` without calling a source when the thread holds no evidence but sessions. In the threads pane, `r` runs it in the background for the thread under the cursor (or on the card); the pane reloads when the cache changes. `o` opens the thread's newest attached PR in the browser (`open` on macOS, `xdg-open` elsewhere): the cached URL, else the GitHub URL its evidence spells. On a group header, or a thread without a PR, `o` does nothing.

**Forced state.** After done and parked (final), facts on a PR the thread holds, unless the facts say it is merged or closed, force **waiting on me**, whatever the report claims: red CI (`ci-red`), changes requested (`changes-requested`) and a merge conflict (`conflicted`). `reasons` lists them in that order, and the row's reason line joins them: `CI red · conflicted`. Facts on a merged or closed PR force nothing.

**Stale rules.** Each adds `{rule, why}` to `stale` and never changes the state. Rule 1 and 5 are §10.4 and §10.9.

- 2 `ready-but-unfinished`: the claim is ready to close and the facts say an attached PR is open: `says ready, PR #12 still open` (or `says ready, N PRs still open`), or a card is outside a done section (§10.8), or a deploy failed, is running or is missing (§10.7); the why lists each, joined by commas.
- 3 `others-quiet`: the claim is waiting on others and nothing has changed for 3 working days: no log entry, no attach, no `updated_at` on the thread's evidence. Working days are Monday to Friday, counted as 24-hour stretches in the current offset: `no change for 3 working days`.
- 4 `unknown-pr`: the newest report's waiting on, progress or next names a PR the thread's evidence doesn't hold: a GitHub PR URL, `owner/repo#N`, or `PR #N` / `PR#N` (a bare `#N` is not taken for a PR): `names PR #13, not in evidence`.

**Unverified.** A thread with no evidence but sessions has nothing facts can check: `unverified` is true in its JSON, `show` says so, and the card's Facts section starts `· unverified: no evidence`. Its row's reason reads `unverified`, then ` · <reason>` when there is one, beside the age of its last report, whether or not the puller has run.

**Showing facts.** `show --json` and `list --json` add `unverified` and `facts` (the cache entries of the thread's evidence, by evidence). `show` prints `forced by:`, `stale:` and a `facts:` list. The threads pane's top line reads `facts <age>`, the age of the oldest source's last good pull, or `no facts yet` before one (dim; yellow when the newest pull of any source failed). The card's Facts section is headed `Facts · <age> old` (or `Facts · just now`, from the newest fetch of the thread's entries) and lists one fact per line: `✓` good (green), `✗` needs me (red), `·` neutral: `PR #12 draft|open|merged|closed`, `CI green|red|running`, `approved`, `changes requested`, `review asked of @a, @b`, `review required`, `conflicted`, `no conflicts`; evidence the cache doesn't hold reads `· PR #12 not pulled`.

### 10.4 Agent liveness and go to session ([#67](https://github.com/Adroz/herdr-feedr/issues/67))

**Liveness.** A session is live when herdr has it in a pane (`agent.list`, matched on `kind:session-id`), and working when herdr reports it `working`. The threads pane takes both from the sidebar's socket subscriber (§3), including its resync on every new stream. When herdr reports `events_lost` (it dropped pushes the subscriber was too slow for), the subscriber resyncs and opens a fresh stream at once, without the reconnect backoff and without reporting the socket down. `feedr thread show` and `list` ask herdr once per run. When herdr doesn't answer, liveness is unknown and no liveness rule applies.

**Stale rule 1.** A thread whose newest report says `agent-working` needs at least one attached session that herdr reports `working`. With none, it is flagged stale once more than 15 minutes have passed since the newer of that report and the last time an attached session was seen working: `says working, no live session for 2h`, the time in the units of the pane's ages (§10.2: `16m`, `2h`, `3d`). The pane remembers when it last saw each session working while it runs; a CLI run, or a pane that just started, counts from the report. The pane resolves states again every minute, so the flag appears without any event. The state is not changed.

**Go to session.** `feedr thread goto <id>` and `g` in the threads pane (on the card, or on a thread row) focus the pane of the newest attached session herdr has live (`agent.focus`), newest by attach time. With none live, they resume the newest attached session in a new tab, as the feed sidebar's @agent click does (§3). A thread with no session, or a resume herdr refuses, fails with the reason and the manual resume command. When herdr's agent list can't be read, `goto` can't tell a live session from a gone one, so it resumes nothing (a second `--resume` would run a live session twice) and fails with `herdr's agent list is unavailable` and the manual resume command; the pane shows it in red until the next key. `goto` prints `focused <session> in <pane>` or `resumed <session> in a new tab`.

**Tokens.** Each pane herdr has an agent in, whose session a thread holds, gets two display-only tokens through `pane.report_metadata` (source `herdr-feedr`, TTL 24 h): `feedr_thread=<id>` and `feedr_state=<shown state>`. A session on more than one thread takes the thread with the newest log entry. Every verb that changes a state (`start`, `report`, `park`, `attach`, `gate`, `confirm`, `done`) reports the tokens after it writes; herdr not answering is not an error. The threads pane reports a pane's tokens as soon as they change (a new state, a new agent pane) and every pane again every 6 hours, inside the TTL. herdr drops tokens on a restart; the next change or refresh sets them again.

### 10.5 Claude Code hooks ([#68](https://github.com/Adroz/herdr-feedr/issues/68))

`feedr thread hook session-start` and `feedr thread hook stop` are Claude Code hook commands (the README shows the `settings.json` entries). Each reads the hook JSON on stdin and uses `session_id` (as the session `claude:<session_id>`), `transcript_path` and, for Stop, `stop_hook_active`. A session's threads are the live threads that hold it as `session:` evidence and are not done or parked.

**SessionStart.** If `FEEDR_THREAD` names a thread, the session is attached to it first: `session:claude:<id>` evidence and an `attach` log entry by the session, under the store lock. A thread that doesn't exist or is final fails the hook. Then, if the session has threads, it prints `{"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": …}}`: for each thread its id, goal and last report (time, author, state, who it waits on, progress, next), and the instruction to continue it and report with `feedr thread report`.

**Pane handoff.** A session with no thread, started in a herdr pane (`HERDR_PANE_ID`), as after `/clear`, is offered that pane's last thread: the open thread (not done, parked or archived) whose newest attached session ran in this pane, and of several the one whose session was attached last (its `pane`, §10.1). The context names it, its claimed state and goal, and tells the session to ask the user one line before any work: continue it, or park it? To continue, `feedr thread attach <id> session:claude:<session_id>`; for new work, `feedr thread park <id> --reason "cleared for new work"`, then `feedr thread start` for the new goal. The hook input's `source` (`startup`, `resume`, `clear`, `compact`) changes only the wording; the offer is made for any source. The hook writes nothing for it.

**No thread.** With no thread and no pane thread, the context is one line: if this session is a piece of work with an outcome, start a thread now with `feedr thread start "<one-sentence outcome>"`; a quick question needs none.

**Stop.** It prints `{"decision": "block", "reason": …}` (exit 0), which keeps the session going with the reason as its prompt, when either holds:

- **Unreported outward action.** The transcript has a Bash command matching an outward-action pattern after the last report command (`feedr thread report`, `start` or `park`). A command whose tool result is an error counts as not run, so a failed report doesn't count. The reason lists each command once, in first-seen order, even when it matches more than one pattern or ran more than once. With threads, it names the thread ids to report on; with none, it asks the session to `feedr thread start` one. Both show the evidence syntax as `--evidence pr:owner/repo#N[,…]`.
- **Agent working.** A thread's newest report claims `agent-working` and was written by this session. A newer report by anyone else, or any other state, clears it.

Otherwise it prints nothing and the session stops. If `stop_hook_active` is true (the session is already going on because a Stop hook blocked it), it never blocks, so a session that can't report can't loop for ever. This is on purpose: the second stop goes through even though the thread may still claim agent working, and stale rule 1 (§10.4) flags it once no session is working. A transcript that can't be read is warned about on stderr and treated as empty.

**Patterns.** An outward-action pattern is words. It matches a command when one simple command in it (split at `&&`, `||`, `;`, `|` and new lines outside quotes, leading `VAR=value` skipped) starts with the pattern's first word, compared by file name, and holds the other words as whole words in order. Quoted text (`'…'`, `"…"`) is one word, and a separator inside quotes splits nothing: `git push` matches `cd repo && git -C repo push`, not `git commit -m "a push b"` or `git commit -m "wip; git push"`. The defaults are `git push`, `gh pr create`, `gh pr comment` and `gh pr review`. `[threads.hooks] outward_actions = […]` in `config.toml` replaces them, for example to add a deploy command.

### 10.6 Unclaimed evidence: attach and dismiss ([#69](https://github.com/Adroz/herdr-feedr/issues/69))

**Ownership.** Each PR, ticket and deploy has one owner thread; a session may be evidence on many threads and is never owned. The owner of each entry in the facts cache is found in this order, over live and archived threads alike (archived threads keep their evidence):

1. **Attached.** The thread holds it as evidence (a report, `attach`, a hook). Should two threads hold it (a file from before ownership was checked), the earlier attach wins.
2. **Branch.** A PR whose head branch (`branch` fact) a thread names: with a `branch:<name>` tag (any repo), or as the head branch of a PR it holds in the same repo, so a second PR from the same branch joins the first.
3. **Join.** A `join` fact a source records ties two pieces of evidence (a deploy to its PR by item name, a ticket to a PR by the creating build's metadata, a PR to a session by a liveness lease). The owner of either owns the other, repeated until nothing changes, so a ticket joined to a deploy joined to a PR goes to the PR's thread.

A branch or join that points at two threads gives the evidence to neither. Evidence in the facts cache that no thread owns is **unclaimed**.

Evidence a thread owns by branch or join counts as the thread's own everywhere facts are read: the resolver's forced state and stale rules, `unverified`, the card's and `show`'s facts, `show --json`'s `facts`, `thread pull`, `r`, `o` (after the attached PRs), the done gate's diff check (§10.9) and the puller's lookups (§10.3). It is not stored on the thread, so `evidence` in the JSON still lists attached evidence only.

**Attach.** `feedr thread attach <id> <evidence>…` attaches evidence to a thread under the store lock and logs an `attach` entry for each new piece (by the resolved session, else `me`). Evidence the thread already holds is left as is. Evidence another thread owns, by any rule above, is refused and nothing is written: `pr:acme/widgets#12 already belongs to thread add-retry (attached)` (or `(branch <name>)`, or the join's `via`). `start`, `report` and `report --batch` refuse owned evidence the same way, and a batch can't give one piece to two threads.

**Dismiss.** `feedr thread dismiss <evidence>` puts unclaimed evidence on the **ignore list**, `<threads dir>/ignored.list.json`, written under the store lock. Each entry records when, by whom, and the activity the evidence had then: who was asked to review it (`review` fact `requested`) and the newest comment that mentions me (`mention` fact, or a ticket card's `comment-for-me`, §10.8). Owned evidence and sessions can't be dismissed. Dismissed evidence stays hidden until the facts show new activity: a reviewer not asked before, or a newer mention. Then it is unclaimed again and marked as come back; dismissing it again moves the mark up to the newest activity.

**Listing.** `feedr thread list --unclaimed [--json]` prints the unclaimed evidence, newest activity (`updated_at`, else `fetched_at`) first: `<evidence>  <title>`, with `  (new activity)` when it came back after a dismissal. Each JSON element is `{ref, title, url, source, updated_at, resurfaced}`. It takes no other filter.

**Pane.** The Unclaimed evidence group (mauve, collapsed at first) lists the unclaimed evidence, two lines each: the title (or the evidence when there is none), then the evidence (`acme/widgets#30` for a PR), led by `new activity · ` when it came back, and the age of its last activity. A dim `a attach · d dismiss` line follows the group's last row. On an evidence row, `d` runs `feedr thread dismiss <evidence>`. `a` opens a thread picker in place of the list: `Attach <evidence> to:`, then every listed thread's goal with its group's stripe, in list order; ↑/↓ choose, Enter runs `feedr thread attach <id> <evidence>`, Esc goes back without running anything. Both run in the background as the human (the pane's agent identity variables are dropped, so the `attach` entry is by `me`), and the pane reloads when the store or the ignore list changes. On a thread, a header or a card, `a` and `d` do nothing.

### 10.7 CI facts ([#70](https://github.com/Adroz/herdr-feedr/issues/70))

**Config.** `[threads.ci]` in `config.toml`: `api` (the REST address of the CI org's pipelines), `token_service` (the keychain service holding the token), `me` (my CI user id), `pipelines` (whose builds are listed), `started_by_key` and `pr_key` (build meta-data keys naming who a build ran for and the PR it opened), and `[threads.ci.deploy]`: `pipelines` (every build in them is a deploy), `message_prefix` and `item_env` (a build whose message starts with the prefix, or whose environment has the variable, is a deploy; the variable's value is the deployed item). All names are the user's; none is built in.

**Pull.** The puller pulls CI every 5 minutes, before GitHub. The token comes from `security find-generic-password [-a $USER] -s <token_service> -w` (`FEEDR_SECURITY_BIN` overrides `security`). Each request is `curl -sS --max-time 30 -w '\n%{http_code}' --config - <url>` (`FEEDR_CURL_BIN` overrides `curl`), with the `Authorization: Bearer` header written to curl's stdin, so the token is never on a command line (a token holding a line break or other control character is refused and the pull fails, so it can't add config lines or headers); the ticket board (§10.8) reads its token and makes its requests the same way. For each pipeline it lists `<api>/pipelines/<pipeline>/builds?per_page=100`, then fetches `<api>/pipelines/<pipeline>/builds/<n>` for each deploy a live, unfinished thread holds that the lists missed (a 404 leaves it out). A full pull replaces CI's entries and PR links; a failed one keeps them and records `error`.

**Builds I started.** A build is mine when its `creator.id` or its `started_by_key` meta-data is `me`. My deploy builds, and any build a thread holds, become `deploy:<pipeline>/<number>` entries (source `ci`, `url`, `title` = message, `updated_at` = finished or created) with `{"fact": "deploy", "result": "passed"|"failed"|"canceled"|"running", "item"?}` (`canceled` also covers skipped and not run; anything unfinished is `running`). A build of mine whose `pr_key` meta-data is a GitHub PR URL adds `created_prs.<pr evidence>` = `{"source", "fetched_at", "build": "<pipeline>/<number>", "url"?, "started_by"}` to the cache: the PR a bot opened for me. The GitHub pull looks those PRs up by number when its search (which finds only PRs I authored) misses them, so they get GitHub facts like my own.

**Unverified.** Without `api` and `token_service`, or without a token, nothing is fetched and nothing fails: CI's entries are removed, `sources.ci.unverified` says why (`CI not configured`, `no CI token`), and each deploy on a thread reads `· deploy <pipeline>/<n> unverified: <why>` in the facts, as in §10.8.

**Facts and stale rule 2.** A deploy reads `✓ deploy <pipeline>/<n> passed`, `✗ … failed|canceled` or `· … running`. Stale rule 2 also fires when the claim is ready to close and a deploy the thread holds failed, was canceled or is still running, or is missing (CI has pulled and has no entry for it); unverified deploys, and deploys before CI's first pull, say nothing. Its why lists each unfinished item after the open PRs: `says ready, PR #12 still open, deploy widget-release/41 failed`.

### 10.8 Ticket-board facts ([#71](https://github.com/Adroz/herdr-feedr/issues/71))

**Source.** Each puller loop (§10.3) also pulls the ticket board: for each `ticket:<id>` the live threads hold, two REST GETs, `<api>/tasks/<id>` and `<api>/tasks/<id>/stories` (with `opt_fields`), each answering `{"data": …}` or `{"errors": [{"message"}]}`. A pure function turns the two responses into the card's entry (source `tickets`): its name as `title`, `permalink_url` as `url`, `modified_at` as `updated_at`, and two facts:

- `{"fact": "section", "name", "done"}`: the card's section on the board `project` (else on its first board). `done` when the section's id or name (ignoring case) is in `done_sections`, or the card is completed.
- `{"fact": "comment-for-me", "by", "at"}`: the newest `comment_added` story by anyone but `me`, newer than my newest story of any kind on the card. Without `me`, no comment counts.

A card the board refuses is left out and its message recorded in `sources.tickets.error` (and on stderr); the cards that worked are still written, and the pull doesn't fail. Card ids are letters, digits, `-` and `_`.

**Config.** `[threads.tickets]` in `config.toml`: `api` (base URL), `project`, `done_sections`, `me`, `token_service` and `token_account` (default `$USER`). Board, section and user ids and the keychain names live only there.

**Token.** Read with `security find-generic-password -a <account> -s <service> -w` (`FEEDR_SECURITY_BIN` overrides `security`). It goes to `curl` (`FEEDR_CURL_BIN` overrides it) on stdin as a `--config -` header line, never on the command line, as for CI (§10.7). Any JSON body is the response, whatever the HTTP status. Without `api` or `token_service`, or when the keychain lookup fails or is empty, nothing is fetched and nothing fails: the source's entries are removed and `sources.tickets` is `{"unverified": "no ticket-board config"}` or `{"unverified": "no token in the keychain"}`.

**Unverified.** Evidence whose source is unverified reads `· ticket:1200 unverified: <why>` in `show`'s facts and on the card. A thread whose checkable evidence is all unverified is `unverified` too (as a thread with no evidence is): `show` says `unverified: nothing can check its evidence`, and its row reads `unverified · <reason>`.

**State.** A `comment-for-me` fact forces **waiting on me** (`ticket-comment`, after `conflicted` in `reasons`; the row reads `ticket comment`), whatever the card's section. A card's section is its evidence state for stale rule 2: on a ready-to-close claim, a card not in a done section is unfinished: `says ready, ticket:1200 in In review` (listed after open PRs and before deploys, §10.7: `says ready, PR #12 still open, ticket:1200 in In review`). On the card and in `show`: `✓ ticket:1200 in Done`, `· ticket:1200 in In review`, `✗ ticket:1200 comment from <name>`.

### 10.9 Done gate, confirm and done ([#72](https://github.com/Adroz/herdr-feedr/issues/72))

**Gate checks.** `feedr thread gate <id> --check fresh-eyes|verify --outcome running|pass|fail|blocked (--sha S | --diff-hash H) [--covers SHA]… [--report PATH] [--reason WHY]` appends a `gate` log entry: the check, its outcome, the commit SHA or the hash of the uncommitted diff it ran on, the lower stack heads it covers, and its report path. Every check needs `--sha` or `--diff-hash`; `--covers` (repeatable) needs `--sha`: each is the head of a lower open PR in a stack whose top head is `--sha`, which the overseer checked is in that SHA's history (feedr runs no git, so it takes the overseer's word); `pass` and `fail` need `--report`, and `blocked` needs `--reason`. `running` records that a check has started. A final thread takes no gate checks. The author resolves as for `note` (§10.1); the overseer records the checks from its own session.

**Rounds.** A round is the gate entries after one report and before the next, so each report opens a new round (except the `done` report, which closes the thread on the round before it). In a round, each check counts by its newest entry, so a check re-run after a block replaces the blocked entry. A round is **failed** if a check failed, else **blocked** if a check is blocked, else **gating** if a check is running, else **passed**. Failed rounds are counted since the last passed round; blocked and gating rounds don't count. Only the **current round** (after the newest report) acts on the state, after done and parked and with the facts (§10.3):

- failed, first failed round: a thread claiming ready to close shows **agent working** (the overseer sends the findings to the agent). Facts that force waiting on me still win.
- failed, second or later failed round: forces **waiting on me**, reason `gate-failed-twice`.
- blocked: forces **waiting on me**, reason `gate-blocked`.

The agent's next report opens a new round, so the forced state lasts until it reports again.

**Stale rule 5 `gate-outdated`.** The current round passed, and either a check in it passed on a different SHA or diff hash from the round's newest entry (`gate passed on an older diff`), or an open PR's head is not covered (`gate passed on abc1234, head now def5678`; a round on a diff hash names it: `gate passed on diff 1a2b3c4, head now def5678`). Only open PRs count: a merged or closed PR is settled (its `pr` fact's state; a PR with no `pr` fact counts as open), so its head is ignored, and a thread whose PRs are all merged or closed may be gated on any SHA, such as the merge commit. With open PRs, the round's newest SHA must be one open PR's head (the top of a stack), and every other open head must be in the `covers` of every check in the round; so one round covers one stack, and a thread with open PRs that aren't one stack can't pass (the overseer records that as `blocked`, §10.10). An open PR with no head (no `head` fact, or no facts entry at all: never pulled, or its source unverified) is covered by nothing: `gate passed on abc1234, PR acme/widgets#12 head unknown (unverified)`. A round whose SHA is no open head, even with every head covered, is stale too: `gate passed on abc1234, which is no open PR's head`. The PRs are the thread's checkable PR evidence (attached, or owned by branch or join, §10.6). SHAs match when one starts with the other and the shorter has at least 7 characters.

**Confirm and done.** `feedr thread confirm <id>` appends a `confirm` entry (author as for `note`). A session the thread holds as evidence can't confirm it. Nor can anyone confirm a thread with a diff whose current round `done` would refuse (none, gating, failed, blocked or stale by rule 5): the refusal says what's missing (`thread fix-auth can't be confirmed: its gate is gating`), so a confirm always means "close it now". In the threads pane, `c` on a thread (its row or its card) confirms it as `me`, the same check run in the pane: it acts only on a thread in Ready to close that has no confirm since its newest report and whose gate `confirm` would let through, and is hinted on the card (`c confirm`) only then; elsewhere it does nothing. It first shows `Confirm <goal>? y/n` in place of the hints (on the list, under the facts line); `y` writes the confirm, any other key cancels and does nothing else. A refusal (the thread moved on while the question was up) shows in red, and nothing is written. The overseer acts on the confirm as on any other (§10.10). `feedr thread done <id>` appends a `done` report, which is final, and is refused unless, after the newest report: the thread has a passed, not stale current round, if it has a diff (any PR evidence, attached or owned by branch or join (§10.6), a `branch:` tag, or any gate check that named a SHA or diff hash); and there is a confirm. It is also refused while the facts force waiting on me (§10.3: red CI, changes requested, conflicted, a ticket comment for me); that refusal names the reasons as the row does (`CI red · conflicted`). `--force` skips only that facts check: the gate and the confirm are still needed. The refusal says which is missing. `--dry-run` runs the same checks and writes nothing: it exits 0 when `done` would succeed, else non-zero with the refusal.

**Showing it.** `show --json` and `list --json` add `gate`: the newest round, or `null` when the thread was never gated: `{status: "gating"|"passed"|"failed"|"blocked", failed_rounds, current, at, checks: [{check, outcome, sha?, diff_hash?, covers?, report?, reason?, at, by}]}`, one element per check (its newest entry). `show` prints a `gate:` line and one line per check. In the threads pane, a ready-to-close thread with a running check (in a gating round) reads `gating` (yellow if stale; the card says why). A blocked gate reads `gate blocked: <reason>`, and a second failed round `gate failed twice`. The card's Gate section, after Facts, is headed `Gate · <status> · <age> ago` (`failed twice` from the second failed round; `· before the newest report` when the round isn't current), then each check: `✓`/`✗`/`·`, the check, its outcome and SHA (`verify fail on abc1234`), with its reason and report path indented below.

### 10.10 Overseer ([#73](https://github.com/Adroz/herdr-feedr/issues/73))

**Watch.** `feedr thread watch` runs until its stdout closes and prints one JSON object per line, flushed per line. The first line is `{"event": "watching", "threads_dir", "findings_queue"}`. Then:

- `report`: a `report` log entry written after the watch started: `thread`, `at`, `by`, `state`, and `waiting_on`, `progress`, `next`, `evidence`, `reason` when the entry has them. A batch report gives one per thread; `start`, `park` and `done` write reports too.
- `ready_to_close`: follows the `report` line of a report claiming `ready-to-close`: `thread`, `at`, `by`, `sessions` (the thread's attached sessions, `kind:id`, newest first) and `agents` (`[{session, pane_id, status}]`, the live herdr panes of those sessions).
- `confirm`: a `confirm` log entry, with the same fields as `ready_to_close`.
- `agent_status`: a herdr agent whose status is new or changed: `pane_id`, `session`, `status` (`idle`, `working`, `blocked`, `done`, `unknown`), `previous` (`null` for an agent first seen) and `threads` (the live threads holding its session). The first ones after `watching` are herdr's current agents.
- `agent_gone`: an agent that left herdr's agent list: `pane_id`, `session`, `threads`.

Thread events come from watching the threads dir (re-read every 2 s as a backstop), diffed against the log entries already seen, so history from before the watch is never replayed, and other log kinds (`note`, `gate`, …) aren't streamed. A thread missing from one read (a half-written file, say) keeps its count of seen entries, and a read of the threads dir that fails is no news, not an empty dir, so neither replays old `report`, `ready_to_close` or `confirm` events when the thread reads again. When the watch's first read fails, its first good read is taken as history. Agent events come from feedr's herdr event subscription (§7): full resyncs and per-pane pushes, diffed against the last status per pane. With herdr down there are no agent events, and the thread events still stream. The watch never prompts an agent.

**Findings queue.** `[threads] findings_queue` in `config.toml` (a path), else `<threads dir>/findings.md`. The overseer's retros append to it; the human reads it when they choose.

**Overseer skill.** `skills/feedr-overseer/SKILL.md`, shipped and installed with the feed skill (§5). One long-lived Claude session in its own herdr pane follows `feedr thread watch` and:

- on `ready_to_close`, gates that thread alone, in fresh subagents, with the checks from the spec's table: a diff of runnable code gets fresh-eyes and `/verify`, a tests-or-docs diff fresh-eyes only, no diff no checks. CI must be green where there is CI (red is already the human's; pending waits). Each check is recorded with `feedr thread gate` (§10.9), `running` then its outcome. The `/verify` subagent uses the repo's own `verify` skill when the repo has one, else Claude Code's built-in `run` skill (it launches and drives the project's app to see the change working, through a project launch skill or built-in patterns per project type). A change that can't be run at all is recorded `blocked`, with `--reason` saying why, so the thread lands on the human.
- on a fail, sends the findings to the working agent's pane with `herdr agent prompt` (herdr refuses a blocked agent; the overseer then notes it on the thread).
- on `confirm` (except one it wrote itself, whose `by` is its own session: it ran Close then), runs `feedr thread done --dry-run <id>` and stops there, pane open, telling the human why, if it fails. Else it looks the agent's pane up from `herdr agent list` (not the confirm event's older pane id; the newest of the thread's sessions with a live pane). With no pane, it runs `feedr thread done <id>`, closes nothing and notes that no retro ran. If that session holds another thread that is neither done nor parked, it runs `feedr thread done <id>` only, skips the retro, keeps the pane open, tells the human, and keeps the retro as deferred: the session's last Close asks for it too, or, when the last thread is parked instead, the overseer runs that retro alone and closes the pane. Else it runs `herdr agent prompt <pane> "/retro …" --wait`, asking for findings in the thread's scratch dir and the findings queue and saying not to push, open PRs or report during the retro, checks they were written (else saves `herdr agent read` output there), runs `feedr thread done <id>` and, only when that succeeds and the session still holds no other open thread, `herdr pane close <pane>` on that pane. When `done` fails (a report during the retro opens a new round), the pane stays and the overseer tells the human.
- records the SHA rule 5 checks (§10.9): with one open PR, its head, reviewing its diff plus each merged PR of the thread no earlier passed round reviewed; with several open PRs that form one stack (each PR's base is the head branch of the one below, and `git merge-base --is-ancestor` puts every lower head in the top's history), the top's head with `--covers` for each lower head, reviewing the whole stack's diff (a lower head not in the top's history is a failed fresh-eyes check, sent to the agent to rebase the stack); with every PR merged or closed, the newest merge commit; with open PRs that aren't one stack, a `blocked` check asking the human to stack them or move all but one to other threads. It never asks the human to merge code the gate hasn't passed.
- gives the fresh-eyes subagent the current goal, and the first goal too when they differ (§10.1); it says whether the work meets the current goal and whether the change looks like moving the target.
- tells the human once per thread when a thread loses its agent: on `agent_gone` for a session whose thread's newest report claims agent working, or when a thread turns stale by rule 1 (no live session, §10.4). The line names the thread by its goal and suggests parking it or `g` to resume it. Never for a parked, waiting or done thread. It keeps the ids it already told the human about; a new report clears one. It never parks a thread itself.
- never asks an agent for its status, never edits thread files, never focuses a pane.

**Managed overseer.** `[threads] overseer = true` (default false) keeps one overseer pane open; `[threads] overseer_command` (default `claude`) is the agent it runs.

- `feedr thread overseer ensure [--wait S] [--timeout MS]` counts the panes labelled `feedr overseer` in `pane.list`, running or not. With one or more it opens nothing. If one of them has an `agent` whose `agent_status` is `idle` or `done`, and no `feedr thread watch` process runs below that pane's shell (its `shell_pid` from `pane process-info`, walked through `ps`'s pid/ppid table; only a process whose program is `feedr` with the arguments `thread watch` counts, not an agent whose prompt mentions it; an unreadable shell pid or a failed `ps` counts as a watch), the overseer lost its watch to a restart: it sends the reload prompt (see `reload` below) with `herdr agent prompt <pane> <text> --wait --timeout MS` (default 300 000), prints `overseer in <pane> had no watch running: sent the reload prompt`, and fails as `reload` does when herdr refuses or the wait runs out. Otherwise (agent working or blocked, a watch alive, as after a live handoff, or a bare shell) it prints `overseer present in <panes>`. With none it runs `tab create --no-focus --label "feedr overseer" --cwd <dir>` (the threads dir when it exists, else `$HOME`), labels the new pane `feedr overseer` (`pane rename`; a tab's label isn't its pane's), and prints `opened overseer pane <pane> in a new tab`. It then runs the revive pass (§3) for up to `--wait` seconds (default 30), which types the launch line once the new shell is idle. With the overseer off it prints `overseer is off: …` and calls nothing. A pane is the overseer only by its label: feedr can't tell that some other agent is acting as one.
- The startup hook runs `ensure` after `revive-sidebars`, under the same revive lock, so a restored overseer is present before `ensure` counts. When another run holds the lock, the hook skips both; the next herdr start ensures again.
- The launch line is ` exec <command> '<start prompt>'`, the start prompt telling the agent to use the feedr-overseer skill and follow `feedr thread watch`. A restored overseer pane whose `pane.list` entry keeps an `agent_session` of the command's agent (`claude` for `claude …`) gets ` exec <command> --resume '<id>' '<restart prompt>'` instead, the restart prompt telling it to read the skill again and restart the watch. `exec`: when the agent exits, the pane closes, and nothing reopens it until the next `ensure`.
- Revive treats the overseer pane like a sidebar shell (idle-shell check, resend after 3 s unless the screen shows the line, at most 4 sends), except that any cwd counts and a pane herdr lists an `agent` for is skipped. herdr's own `[session] resume_agents_on_restore` can bring the Claude session back first; the pane is then not a shell and revive leaves it alone, and `ensure` sends it the reload prompt once it is idle.
- `feedr thread overseer reload [--timeout MS]` refreshes the installed skills as `feedr skill install` does (both skills), then finds the live overseer: the first pane labelled `feedr overseer` that herdr lists an `agent` in. With none it fails, telling the human to run `ensure`. Else it runs `herdr agent prompt <pane> <text> --wait --timeout MS` (default 300 000), the text telling the overseer to read `~/.agents/skills/feedr-overseer/SKILL.md` again, stop and restart its `feedr thread watch` (the binary may have changed) and reply in one line with what changed. It prints `reloaded overseer in pane <pane>`. When herdr refuses (`agent_blocked`) or the wait runs out (`timeout`, `agent_prompt_stalled`), it prints herdr's error and exits non-zero.
- Focus: `tab create` with `focus: false` keeps the workspace's active tab (checked live, headless, herdr 0.9.3); `pane rename` and `pane run` don't focus.

The skill isn't unit-tested (its effects are the CLI's); `tests/skill.rs` checks every `feedr` line it documents parses, its version stamp, and that its prompts never ask for status.

### 10.11 Priority link ([#74](https://github.com/Adroz/herdr-feedr/issues/74))

**The list.** `[threads] priorities_path` in `config.toml` names the human's priorities list, a markdown checklist. An item names its **slug** with a `{slug}` token right after its checkbox: `- [ ] {ship-v2} Ship v2 of the importer` (marker `-`, `*`, `+` or `1.`; box `[ ]`, `[x]` or `[X]`). The rest of the line is the priority's text. Other lines, and braces anywhere else, give no slug. When two items share a slug, the first wins. feedr only reads the list; nothing writes it.

**Linking.** `feedr thread start … --priority <slug>` and `feedr thread set <id> priority <slug>` link a thread to one priority; `set <id> priority` with no slug clears it. The slug must be in the list when it is set: with no `priorities_path`, or a slug the list doesn't have, the command fails and names the list's slugs, so a thread never names a priority that isn't there. Priority is its own field, apart from tags: a batch tag never counts as a priority. `list --priority <slug>` keeps threads linked to that slug, whether or not the list still has it.

**Showing.** The recall card (§10.2) shows a Priority field after Goal: `<slug> — <text>`, just `<slug>` for an item with no text, or `<slug> — unknown priority` when the list no longer has the slug or doesn't read. That is never an error. `feedr thread show` prints the same as a `priority:` line. The pane re-reads the list each time it reloads the store, and reloads when the list's file changes (a list in a dir that doesn't exist is not watched; the pane still reloads every minute). The groups stay by state: a priority never moves a thread.

### 10.12 Archive and report queries ([#75](https://github.com/Adroz/herdr-feedr/issues/75))

**Finished.** A done or parked thread finished at the time of its final report (the `done` or `park` report).

**Archive.** `feedr thread archive --done-before <YYYY-MM-DD>` moves every live done or parked thread that finished before that date (the date in the report's own offset) into `<threads dir>/archive/`, under the store lock, and prints each id it moved. The **backstop**: each turn of the puller loop (and `puller --once`) archives done and parked threads that finished more than 14 days before now, before it pulls, so it runs even when the pull fails; a failure to archive is warned about, not fatal. Threads in other states are never archived.

**Archived threads.** `show` reads them, with an `archived` line (`"archived": true` in JSON; `false` for a live thread). They take no writes, so no second copy lands in the live dir: `note`, `set` and `attach` fail with `thread <id> is archived; …`, and the verbs that already refuse a final thread (`report`, `park`, `gate`, `confirm`, `done`) fail as before. They keep ownership of their evidence (§10.6), so it never shows as unclaimed and can't be attached to another thread. They are not pulled: `thread pull <id>` refuses one, and the pane, the ticket-board source and CI's deploy look-ups read live threads only. Ids stay unique across the live and archive dirs (§10.1).

**Report queries.** For the weekly report:

- `list --done-since <YYYY-MM-DD>` lists threads whose claimed state is done and that finished on or after that date, from the live and archive dirs both.
- `list --archived` lists archived threads only, in any state (done and parked); `--state` narrows them.
- With `--json`, each element carries `archived` and the whole `log`. In text, an archived thread's line ends `  (archived)`. `--tag` and `--priority` apply as usual.

### 10.13 Stacked placement ([#76](https://github.com/Adroz/herdr-feedr/issues/76))

**Placement.** The threads panel goes in its own pane (`feedr threads`, §10.2) or stacked above the feed in the feed sidebar pane (§3). `[threads] placement` in `config.toml` picks which the feed sidebar starts with: `"pane"` (the default: the feed alone) or `"stacked"`. Any other value is warned about and read as `"pane"`. In the feed sidebar, `t` switches between the stack and the feed alone at runtime, for that run only; the config key is read again at the next start. `feedr threads` ignores `t`. Stacking never calls herdr: it is drawn inside the one pane. The feed sidebar reads, watches and pushes tokens for the threads only once the stack is first shown (at start with `"stacked"`, or at the first `t`), so a feed-only user's sidebar never creates the threads dir. Once started, the panel keeps reloading while hidden.

**Stack.** Top to bottom: the threads panel (§10.2, unchanged), a one-row divider, then the whole feed sidebar (Today, list, Done row, toolbar, status row). The feed's modals still cover the whole pane. The collapsed rail (§3) shows the rail alone; expanding brings the stack back.

**Focus.** One panel has the keys: the feed when the sidebar starts or `t` shows the stack. `Shift+Tab` moves the keys to the other panel, and a left click on a panel focuses it. The divider names the focused panel: `── ▲ threads ──` or `── ▼ feed ──`. Keys go to the focused panel's own map, so `a` creates a feed item when the feed has the keys and is attach (§10.6) when the threads do. `q` quits from either. Mouse events go to the panel under the pointer; a click in the threads panel focuses it, and on the card's back control also goes back to the list (§10.2).

**Divider.** Press on the divider and drag to move it; it moves with the pointer and stays where it is released. Each panel keeps at least 3 rows (threads) and 5 rows (feed) while the pane has room. The position is kept as the threads panel's share of the pane's height, so it survives a resize, `t` hiding the stack, and a restart: it is written on release to `sidebar-state.json` in feedr's config dir (`{"divider": 0.35}`). A missing or unreadable file starts the divider at half the height.

## 11. Probes ([#106](https://github.com/Adroz/herdr-feedr/issues/106))

A **probe** is a command from the human's config that feedr runs on a timer to learn the state of something outside feedr, such as a remote dev box. Each probe is a row at the bottom of the sidebar, and a click on the row can run a **probe action**: a command from the config that changes the probed thing. feedr knows nothing about any one thing: the config names what to run. The row and its clicks were decided in [#107](https://github.com/Adroz/herdr-feedr/issues/107) (variant E of `examples/probe_prototype.rs` on the `prototype/probe-row` branch); the contract in [#108](https://github.com/Adroz/herdr-feedr/issues/108).

### 11.1 Config

`[[probes]]` in `config.toml`, in the order the rows show:

```toml
[[probes]]
name = "devbox"
command = ["~/bin/devbox-probe"]   # argv, no shell
every = 60                          # seconds; default 60, floor 15
timeout = 10                        # seconds; default 10

[[probes.actions]]
name = "start"
command = ["~/bin/devbox", "start"]
when = ["asleep"]                   # the states that offer it
timeout = 900                       # seconds; default 600

[[probes.actions]]
name = "give back"
command = ["~/bin/devbox", "release"]
when = ["asleep", "up", "broken"]
destroys = true
```

- `command` is an argv, run without a shell. A leading `~/` in any element is the home dir. The working dir is the config dir.
- `name` is unique among probes, and an action's `name` is unique within its probe. `when` lists states from §11.2 (`none`, `asleep`, `up`, `broken`); an action is offered only while the probe's state is in its `when`.
- `destroys = true` makes a **destroying action**, which is asked first (§11.5). Every other action is safe.
- A probe or action that doesn't read (no name, an empty command, an unknown state in `when`, a duplicate name) is warned about on stderr and left out; the rest still load. `every` under 15 is read as 15. No `[[probes]]` means no probe rows and no probe runs.
- The config is read again on every tick, so a probe added, changed or removed takes effect without a restart.

### 11.2 What a probe prints

One JSON line on stdout:

```json
{"state": "none"|"asleep"|"up"|"broken", "detail"?: "one line", "since"?: "<RFC 3339>"}
```

- The four states are fixed: `none` (nothing taken), `asleep`, `up`, `broken` (the probe answered, and the thing is unhealthy).
- `since` is when that state began. Without it, feedr uses the time it first saw that state, kept across runs.
- A non-zero exit, a run killed at `timeout`, no line, or a line that isn't this JSON (an unknown `state` included) is **no answer**. Its reason is the last non-empty line of stderr, else `timed out after 10s`, `exit 3`, or `bad output`.
- **A probe must be cheap and must not change what it looks at.** feedr can't enforce this: it runs what the config says. A probe that wakes an idle machine to ask it whether it is asleep keeps it awake for ever. Ask whatever manages the thing (its cloud API, a control plane, a cached status) instead of the thing itself. A read-only example, which never connects to the box:

  ```sh
  #!/bin/sh
  # Ask the provider, not the box: listing instances never wakes one.
  s=$(mycloud instances show devbox --format '{{.status}}' 2>&1) || { echo "$s" >&2; exit 1; }
  case "$s" in
    running)  echo '{"state":"up"}' ;;
    stopped)  echo '{"state":"asleep"}' ;;
    "")       echo '{"state":"none"}' ;;
    *)        echo "{\"state\":\"broken\",\"detail\":\"provider says $s\"}" ;;
  esac
  ```

### 11.3 Who runs probes

The **puller process** (§10.3), on a thread of its own with its own cadence, outside the GitHub loop, so a stuck `gh` call never stalls a probe. It runs whether or not `[threads]` is set up. It shares the puller's one-instance lock, its start by the `[[startup]]` hook, and its exit when herdr is gone. `thread puller --once` runs no probes.

- Each probe runs every `every` seconds and is killed at `timeout`. Runs of one probe never overlap: a tick that finds the last run still going is skipped. Probes run one after another or side by side as the build likes, but one slow probe never delays another past its `every`.
- Probes keep running while an action runs. The row shows the action until it ends.
- Each tick also checks for a dead action (§11.6).

**State file.** `<config dir>/probes/state.json`, written by the probe thread and by `feedr probe` (§11.6). Every write reads it fresh, changes its part, and renames a temp file over it, under `probes/state.json.lock` (as §6). Its shape is a contract, since tests seed it:

```json
{
  "probes": {
    "<name>": {
      "probed_at": "<RFC 3339>",
      "answer"?: {"state", "detail"?, "since", "answered_at"},
      "no_answer"?: {"reason", "at"}
    }
  },
  "running"?: {"probe", "action", "began_at", "by"},
  "failed"?: {"probe", "action", "reason", "at", "by"}
}
```

`probed_at` is the last run that ended, answered or not. `answer` is the last answer and stays after a no answer, so the drawer can say when the probe last answered. `no_answer` is set by a run that gave no answer and cleared by one that answered. A probe removed from the config is dropped from the file. A file that doesn't read is warned about and treated as empty.

**A dead runner.** When a probe's `probed_at` is older than 3×`every` (or it has no entry), the row shows **no answer**: `not probed for 4m` (`not probed yet`). This is how the sidebar learns the puller is down.

### 11.4 The row

One row per probe, directly above `Done (n)`. Bottom of the sidebar, top to bottom: probe rows, Done, toolbar, status line. In the stack (§10.13) they sit in the feed panel in the same place.

`<glyph> <name> <right text>`. The right text is kept whole and the name is cut with `…`, but the name keeps at least 6 columns: when both don't fit, the right text drops to its short form. Ages are compact (`3h`, `2d`); counts are `m:ss`.

| The row shows | Glyph | Right text (short form) |
|---|---|---|
| none | `◌` muted | `none` |
| asleep | `○` grey | `asleep 3h` (`asleep`) |
| up | `●` green | `up 2h` (`up`) |
| broken | `✗` red | `broken` |
| no answer | `?` yellow | `no answer` (`?`) |
| an action running | spinner, yellow (red for a destroying action) | `start 1:23` (`1:23`) |
| an action failed | `!` red | `start failed` (`failed`) |

An action running or failed on that probe wins over its state; no answer wins over a state. The age is from `since`. A running action looks the same on the row whichever sidebar began it.

**The rail.** The collapsed rail (§3) shows one glyph per probe, in the same colours, stacked directly above `»`. A click anywhere on the rail still only restores the width.

### 11.5 Clicks and the drawer

- **A lone safe action runs at once.** When the row is settled (no action running on it, no failure shown, not no answer), offers exactly one action, and that action is safe, a click on the row runs it (§11.6). The glyph becomes a spinner and the right text counts up.
- **Anything else opens the drawer** in place under the row, pushing the list up. A click on the row again closes it. One drawer is open at a time. Its lines are indented two columns:
  - **settled**: the detail, wrapped, then one line per offered action in config order: `▸ start`, `▸ give back…` (a destroying action ends in `…`). A probe offering no actions shows only its detail.
  - **an action running**: `running <action> 1:23`, then `begun here` or `begun in another sidebar`. There is no cancel.
  - **an action failed**: `<action> failed: <reason>`, wrapped, in red, then `▸ retry <action>` and `▸ dismiss`. In the sidebar that began it (`by` is its own pane id), the drawer opens by itself when the failure appears.
  - **no answer**: the reason and when the probe last answered (`last answer 12m ago`, or `never answered`), in yellow. No actions.
- **A destroying action is asked in the drawer.** `▸ give back…` swaps the drawer's lines for `Give back <name>? It is destroyed. Work on it is lost.` (the action's name, capitalised), then `▸ yes, give back`, then `▸ keep it`. `keep it` is the last line, where `▸ give back…` was, so a second click in the same place keeps the thing. A click on `yes` within half a second of the question appearing is ignored. Closing the drawer, or the state moving out of the action's `when`, drops the question.
- **One action at a time, across every sidebar.** While any action runs, a click on an action (on a row or in a drawer) does nothing to the thing and the status line reads `busy: <action> on <probe> is running. One action at a time`. Opening and closing drawers still works.
- **Dismiss** clears the failure for every sidebar (§11.6).
- A sidebar outside herdr has no pane id; it begins actions with `--by` left out, and never counts one as begun here.

A consequence: a taken thing that is asleep offers start and give back, so starting it is two clicks: open the drawer, then start.

### 11.6 Running an action

The sidebar never runs an action itself. A click spawns a detached (`setsid`, no stdin, output to `/dev/null`) `feedr probe act <probe> <action> [--by <pane id>]` and returns at once. That command:

1. Takes `<config dir>/probes/action.lock` without waiting. If it is held, it exits 1 with `busy: <action> on <probe> is running. One action at a time` (the sidebar shows the same words without waiting for it, from `running` in the state file).
2. Checks that the probe and action exist and that the probe's current state offers the action; if not, it exits 1 and changes nothing (the click raced a state change).
3. Writes `running` and clears `failed`, then runs the action's command with stdout and stderr to `probes/<probe>.log` (overwritten each action), killed at its `timeout`.
4. Exit 0: clears `running`, then runs the probe once at once and writes its result, so the row moves on without waiting for the next tick. Otherwise it clears `running` and writes `failed` with the reason: the last non-empty line of stderr, else `timed out after 15m` or `exit 3`.

`feedr probe dismiss <probe>` clears `failed` when it is on that probe. Both subcommands are hidden: they are the sidebar's machinery and not for agents, since an action can destroy what it acts on.

**A dead action.** If `feedr probe act` dies before step 4 (killed, crashed, the machine slept through its timeout), its lock is released but `running` stays. On each tick the probe thread tries `action.lock` without waiting; when it gets the lock and `running` is set, it replaces `running` with `failed`, reason `ended without a result (see probes/<probe>.log)`, and lets the lock go. It shows like any failure: retry or dismiss.

**The sidebar** watches `probes/state.json` as it watches the feed, and redraws on change and once a second while a count is shown.
