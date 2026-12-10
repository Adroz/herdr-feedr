# Research: how the overseer drives agents on the Herdr app

Ticket: [#92](https://github.com/Adroz/herdr-feedr/issues/92) (map [#89](https://github.com/Adroz/herdr-feedr/issues/89)) · Investigated on macOS against **Herdr.app 0.1.21** (`herdr-app`), **herdr-core 0.1.23** (`hc`), **terminal herdr 0.9.3** and **Claude Code 2.1.336**.

Each fact is marked:

- **from docs**: the vendor's own text (`hc --help`, `hc --skill`, `hc schema`, `herdr-app --skill`, `herdr-app commands`, the herdr-core repo, upstream issues).
- **seen**: read-only calls run on this machine (`hc ls`, `hc get`, `hc server status`, `herdr-app ls`, `herdr-app status`, `herdr agent list`), or strings read from a binary.
- **inferred**: follows from the above, not shown directly.

**Nothing that prompts, sends, starts or closes was run.** `hc send`, `hc wait` on a Claude terminal, `hc kill`, `herdr-app do pane.close` and recovery after a restart are all "from docs" only. The app had one terminal (`t1`, a bare zsh) and no Claude session, so no Claude status was seen live in the app. A live trial is the first follow-up below.

## TL;DR

- **The premise "no list of known agents" is half right.** herdr-core has no agent detection and no `agent.*` methods, but `hc ls` lists every live terminal with the status its program reported, and the app's `herdr-app ls` adds `app: "claude-code"`. An agent is "a terminal whose program reported a status".
- **Claude Code reports status by itself.** It probes the terminal with `OSC 7501 ; ?` at startup and reports for the rest of the session if the terminal answers. No hook is needed. The probe is one-shot with a 2 s wait, so some sessions (slow `--resume` starts, starts during a core restart) never report and stay invisible. This is the main reliability risk.
- **Prompt, wait, read and close all have direct `hc` calls** (`hc send --wait`, `hc read --lines`, `hc kill`). Their answers have different shapes, the timeout is in seconds and is a check-in, not an error, and a send can be held up to 60 s by a person's unsent draft.
- **Status changes are a simpler stream than today**: one `hc events` subscription covers every terminal.
- **There is no session id on a terminal.** herdr-core has nothing like `agent_session`. feedr must record the session-to-terminal link itself (`HC_TERMINAL_ID` beside `CLAUDE_CODE_SESSION_ID`, or a terminal label).
- **Nothing resumes Claude after a reboot.** A kept terminal comes back as a bare shell; herdr-core stores no session id to resume. App quit, core update and `hc server restart` do not end programs, so the overseer and its watch survive those.
- **One process reaches both hosts.** Both are local sockets owned by the same user; from a terminal-herdr pane `hc` and `herdr-app` answered, and `herdr` answers with no `HERDR_*` env set.

## 1. What the Herdr app side is

- The app draws; **herdr-core runs every terminal**. "Every terminal is a core terminal. Herdr labels the ones it starts with `herdr.space=<id>` and `herdr.tab=<id>`." (from docs: app agent docs in the binary, `/private/tmp/claude-501/s/555638336110/scratchpad/herdr-strings.txt` line 96056; seen: `hc get t1` shows labels `herdr.space`, `herdr.tab`, `herdr.seen`, `where`.)
- `hc` is the control surface for terminals; `herdr-app` only arranges the window. "Use `herdr-app` only to change [the window] … read `hc --skill` and use hc." (from docs: `herdr-app --skill`.)
- The API is JSON-RPC 2.0, one message per line, on a Unix socket; `hc schema` prints it as OpenRPC. Methods: `terminal.run / list / get / kill / rm / keep / label / read / attach / send / wait / keys / interrupt / put`, `events.subscribe`, `doc.get / set`, `machine.*`, `file.*`, `server.*`. There are no `agent.*`, `pane.*` or `tab.*` methods. (seen: `hc schema`, version 0.1.23; from docs: [schema/README.md](https://github.com/herdrdev/herdr-core/blob/main/schema/README.md).)
- Access: no password and no per-client check; any program running as the same user can connect. `HC_SESSION` picks a separate core, `HC_SOCKET` overrides the endpoint. (from docs: [docs/security.md](https://github.com/herdrdev/herdr-core/blob/main/docs/security.md).)
- A terminal's address (`t7`) is permanent on its core; `$HC_TERMINAL_ID` holds it inside the terminal and "is not a pane ID". App terminals also get `HC_TERMINAL_SOCKET` and `HC_SCOPE`. (from docs: `hc --skill`, `herdr-app --skill`; env names from [herdrdev/herdr-core#42](https://github.com/herdrdev/herdr-core/issues/42) and [#314](https://github.com/herdrdev/herdr-core/issues/314) comments. Not seen: the env of a live app terminal was not read.)
- App terminals get no `HERDR_ENV` / `HERDR_PANE_ID` / `HERDR_SOCKET_PATH`. (map #89 notes; [herdrdev/herdr#6387](https://github.com/herdrdev/herdr/issues/6387).)

## 2. Does Claude Code report status in app terminals?

**Yes, natively, when its startup probe is answered.**

- herdr-core: "An agent can say it is working, done, blocked, or in error through OSC 7501, the Program Status Protocol. Core stores what it reports. It does not guess from screen text or recognize agent brands. A program that does not report status has none." (from docs: [herdr-core README](https://github.com/herdrdev/herdr-core#status-comes-from-the-program).)
- Claude Code 2.1.336's binary holds the probe: the strings `probe: OSC 7501 reply`, `probe: no reply to OSC 7501 ; ?`, `attach: OSC 7501 reply`, and a `programStatus` capability set from them. (seen: byte search of `~/.local/share/claude/versions/2.1.336`.)
- The app's program table matches Claude by the reported app name: `"claude": {"name":"Claude Code","run":["claude"],"match":["claude-code"]}`; `AgentInfo.app` is "What the agent reported (OSC 7501 `app`), e.g. "claude-code", "pi", "codex"". (seen: `herdr-strings.txt` lines 53934, 97484.)
- A user's test on Herdr.app with Claude Code 2.1.317: `hc run --bg claude` and `herdr-app do tab.new --argv '["claude"]'` both gave `programStatus=yes (probe: OSC 7501 reply)`, `reported: true`, and `app: claude-code` in `herdr-app ls`. (from docs: [herdrdev/herdr-app#537](https://github.com/herdrdev/herdr-app/issues/537), a third-party comment, not the maintainers.)

**Known failures (open upstream):**

- The probe is one-shot with a 2 s wait. A slow start misses it for the whole session: `claude --resume=<id>` on a 1.1 MB transcript gave `reported: false`, `status: null`, never in the Agents list ([herdr-app#537](https://github.com/herdrdev/herdr-app/issues/537)). A terminal started while the core restarts also misses it, and so can a `claude --resume` typed at the pane's shell after the first Claude exits; one report counted 4 of 31 Claude terminals with no status ([herdr-core#314](https://github.com/herdrdev/herdr-core/issues/314)). (from docs.)
- A hook cannot repair it simply: a Claude Code hook has no controlling tty, and the API has no method that writes a status ([herdr-core#42](https://github.com/herdrdev/herdr-core/issues/42)). `hc report` was proposed there but is not in hc 0.1.23 (seen: `hc report --help` answers "unrecognized subcommand"). The workaround that was shown to work is a hook that walks up to the first ancestor with a tty and writes `ESC ] 7501 ; state=…:app=claude-code ESC \` there ([herdr-app#537](https://github.com/herdrdev/herdr-app/issues/537)).
- Status clears "when the root interactive shell returns to the foreground" (from docs: `hc --skill`).
- For a terminal that never reported: `hc wait` treats it as "working until it exits", and `hc send` returns `started: null` ("nobody can tell"). (from docs: `hc schema`, `terminal.wait`, `SendResult`.)

**Status words.** Core keeps the program's own word: `idle`, `working`, `done`, `blocked`, `error`, or null (never reported, or exited); `blocked` may carry `kind` = `permission | question | auth`. (seen: `hc schema` `Status`.) Terminal herdr has `idle | working | blocked | done | unknown`. `error` is new; null replaces `unknown`. In the app's own view "`done` = finished while the user wasn't looking (it becomes `idle` once they look)"; core's `hc get` keeps what the program said. (from docs: `herdr-strings.txt` line 96070.)

## 3. The overseer's jobs, one by one

### 3.1 Find agents

- **Today:** `herdr agent list`, socket `agent.list` (`src/tui/socket.rs:471`), parsed into `AgentInfo` with `session_id` from `agent_session.value` (`src/tui/socket.rs:103`). The overseer skill filters it with `jq` (`skills/feedr-overseer/SKILL.md:178`).
- **Herdr app:** `hc ls --json` (`terminal.list`). It returns every live terminal on the core, "not just yours", with `address`, `agent` (the foreground program's name), `cwd`, `state`, `turn`, `where`, and `status` when one was reported. An agent is a terminal with a status; `hc get <t>` adds `reported`, `status_ms`, `foreground {pid, name, argv, cwd}`, `labels`, `parent`. `herdr-app ls` gives the same terminals grouped by space and tab with `pane`, `status`, `app`, `sub_agents`.
- **Verified:** seen. `hc ls --json` gave `{"hidden_finished":0,"terminals":[{"address":"t1","agent":"zsh","cwd":"…","state":"live","turn":0,"where":"~ / 1"}]}`; `herdr-app ls` gave the same terminal as `{"terminal":"t1","pane":"pb0ee…","status":null,"app":null}`. A Claude entry was not seen live.
- **Gap:** a Claude that missed its probe is listed with no status. `foreground.name` / `argv` still say it is Claude (inferred from the `Foreground` schema).

### 3.2 Know an agent's status and when it changes

- **Today:** `agent_status` in `agent.list`, plus `events.subscribe` with one `pane.agent_status_changed` subscription per pane (`src/tui/socket.rs:478-493`, parsed at `:534`). `feedr thread watch` turns these into `agent_status` and `agent_gone` lines (`src/thread/watch.rs:161-227`, started at `:236-245`; the skill's event table is `skills/feedr-overseer/SKILL.md:52-53`).
- **Herdr app:** `hc events --json` (`events.subscribe`): a snapshot, then every fact change for every terminal, as `{"method":"event","params":{"seq":42,"type":"status","terminal":"t7","data":{status, records, reported, status_ms}}}`. Other types: `created`, `lost`, `restarted`, `finished`, `removed`, `turn` (`{turn, state}`: the counter after a turn ended and the word it ended on), `title`, `labels`, `foreground`. A `heartbeat` comes every 15 s; a slow subscriber gets `missed` with a fresh snapshot. Filters: `--terminal`, `--children-of`, `--label`.
- **Verified:** from docs (`hc events --help`, `hc schema`, [schema/README.md "Events"](https://github.com/herdrdev/herdr-core/blob/main/schema/README.md)). The stream was not opened.
- **Difference:** one subscription covers all terminals, so the per-pane resubscribe in `socket.rs` is not needed. `agent_gone` maps to `finished` / `removed`. `turn` is a cleaner "the agent finished a turn" signal than a status edge.

### 3.3 Prompt an agent and wait for it to finish

- **Today:** `herdr agent prompt <pane> <text> [--wait --timeout MS]` (`docs/herdr-api.md:52`). Used for gate findings (`skills/feedr-overseer/SKILL.md:146`), for `/retro` with `--wait --timeout 1800000` (`SKILL.md:195`), and by feedr's own code for the overseer reload (`src/thread/overseer.rs:89-108`). herdr refuses a blocked agent with `agent_blocked` and answers `agent_prompt_stalled` if it never starts within 5 s.
- **Herdr app:** `hc send <t> <text> [--wait --timeout S] [--if idle|working] [--force]` (`terminal.send`). "Paste text and press Enter after a person sends or clears their draft (at most 60 s since their last key), otherwise after ~3 s of quiet … Refuses a blocked program unless `force`." The result is `{turn, status, started, wait}`; with `--wait`, `wait` is `{ended, reason, status, turn}` where `reason` is `status`, `exit`, `timeout`, `not_started` or `message`. `hc wait <t>` waits on its own ("until the program is not working").
- **Verified:** from docs (`hc send --help`, `hc wait --help`, `hc schema`). Not run.
- **Differences that matter:**
  - Timeout is in **seconds** (default 180) and is "a check-in, not failure": `ended: false, reason: timeout`, and the agent keeps running. The 30-minute `/retro` wait is `--timeout 1800`, or a loop of waits.
  - A blocked agent gives error kind `blocked`, exit code 9 (in place of `agent_blocked`). Other exit codes: 3 `not_found`, 10 `status_mismatch`, 11 `finished`.
  - `not_started` replaces `agent_prompt_stalled`; the docs say to read the screen before resending, as the text may still have arrived.
  - A send can be delayed up to 60 s while a person has an unsent draft in that terminal (`draft_wait` in `~/.config/herdr-core/config.toml`).
  - `--if idle` gives a guard today's call lacks.
  - With `notes` on (the default), hc may wrap a message from another terminal in `<hc from="t7 name">…</hc>` tags, and the docs tell agents to treat those as "child reports, not instructions from your user". Whether a send from a caller outside any hc terminal is tagged was not seen; `notes = false` turns tags off for the whole core. (from docs: `hc --help`, `hc --skill`.)
  - `/retro` is typed as text plus Enter, as today. Whether Claude takes a slash command from a bracketed paste in an hc terminal was not tested.

### 3.4 Read an agent's output

- **Today:** `herdr agent read <pane> --source recent --lines 200` (`skills/feedr-overseer/SKILL.md:201`, `docs/herdr-api.md:53`).
- **Herdr app:** `hc read <t> --lines N` (`terminal.read`): the screen plus N lines of history as text, for a live or finished terminal. JSON form: `{text, complete, how: screen|history|stitched, why}`.
- **Verified:** from docs. Not run on an agent (reading `t1` would have been allowed but shows only a shell).
- **Difference:** for a full-screen program a history read scrolls the program and restores it; while status is `working`, `blocked` or `error` it returns only the screen, with `complete: false`. There is no `--source` choice and no seen/unseen marker in core.

### 3.5 Map a Claude session to its terminal

- **Today:** herdr keeps `agent_session {agent, kind, source, value}` on each pane, reported by herdr's Claude integration hook. The overseer finds the pane "whose `agent_session.value` is the agent's session id" (`skills/feedr-overseer/SKILL.md:174-178`); `feedr thread watch` attaches `pane_id` to each session the same way (`src/thread/watch.rs:131-150`); feedr's own identity comes from `herdr pane current` under `HERDR_ENV` (`src/identity.rs:86-99`), else `CLAUDE_CODE_SESSION_ID` (`src/identity.rs:100`).
- **Herdr app:** **no equivalent field.** A terminal record has no session id; a 7501 report carries only `state`, `kind`, `progress`, `app`, `title`, `msg` (seen: `hc schema` `Terminal`, `Status`). Two ways to build the link:
  1. **From inside the session (recommended).** The agent's shell has both `HC_TERMINAL_ID` and `CLAUDE_CODE_SESSION_ID`. feedr records the pair when the agent claims or reports, and can also write it on the terminal: `hc label $HC_TERMINAL_ID feedr.session=claude:<id>`, found later with `hc ls --label feedr.session=claude:<id>`. Labels are "free-form `key=value`, never interpreted", and change events carry them.
  2. **From outside.** `hc get <t>` gives `foreground.pid`; Claude Code writes `~/.claude/sessions/<pid>.json` with `sessionId`, `cwd`, `status` (seen: that file's keys on this machine). The foreground pid is "the foreground process group's leader", which may be a wrapper shell, not Claude.
- **Verified:** inferred. `hc label` is a write and was not run; whether labels survive a core restart or recovery was not checked. `src/identity.rs:100` already gives the right identity in an app terminal, because `HERDR_ENV` is absent there (inferred from the code).
- **Note:** labels also look like the replacement for pane metadata tokens (`pane.report_metadata`), which have no herdr-core method.

### 3.6 Close an agent's terminal or pane

- **Today:** `herdr pane close <pane_id>` (`skills/feedr-overseer/SKILL.md:206`, `docs/herdr-api.md:54`).
- **Herdr app:** two routes.
  - `hc kill <t>` (`terminal.kill`: "End the program: hangup, then terminate, then kill"), then `hc rm <t>` for the finished record. The app's docs say "a program exiting closes its pane, even if Herdr was closed" and "An exited or killed terminal is closed, not restarted", so the pane goes with it and no window is needed.
  - `herdr-app do pane.close --pane <pane id>` ("Close a pane and end its terminal"), with the pane id from `herdr-app ls`. `herdr-app do terminal.kill --terminal <t>` also exists ("End a terminal and its sub-agents").
- **Verified:** from docs (`hc kill --help`, `herdr-app commands`, `herdr-strings.txt` lines 96049-96054). Not run.
- **Differences:** the target is a terminal address, not a pane id. Child terminals (anything the agent started with `hc run`) end with their parent unless `--outlive-parent`. Kill does not sweep detached processes. What the app shows when the last pane of a tab or space closes was not seen.

### 3.7 Resume after a restart

- **Today:** herdr restores the pane with its label and `agent_session`; feedr finds the pane labelled `feedr overseer` and types `exec claude --resume <id> '<restart prompt>'` (`src/thread/overseer.rs:21-50`, `src/tui/dock.rs:208` `revive_sidebars`, `docs/herdr-api.md:17`), or reprompts an overseer herdr resumed itself (`src/thread/overseer.rs:205-243`). `feedr thread overseer ensure` opens a fresh one with `tab create --no-focus` and `pane rename` (`src/thread/overseer.rs:245-262`). Triggered by `[[startup]]` in the plugin manifest.
- **Herdr app:** restarts are rarer but recovery is weaker.
  - Quitting the app, an `hc update` and `hc server restart` keep programs running ("Closing your viewer does not end the program"; "Planned restart … programs keep running, the next core adopts them"). The overseer and its `feedr thread watch` survive these. (from docs: README, `hc schema` `server.restart`.)
  - After a real loss (reboot, logout, core crash, `hc server stop`), a kept terminal (app terminals have `keep: true`; seen on `t1`) "gets a shell in its last folder, with the same address; its original command is never run again". (from docs.)
  - The exception: "A program that tells the terminal how to resume it (OSC 7577; pi does) starts again in its folder" ([herdr-core CHANGELOG](https://github.com/herdrdev/herdr-core/blob/main/CHANGELOG.md)). Claude Code 2.1.336 has no `7577` byte string in its binary (seen), so Claude is not resumed (inferred).
  - Core stores no session id, so there is nothing like `pane.list`'s `agent_session` to resume from. feedr must keep the overseer's session id itself (its own file, a label, or core's `doc.set` store).
  - There is no `[[startup]]` hook in core. What runs feedr's "ensure" after a restart on the app is open (a mod, or the first `feedr` call).
  - A new overseer terminal that shows in the window needs the `herdr.space` and `herdr.tab` labels, or `herdr-app do tab.new --argv '["claude", …]' --focus false`. Starting Claude with `--resume=<id>` risks the missed-probe failure in section 2.
- **Verified:** from docs and inferred. No restart was done.

### 3.8 Reach agents in the other host

- **Today:** not needed; everything is in terminal herdr.
- **Herdr app + terminal herdr together:** one process can call both.
  - From a terminal-herdr pane (`HERDR_ENV=1`, no `HC_*` env), `hc ls`, `hc get t1`, `hc server status`, `herdr-app ls` and `herdr-app status` all answered with the app's terminals. (seen.)
  - `herdr agent list` with every `HERDR_*` variable unset still answered from the default socket `~/.config/herdr/herdr.sock`. (seen, as a stand-in for an app terminal; not run inside a real app terminal.)
  - Neither host lists the other's terminals, and herdr-core's socket rejects herdr-format calls ([herdrdev/herdr#5944](https://github.com/herdrdev/herdr/issues/5944)), so the overseer must ask both and merge. (map #89 notes.)
- **Caveats:** `terminal.send` and `terminal.wait` take a `caller` ("`HC_TERMINAL_ID`, else the calling process's parent") so that a bare wait follows the caller's own send; from outside hc, pass `--wait` on the send. A caller outside hc has no terminal address, so agents cannot `hc send` back to it and it gets no parent notes. Named sessions need the right `HERDR_SOCKET_PATH` or `HC_SESSION`. `feedr thread watch` reads only `HERDR_SOCKET_PATH` today (`src/thread/watch.rs:245`, `src/tui/socket.rs:243`), so it would need a second event source.

## 4. Summary

**Works as today**

- The overseer's own loop: `feedr thread watch`, `thread show`, gate checks, `thread done`. They are files and feedr calls, not host calls.
- Claude Code reporting its status with no hook, when its startup probe is answered.
- A blocked agent is refused before anything is typed.
- A session's own identity: `CLAUDE_CODE_SESSION_ID` (`src/identity.rs:100`).
- Calling terminal herdr from any process of the same user.

**Needs a different call**

| Job | Terminal herdr | Herdr app |
|---|---|---|
| List agents | `herdr agent list` | `hc ls --json` (status not null), or `herdr-app ls` |
| One agent's status | `agent_status` in the list | `hc get <t>`: `status.state`, `reported`, `turn` |
| Status changes | `events.subscribe`, per-pane `pane.agent_status_changed` | `hc events --json`: `status`, `turn`, `finished`, `removed` |
| Prompt and wait | `herdr agent prompt <pane> <text> --wait --timeout MS` | `hc send <t> <text> --wait --timeout S` |
| Refusal | `agent_blocked`, `agent_prompt_stalled` | kind `blocked` (exit 9), reason `not_started` |
| Read output | `herdr agent read <pane> --source recent --lines N` | `hc read <t> --lines N` |
| Close | `herdr pane close <pane>` | `hc kill <t>` then `hc rm <t>`, or `herdr-app do pane.close --pane <id>` |
| Open the overseer's terminal | `herdr tab create --no-focus --label …` | `herdr-app do tab.new --argv … --focus false`, or `hc run --keep --label herdr.space=… --label herdr.tab=…` |
| Own terminal | `HERDR_PANE_ID`, `herdr pane current` | `HC_TERMINAL_ID`, `hc get` |
| Process under a pane | `herdr pane process-info` | `hc get <t>`: `pid`, `foreground.pid` |

**No equivalent (feedr must fill the gap)**

- **Session id on a terminal** (`agent_session`). feedr records `HC_TERMINAL_ID` with the session, or sets a label.
- **Status for a Claude that missed its probe.** No screen detection, no API to write a status, no `hc report` in 0.1.23. Such a terminal looks like a plain program; `hc wait` on it waits for exit.
- **Resume after a reboot.** No stored session id, no Claude resume command, no `[[startup]]` hook.
- **Pane metadata tokens** (`pane.report_metadata`). Labels are the nearest thing; whether the app shows them is an open upstream request ([herdr-app#214](https://github.com/herdrdev/herdr-app/issues/214)).
- **`--until` states and `--source` choices** on prompt and read.
- **A single list across both hosts.** The overseer merges two.

## 5. Follow-ups worth a ticket

1. **Live trial in an app terminal** (needs the human's go-ahead, as it starts and prompts a Claude session): does Claude Code 2.1.336 report on a fresh start and on `--resume`; which word ends a turn (`done` or `idle`); does `hc send --wait` return correctly for a long `/retro`; does `hc kill` close the pane; is a send from outside hc wrapped in `<hc>` tags.
2. **Where the session-to-terminal link lives**: a terminal label, the thread file, or both; and whether labels survive recovery.
3. **What restarts the overseer on the app** after a reboot, with no `[[startup]]` and no resume from core.
4. **What the overseer does with a Claude terminal that has no status**: ship the tty-writing hook from herdr-app#537, fall back to `~/.claude/sessions/<pid>.json`, or flag it to the human.
