# Research: which Herdr app calls replace each herdr call feedr makes

**Ticket:** [#91](https://github.com/Adroz/herdr-feedr/issues/91) (part of map [#89](https://github.com/Adroz/herdr-feedr/issues/89))
**Versions investigated:** Herdr app `herdr-app 0.1.21`, herdr-core `hc 0.1.23`, terminal herdr `0.9.3`, all installed side by side on macOS. herdr-core was already installed (`~/.local/bin/hc`), so nothing was installed for this research.

**How it was checked.** Read-only only: `herdr-app --help`, `--skill`, `commands`, `ls`, `status`; `hc --help`, `--skill`, `schema`, `ls`, `get t1`, `<cmd> --help`; the files the app writes to `~/.config/herdr-app/`; the core's state files; the herdr-core and herdr-app repos. **No command that changes layout, focus, text or terminals was run**, so every `herdr-app do …`, `hc send`, `hc run` and `hc label` below is from the docs and not exercised. The only app terminal live during the research was a plain `zsh` (`t1`): no agent was seen reporting status under herdr-core.

**Sources** (short keys used in the tables)

| Key | Source |
|---|---|
| `d.ts` | `~/.config/herdr-app/herdr.d.ts`, the mod API, rewritten by the app on every start (the repo copy is <https://github.com/herdrdev/herdr-app/blob/HEAD/api/herdr.d.ts>) |
| `guide` | `~/.config/herdr-app/AGENTS.md`, the app's installed guide (rewritten on every start) |
| `app-skill` | `herdr-app --skill` |
| `cmds` | `herdr-app commands` (JSON: every command, its arguments, what it does) |
| `hc-skill` | `hc --skill`; `hc-help` is `hc --help` and `hc <cmd> --help` (same text as <https://github.com/herdrdev/herdr-core/blob/master/docs/commands.md>) |
| `schema` | `hc schema` (OpenRPC; same as <https://github.com/herdrdev/herdr-core/blob/master/schema/hc.openrpc.json>) |
| `api` | <https://github.com/herdrdev/herdr-core/blob/master/schema/README.md> (connection, events, documents, status) |
| `run.rs` | <https://github.com/herdrdev/herdr-core/blob/master/crates/herdr-core/src/api/run.rs> and `client.rs` beside it |
| `sec` | <https://github.com/herdrdev/herdr-core/blob/master/docs/security.md> |
| `#5944`, `#6387` | <https://github.com/herdrdev/herdr/issues/5944>, <https://github.com/herdrdev/herdr/issues/6387> |
| `live` | read-only output on this machine (`hc get t1`, `herdr-app ls`, `herdr-app status`, `~/.local/state/herdr-core/default/*.json`) |

**Evidence tags:** **D** = from docs. **S** = seen in the app (read-only output or a file on this machine). **I** = inferred, not stated anywhere and not run.

---

## TL;DR

Almost every call has a replacement, but few are a one-for-one rename. The work splits in three:

- **Agent and terminal calls map well to `hc`** (list, read, prompt and wait, process info, events, kill). The event stream is simpler: one subscription carries every terminal's status.
- **Window calls map to `herdr-app do <command>`** (CLI) or `run(command, args)` (mod): focus, new tab with an agent, split, close, rename, zoom. `tab.new` takes `argv`, `task` and `focus: false`, so "new tab + start agent" is one call.
- **About a third of the calls go away**, because the sidebar is a mod and not a pane: the edge dock (swap, neighbor, resize, layout export, split ratio), auto-dock on `tab.created`, revive after restart, `server.stop`, the title marker and the reload script.

One real hole: **a herdr-core terminal does not know its agent's session id.** Terminal herdr gives `agent_session.value` on every pane; herdr-core gives only `status.app` (for example `claude-code`). feedr joins feed items, threads and claims to panes by that id, so feedr must write the join itself (a label on the terminal, set from the session's own environment). Two smaller holes: nothing runs at start-up while the window is closed, and the resume command a program reports is private to the core.

---

## What changes underneath

| | Terminal herdr | Herdr app |
|---|---|---|
| Who owns terminals | `herdr server` | herdr-core (`hc`), a separate product. The app is one client of it (`guide` "Two programs", D) |
| Who owns layout | `herdr server` | the app; the tree of spaces, tabs and splits is a JSON document named `herdr-app` kept in the core (`guide` "The model"; `live`: `docs.json`, S) |
| Ids | workspace `w1`, tab `w1:t2`, pane `w1:p7`; a pane is the terminal | space `sp…`, tab `tb…`, pane `p…`, **terminal `t7`**. A pane shows a terminal; they have different ids. "Your terminal address is `$HC_TERMINAL_ID`; it is not a pane ID" (`app-skill`, D; `live`, S) |
| Socket | `~/.config/herdr/herdr.sock`, `{"id","method","params"}` per line | `~/.local/state/herdr-core/default/default.sock`, JSON-RPC 2.0 per line (`api`, `sec`, D; `live`, S). It rejects herdr-format calls (`#5944`, D) |
| Window CLI | `herdr pane/tab/agent …` | `herdr-app ls/status/commands/do`; `ls` and `do` need a running window (`app-skill`, D) |
| Agent status | herdr's integrations (`pane report-agent`), plus detection | only what the program reports through OSC 7501: `idle`, `working`, `done`, `blocked`, `error`. "It does not guess from screen text or recognize agent brands" (herdr-core README, `hc-skill`, D) |
| Extension | plugin: manifest, panes, actions, event hooks, startup hook | mod: JavaScript in `~/.config/herdr-app/mods/<name>/` (`main.js`, `mod.json`), drawn with gpui-kit, hot-reloaded on save (`guide` "Mods", D) |

---

## The table

"Fit" is **clean** (same meaning, new spelling), **shape** (works, but the data or the steps differ), **gone** (no equivalent, and not needed once the sidebar is a mod), or **none** (no equivalent, and feedr needs one).

### Socket methods (`src/tui/socket.rs`)

| # | feedr's call | What feedr uses it for | Herdr app equivalent | Fit | Gap or caveat |
|---|---|---|---|---|---|
| 1 | `agent.list` (`socket.rs:323`, `:471`; callers `tui/mod.rs:125`, `thread/live.rs:31`, `cli.rs:226`) | Every agent's pane, kind, session id, status: status glyphs, "is this session live", where to jump | CLI: `hc ls --json` or socket `terminal.list` (`schema`, D; `live`, S). Mod: `agents()` and `terminals()` (`d.ts`, D) | shape | **No `agent_session.value`.** A terminal has `status {state, app, title, msg, kind, progress}`, `foreground`, `labels`, `title`; none is the session id (`schema` `Terminal`, D; `live`, S). Kind is `app`, e.g. `claude-code`, not `claude` (`d.ts` `AgentInfo.app`, D). Status adds `error`, which feedr's `AgentStatus::parse` turns into `Unknown`. In the mod API `done` means "finished while you weren't looking" and turns `idle` once looked at (`d.ts`, D) |
| 2 | `agent.focus {target}` (`socket.rs:330`; `app.rs:774`, `goto.rs:50`) | Jump the UI to an agent's pane | `herdr-app do agent.focus --terminal t7`; mod `run("agent.focus", {terminal})` (`cmds`, `app-skill`, D) | clean | Target is the terminal address, not a pane id |
| 3 | `pane.focus {pane_id}` (`socket.rs:338`) | Focus the sidebar after docking; give focus back after auto-dock | `pane.focus {pane \| terminal}` (`cmds`, D); a mod takes the keyboard with `"focusable": true` and `pane.go` (`guide`, D) | clean | Not needed for docking any more |
| 4 | `tab.create {label, focus: true}` (`socket.rs:348`) | New tab to resume a session in | `tab.new {name, folder, argv, task, focus}` (`cmds`, D) | clean | Takes the program (`argv`) directly, so call 5 folds into it. Replies with the created ids, "for example `{ "pane": "...", "terminal": "..." }`" (`app-skill`, D); exact shape not run |
| 5 | `agent.start {name, kind, pane_id, args}` (`socket.rs:373`; `open_resume_tab` `:228`) | Start `claude --resume <id>` in the new tab | `tab.new {name, argv: ["claude","--resume",id]}`; or `hc run --keep --label herdr.space=<id> --label herdr.tab=<id> -- claude --resume <id>` (`guide` "The model", D) | shape | No agent name or kind is registered: the program reports itself (OSC 7501). A launch reply "means the terminal was created, not that its program started" (`app-skill`, D) |
| 6 | `pane.zoom {pane_id, mode: on\|off}` (`socket.rs:381`; `app.rs:474`) | Zoom the sidebar pane while a modal is open | `pane.zoom {pane}` (`cmds`, D); state in `panes()[i].zoomed` (`d.ts`, D) | gone | The app's zoom is a toggle ("Show only this pane of its tab, or all again"), with no on/off mode. A mod opens a dialog instead: `openOverlay({mod, kind: "dialog"})` (`d.ts`, D) |
| 7 | `layout.export {tab_id}` (`socket.rs:389`) | Read the split tree for `plan_fit` | No command. The tree is the core document `herdr-app` (`{spaces:[{tabs:[{root:{type:"row",children:[{type:"block",content:{terminal}}]}}]}]}`, `live` `docs.json`, S), readable with socket `doc.get`, which is "API-only, with no CLI verb" (`api`, D) | gone | Only needed to size a sidebar pane. Whether the document carries split sizes was not seen (one pane only) |
| 8 | `layout.set_split_ratio {tab_id, path, ratio}` (`socket.rs:401`) | Set the sidebar's width exactly | Layout node: `layout.resize {id, px \| weight}` (`cmds`, D). Pane: `pane.resize {direction, pane, px}`, a delta "like dragging the divider" (`cmds`, D) | shape | A mod docked as a layout block gets an exact px width and "the sidebar remembers its size" (`guide` "Layouts", D). No absolute ratio for a pane split |
| 9 | `pane.list` (`socket.rs:357`, `:409`; `auto_close.rs:75`–`157`) | Find the sidebar's own pane, the panes of its tab, the last-pane check | Mod: `panes()` (`pane`, `terminal`, `mod`, `tab`, `title`, `name`, `cwd`, `status`, `focused`, `zoomed`) (`d.ts`, D). CLI: `herdr-app ls` (spaces > tabs > terminals with pane ids) and `herdr-app status` (`focused_pane`) (`live`, S) | clean | `terminal_title_stripped` becomes `title`. A mod pane lists `terminal: null` and `mod: "<name>"` |
| 10 | `server.stop` (`socket.rs:414`; `app.rs:838`) | Auto-close: stop herdr when the sidebar is the last pane left | None needed. `hc server stop` exists but stops every terminal: "Never `hc server stop` or restart the user's core unless asked" (`hc-skill`, D) | gone | A layout-block sidebar is never the last pane; closing the last tab closes its space (`guide`, D). All of `src/tui/auto_close.rs` falls away on this host |
| 11 | `pane.report_metadata {pane_id, source, tokens, ttl_ms}` (`socket.rs:430`; `thread/tokens.rs:59`) | Show `feedr_thread` / `feedr_state` on each agent's pane in herdr's own agent list (SPEC §10.4) | `hc label <t> feedr.thread=<id> feedr.state=<state>`; `key=` removes one (socket `terminal.label`; "free-form `key=value`, never interpreted") (`hc-help`, `schema`, D). A mod reads them from `terminals()[i].labels` (`d.ts`, D) | shape | No `source` namespace and **no TTL**: a stale label stays until removed. Labels are stored in the core's `terminals.json` (`live`, S), so they should outlive a restart (not tested). **The shipped agents list does not draw labels**: `mods/agents/main.js` and `mods/sheet-side/agents.js` read only `herdr.pinned` (`live`, S). feedr's own mod must draw them. Limits on label count or length are not documented |
| 12 | `events.subscribe` (`socket.rs:483`–`493`) | Live updates for the sidebar and `feedr thread watch` | CLI `hc events --json [--terminal t] [--label k=v] [--doc name]`; socket `events.subscribe {terminal, children_of, labels, docs}` (`hc-help`, `api`, D). In a mod: none needed, `render` runs again "whenever Herdr's live data changes" (`guide` "A mod", D) | shape | Reply is a snapshot, then `{"jsonrpc":"2.0","method":"event","params":{seq,type,terminal,data}}` lines. See the event rows below |

### Events (`src/tui/socket.rs:483`–`491`, `docs/herdr-api.md` "Event subscriptions")

| # | feedr's event | Used for | herdr-core event (`api` "Events", D) | Fit | Caveat |
|---|---|---|---|---|---|
| 13 | `pane.created` | Resync the agent list | `created` (data: the whole terminal record) | clean | Terminals, not panes: a hidden worker (`hc run` with no `herdr.space` label) also fires it |
| 14 | `pane.closed` | Resync; auto-close | `finished`, then `removed`; `lost` and `restarted` for a kept terminal | shape | A kept terminal that loses its program stays `live` and gets a new shell |
| 15 | `pane.agent_detected` | Start a per-pane status subscription | `status` with `reported: true` | gone | No per-pane subscription exists, so there is nothing to start |
| 16 | `pane.agent_status_changed` (per pane) | Status glyphs, `thread watch` | `status` (data `{status, records, reported, status_ms}`), plus `turn` (`{turn, state}`) when a turn ends | clean | One subscription covers every terminal. Herdr's rule "a second subscribe closes the connection" was not checked for herdr-core |
| 17 | `layout.updated` | Auto-close and fit-width after a layout change | `doc` event for the document `herdr-app` (`{name, version}`, no value; call `doc.get`). In a mod: `panes()` and `spaces()` are live | shape | Only matters for a pane sidebar |
| 18 | `events_lost` then close | Resync and resubscribe | `missed` with a fresh snapshot, on the same connection; `heartbeat` every 15 s | clean | Better: no reconnect. `seq` restarts with each core process |

### CLI calls (`src/tui/dock.rs`, `src/identity.rs`, `src/thread/overseer.rs`, the skills, `scripts/`)

| # | feedr's call | What feedr uses it for | Herdr app equivalent | Fit | Gap or caveat |
|---|---|---|---|---|---|
| 19 | `herdr pane list` (`dock.rs:56`, `:75`, `:125`, `:219`; `overseer.rs:63`, `:211`; `scripts/reload-feedr.sh:63`) | Focused pane, sidebar panes by title, overseer pane by label, agent and status per pane | `hc ls --json` / `hc get <t>` for terminal facts; `herdr-app ls` for pane id, pane name, space and tab; `herdr-app status` for focus (`live`, S) | shape | Two calls instead of one. `herdr-app ls` and `status` "talk to the running window" (`app-skill`, D): with the window closed only `hc` answers |
| 20 | `herdr plugin pane open --plugin … --entrypoint … --placement split --direction right --target-pane … [--no-focus]` (`dock.rs:425`–`448`; `reload-feedr.sh:112`) | Open the sidebar pane | Layout block: `mod.json` `{"place": "left", "size": 320}` docks one copy the first time the app sees the folder (`guide` "Mods", D). Mod pane: `pane.split {direction, pane, mod, props}`. Mod tab: `tab.new {mod, props}`. Overlay: `mod.open {name}` (`cmds`, D) | shape | A layout block is one per window, not one per tab. After the first docking "the layouts decide" (`guide`, D). Shipped layouts are read-only and replaced on every start, so how a third-party mod stays in `main` needs a check (see Gaps) |
| 21 | `herdr plugin pane close <pane>` (`dock.rs:79`) | Toggle the sidebar shut | `layout.toggle {id}` / `layout.hide {id}` for a block (the shipped sidebar is `cmd-b` → `layout.toggle:sidebar`, `live` `keys.json`, S); `pane.close {pane}` for a mod pane (`cmds`, D) | clean | A hidden block's mod copy stays alive and its timers keep running (`guide`, D) |
| 22 | `herdr pane neighbor --direction left --pane …` (`dock.rs:366`) | Swap-walk the sidebar to the edge | None. `pane.go {direction}` moves focus; nothing reports a neighbor (`cmds`, D) | gone | Docking is a layout matter on the app |
| 23 | `herdr pane swap …` (`dock.rs:385`, `:393`) | Swap-walk | `pane.swap {pane, direction \| target}`; "Focus stays with the same pane" (`app-skill`, D) | gone | Exists, not needed |
| 24 | `herdr pane resize --direction … --amount … --pane …` (`dock.rs:405`, `:805`, `:833`, `:863`) | Clamp width; collapse and expand the sidebar | `layout.resize {id, px}` for a block; `pane.resize {direction, pane, px}` for a pane (`cmds`, D) | shape | Collapse becomes one `layout.resize` to a rail width, or `layout.toggle`. The reply's `changed` flag feedr loops on has no stated equivalent |
| 25 | `herdr pane layout --pane …` (`dock.rs:594`, `:612`, `:790`) | Read pane and area widths | No CLI for pane geometry. A mod reads its own size with `on_size_change((size, cx) => …)` (`guide` "A mod", D) | gone | — |
| 26 | `herdr pane split --pane … --direction right [--no-focus]` + `pane send-text` (`dock.rs:463`–`491`) | Fallback open: split, then type the sidebar command | `pane.split {direction, pane, argv}` (`cmds`, D) | gone | Takes `argv`, so no typing. Only needed if the terminal sidebar ran in an app pane |
| 27 | `herdr pane close <pane>` (`dock.rs:496`; `skills/feedr-overseer/SKILL.md:206`; `reload-feedr.sh:116`, `:137`) | Overseer closes a finished agent's pane | `herdr-app do pane.close --pane <p…>` ("Close a pane and end its terminal", `cmds`, D); or `hc kill <t>` ("a program exiting closes its pane", `guide`, D) | clean | The overseer holds a terminal address, so `hc kill` saves the lookup of the pane id. `hc kill` also ends the terminal's children unless started with `--outlive-parent` (`hc-skill`, D) |
| 28 | `herdr pane process-info --pane …` (`dock.rs:260`; `overseer.rs:231`) | Is the pane an idle shell; the shell pid for the `feedr thread watch` check (`overseer.rs:143`) | `hc get <t>`: `pid`, `foreground {pid, name, argv, cwd}` (`schema`, D; `live`, S) | clean | `shell_pid` → `pid`; `foreground_processes[]` → the one foreground group leader |
| 29 | `herdr pane read --source recent-unwrapped <pane>` (`dock.rs:270`); `herdr agent read <pane> --source recent --lines 200` (`SKILL.md:201`) | See whether a typed line is still queued; overseer reads the agent's last output | `hc read <t> --lines N` (`hc-help`, D); mod `terminalRows(terminal, from, count)` (`d.ts`, D) | clean | No "unwrapped" source. While the status is `working`, `blocked` or `error`, a history read returns only the screen, marked incomplete (`hc-skill`, D) |
| 30 | `herdr pane run <pane> <command>` (`dock.rs:294`) | Revive: exec the sidebar or `claude --resume` in a restored shell | `hc send <t> <text>` (paste, then Enter) (`hc-help`, D) | shape | Not instant: it waits for an unfinished draft (up to 60 s since the person's last key), else about 3 s of quiet, and refuses a blocked program unless `--force` (`schema` `terminal.send`, D). Sidebar revive is not needed; overseer revive still is (row 44) |
| 31 | `herdr pane current` (`identity.rs:87`) | Who is claiming: the pane's agent and session id | `HC_SOCKET="$HC_TERMINAL_SOCKET" hc get --json "$HC_TERMINAL_ID"` (`#6387`, D) | none | It answers, but with **no session id**. feedr's order falls through to `CLAUDE_CODE_SESSION_ID`, which already works outside herdr (`identity.rs:99`). So `claim` works; the reverse lookup (session → terminal) does not (Gap 1) |
| 32 | `herdr agent prompt <pane> <text> --wait --timeout MS` (`overseer.rs:92`; `SKILL.md:146`, `:195`) | Overseer sends findings and `/retro`; `overseer reload` | `hc send --wait --timeout S <t> <text>`; `--if idle\|working` (`hc-help`, D) | clean | Seconds, not milliseconds. A blocked program refuses with exit 9 `blocked` in place of `agent_blocked`; `not_started` in place of `agent_prompt_stalled`. Errors are `{error: {kind, message, hint}}` on stderr (`hc-skill`, D). Same draft/quiet delay as row 30. By default hc wraps a message from another terminal in `<hc from="t7 name">…</hc>` tags (`hc-skill`; `notes = false` turns it off, `hc-help`, D), which would wrap `/retro`: check before relying on slash commands |
| 33 | `herdr agent list \| jq 'select(.agent_session.value=="<id>") \| .pane_id'` (`SKILL.md:178`) | Overseer finds the pane of a thread's session | No equivalent | none | Gap 1. With a `feedr.session` label: `hc ls --json` filtered on the label (`hc events`/`terminal.list` take label filters, `schema`, D) |
| 34 | `herdr tab create --no-focus --label "feedr overseer" --cwd …` (`overseer.rs:245`) | Open the overseer's tab without moving the human | `herdr-app do tab.new --name "feedr overseer" --folder <dir> --argv '["claude"]' --task "<first message>" --focus false` (`app-skill`, D) | clean | `focus false` "adds it last in its space and keeps the shown space and the target space's selected tab" (`cmds`, D). Needs a running window. Without one: `hc run --bg --keep --name feedr-overseer -- claude` runs it hidden (`hc-skill`, D) |
| 35 | `herdr pane rename <pane> "feedr overseer"` (`overseer.rs:262`) | Label the overseer pane so `ensure` finds it | `pane.rename {pane, name}`, shown as `name` in `herdr-app ls` (`cmds`, D; `live`, S). For lookup without the window: `hc run --name feedr-overseer` (unique among live terminals) or a label (`hc-help`, D) | clean | A terminal name or label is the better key: it is on the terminal, so `hc ls` finds it with the window closed |
| 36 | `scripts/reload-feedr.sh`: `pane list`, `workspace list`, `tab focus`, `plugin pane open`, `pane close` | Restart every open sidebar after a build | None needed: "Saving any file reloads every copy in place" (`guide` "Mods", D). `herdr-app check <mod folder>` validates (`app-skill`, D) | gone | A change to the `feedr` binary needs no reload if the mod shells out per call |

### Environment and identity

| # | feedr reads | Used for | Herdr app equivalent | Fit | Gap or caveat |
|---|---|---|---|---|---|
| 37 | `HERDR_ENV` (`identity.rs:19`, `:86`; `cli.rs:222`) | "Am I inside herdr?" | `HC_TERMINAL_ID` is set in every core terminal (`run.rs`, D). To tell an app terminal from a bare `hc` one: the terminal has a `herdr.space` label (`#6387`, D; `live`, S) | shape | App terminals get no `HERDR_*` (`#6387`, D). Both sets can be present in a nested session; `hc` itself ignores `HC_TERMINAL_ID` when `HC_TERMINAL_SOCKET` is not its core's socket (`client.rs`, D) |
| 38 | `HERDR_PANE_ID` (`thread/mod.rs:36`; `app.rs:280`; recorded per session by `hooks.rs:146`) | The pane a session ran in; the sidebar's own pane | `HC_TERMINAL_ID` (e.g. `t7`; "this terminal forever on this core", `schema`, D) | shape | A terminal address, not a pane id. The pane comes from `herdr-app ls` (`terminal` → `pane`). A mod has no terminal and learns its own pane from `props()` (`d.ts`, D) |
| 39 | `HERDR_TAB_ID`, `HERDR_WORKSPACE_ID` (`cli.rs:292`; `scripts/on-tab-created.sh:27`) | The tab to auto-dock into | Labels `herdr.tab`, `herdr.space` on the terminal (`hc get $HC_TERMINAL_ID`) (`guide`, D; `live`, S) | gone | No env var. Not needed without auto-dock |
| 40 | `HERDR_SOCKET_PATH` (`socket.rs:243`; `thread/puller/mod.rs:330`) | The socket to call; the puller exits when it stops answering | `HC_TERMINAL_SOCKET` in a terminal (`run.rs`, D); default `~/.local/state/herdr-core/default/default.sock`, or under `$XDG_RUNTIME_DIR/herdr-core/` when set; `HC_SOCKET` and `HC_SESSION` override (`sec`, D; `live`, S) | shape | Different protocol (JSON-RPC 2.0). The core outlives the window, so "socket gone" no longer means "the human closed herdr" |
| 41 | `HERDR_BIN_PATH` (`socket.rs:254`; scripts) | The herdr binary that owns this pane | None seen. `hc` and `herdr-app` are links in `~/.local/bin` (`hc-skill`, D; `live`, S) | gone | Rely on `PATH`. A mod has `hc(args)` and `exec()` built in (`d.ts`, D) |
| 42 | `HERDR_PLUGIN_ROOT` (`cli.rs:458`), `HERDR_PLUGIN_EVENT_JSON` (`on-tab-created.sh:28`) | Where the plugin lives; the event that fired a hook | Mod: `appHome()` + `/mods/<name>` (`d.ts`, D). No hook processes, so no event JSON | gone | — |
| 43 | `agent_session.value` on a pane (`socket.rs:97`; `identity.rs:91`; `overseer.rs:42`) | The join between a feed item's `@agent(kind:id)`, a thread's session and a live pane | **None.** OSC 7501 carries `state, id, kind, progress, app, title, msg` and no session (`status.rs` in herdr-core, D) | none | Gap 1 |
| 44 | `agent_session` surviving a restart (`overseer.rs:41` `resume_id`; `docs/herdr-api.md`) | Revive resumes the overseer's own session | Kept terminals (`keep: true`, which every app pane has) are recovered "using its OSC 7577 resume command or a shell"; `restarted` event (`schema`, `api`, D) | none | The resume command is private to the core (`Resume([private])` in `resume.rs`, D) and not in the terminal record, so feedr cannot read it. Whether Claude Code reports OSC 7577 was **not verified**. Without it the terminal comes back as "a shell in its last folder, with the same address; its original command is never run again" (`guide`, D) |
| 45 | Terminal title `feedr-sidebar` (`tui/mod.rs:155`; `docs/herdr-api.md`) | Recognise feedr's own panes in `pane.list` | `panes()[i].mod === "<name>"` (`d.ts`, D) | gone | — |

### Plugin manifest (`herdr-plugin.toml`)

| # | Manifest entry | What it does | Herdr app equivalent | Fit | Gap or caveat |
|---|---|---|---|---|---|
| 46 | `[[build]]` → `scripts/fetch-or-build.sh` | Fetch or build the `feedr` binary at install | None. A mod is a folder of JavaScript; `mod.json` has no build step (`guide` "Mods", D) | none | The binary must be installed another way and found on `PATH` by `exec("feedr", …)`. Install is "copy the mod folder to `mods/`" (`guide` "Layouts and mods other people made", D) |
| 47 | `[[panes]] feedr-sidebar` (`placement = "split"`) | The sidebar pane | `mods/feedr/main.js` + `mod.json` `{"place": "left", "size": N}` (`guide`, D) | shape | One per window; survives restarts with the layout |
| 48 | `[[panes]] feedr-threads` | The work-threads pane | A second mod, or the same mod with `props`; opened with `tab.new {mod, props}` or `pane.split {mod, props}` (`cmds`, D) | shape | "A mod pane … is saved with its tab" (`guide`, D) |
| 49 | `[[actions]] open-feedr`, `toggle-feedr` | Keybindable open and toggle | `keys.json`: `"<key>": "layout.toggle:<block id>"`, or `"<mod>.<command>"` delivered to the mod's `nextCommand()`; `mod.json` `"palette"` adds command-palette entries (`guide` "Keys", "Mods", D) | shape | `<mod>.<command>` "reaches shown copies only". Keys live in the person's `keys.json`; a mod can ship a `keys.json` to merge, and any edit makes the file the person's own (`guide`, D) |
| 50 | `[[events]] on = "tab.created"` → auto-dock | A sidebar in every new tab | None needed | gone | The layout block is outside the tabs |
| 51 | `[[events]] on = "tab.focused"` → backstop revive | Relaunch sidebars the startup hook missed | None needed; `focused()` is live in a mod if wanted (`d.ts`, D) | gone | — |
| 52 | `[[startup]]` → `scripts/on-startup.sh` (revive sidebars, start the puller, `overseer ensure`) | Run once when the server is up | Mod `init(props, cx)`, which runs when a copy first shows; guard side effects with `checking()` (`guide`, `d.ts`, D) | none | Runs only while the window is open and the block is in the shown layout, not when the core starts. `exec` is capped at 10 minutes (`d.ts`, D), so the long-lived puller cannot be an `exec` child. A hidden core terminal (`hc run --bg --no-parent --name feedr-puller -- feedr thread puller`) is the likely fit (I). Gap 2 |
| 53 | `min_herdr_version`, `platforms` | Refuse to load on the wrong herdr or OS | None seen in `mod.json` (`live`: shipped mods have `place`, `title` only, S) | gone | The mod can read versions from `updates()` and the OS from `window().platform` (`d.ts`, D) |

### Session restore

| # | Terminal herdr behaviour | feedr's answer today | Herdr app behaviour | Fit | Caveat |
|---|---|---|---|---|---|
| 54 | A plugin pane comes back as a bare shell | `feedr revive-sidebars` (`dock.rs:208`) | Layout blocks and mod panes are saved and come back as mods ("Splits and mod panes stay", `guide`, D) | gone | All of revive-sidebars falls away for the sidebar and threads pane |
| 55 | An agent pane comes back as a shell with its `agent_session`; `resume_agents_on_restore` relaunches it | Revive types `claude --resume <id>` into the overseer pane | Closing or updating the window does not touch terminals. After a core crash, reboot or logout a kept terminal gets a new shell, same address, or its OSC 7577 resume command (`guide`, `hc-skill`, D) | shape | See row 44. The address is stable, so a thread's recorded terminal still points at the right place |
| 56 | Tokens are lost on restart | Re-reported on the next tick | Labels are in `terminals.json` (`live`, S) | clean | Stale labels need explicit removal |
| 57 | A pane's label survives | Overseer found by label | Pane name is in the layout document; terminal name and labels are in the core (`live`, S) | clean | — |

---

## Counts

Of the 57 rows: **16 clean**, **18 shape**, **17 gone** (no equivalent, not needed with a mod sidebar), **6 none** (rows 31, 33, 43, 44, 46, 52). The six "none" rows are three gaps: session id (31, 33, 43), resume and start-up (44, 52), and the binary's install (46).

---

## Gaps, ranked by how much of feedr each blocks

1. **No session id on a terminal (rows 1, 31, 33, 43).** Blocks the most: status glyphs on feed items, jump to an agent, `thread goto`, "is this session live", the overseer finding a session's terminal, thread tokens, and the "keep a busy pane" check on close. Nothing upstream fills it. The likely fix is feedr's own (I): a session knows both `CLAUDE_CODE_SESSION_ID` and `HC_TERMINAL_ID`, so feedr's SessionStart hook or `claim` can run `hc label "$HC_TERMINAL_ID" feedr.session=claude:<id>`, and readers join on `labels["feedr.session"]`. feedr already records a session's pane in the thread (`hooks.rs:146`); recording the terminal address there is the same idea. Open points: a label is not cleared when the agent exits and the shell stays; a resumed or forked session must rewrite it.
2. **Nothing runs at start-up without the window, and no long-lived child (row 52).** Blocks the facts puller and `overseer ensure`. A mod's `init` covers "the app opened"; the core running with the window closed has no hook. Needs a decision: a hidden core terminal started by the mod, or the puller started on demand by the CLI.
3. **The resume command is not readable (row 44).** Blocks only the overseer's "resume my own session after a restart". If Claude Code reports OSC 7577 the core does it for feedr; if not, the overseer comes back as a shell and feedr must resume it from its own record of the session id (which Gap 1's fix also gives). Not verified either way.
4. **Thread tokens are not drawn by the shipped agents list, and labels have no TTL (row 11).** Blocks SPEC §10.4 as written (tokens in herdr's own agent list). feedr's mod can draw them in its own list; the shipped list would need a clone (`mod.clone`) to show them.
5. **The window CLI needs the window (rows 19, 34).** `herdr-app ls/status/do` answer only while a window runs, and a pane id needs a second lookup. Small: the overseer should address terminals with `hc` and use `herdr-app` only to show something.
6. **`hc send` is slower and tagged (rows 30, 32).** It waits for a draft or for quiet, and may wrap text in `<hc>` tags. Affects how the overseer sends `/retro` and findings; needs one live trial.
7. **No build step and no version gate for a mod (rows 46, 53).** Install and update of the `feedr` binary move out of the host. Belongs to the map's "Install and setup" item.
8. **Pane geometry (rows 7, 22, 25).** No neighbor, no pane layout, no absolute split ratio. Blocks only a terminal sidebar in an app pane, which the map already ruled out.

## Not verified

- Every state-changing call (`herdr-app do …`, `hc send`, `hc run`, `hc label`, `hc kill`): from docs only. The reply shape of `tab.new`, and label persistence across a core restart, were not exercised.
- An agent reporting status under herdr-core. The docs name `claude-code` as an OSC 7501 `app` value (`d.ts`) and a user reports Claude Code showing live status in `hc ls` (`#5944` comment), but no agent ran in the app here.
- Whether Claude Code reports an OSC 7577 resume command.
- Whether a second `events.subscribe` on one connection is refused, and any limits on labels.
- How a third-party mod docked into the shipped `main` layout survives the app rewriting shipped layouts on start.

## Questions sharp enough to be tickets

- **Prototype the session label.** In an app terminal, have a Claude session label its own terminal with its session id, then confirm `hc ls --json`, `hc events --label` and a mod's `terminals()` all see it, and what happens on agent exit, `/resume` and a core restart.
- **Does Claude Code report OSC 7577 under herdr-core?** Decides whether the overseer's restart path needs feedr at all.
- **Where does the puller live on the Herdr app?** Hidden core terminal, launchd job, or on-demand from the CLI.
- **One live trial of `hc send --wait` with a slash command** (`/retro`), with and without `notes = false`, to see the tags and the delay.
- **How does feedr's mod get into, and stay in, the `main` layout?** `mod.json` `place` on first sight versus a cloned layout.
