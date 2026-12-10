# herdr API facts

Behaviour of herdr's CLI and socket that feedr depends on, verified live against herdr 0.9.3. `herdr api schema --json` gives shapes; this file holds what the schema doesn't say. Re-verify after a herdr upgrade.

## Layout and panes

- `layout.apply` (socket) is **destructive**: it builds a new tab with brand-new panes even when leaves name existing `pane_id`s, so the old processes die. Never run it on a tab holding agents.
- `layout.set_split_ratio {tab_id, path, ratio}` sizes a split exactly. `path` is bools from the root: `false` = first child, `true` = second. It doesn't activate the tab. feedr's `plan_fit` uses it.
- `pane swap` focuses the **source** pane and activates its tab. A self-swap is a no-op.
- `pane resize --amount` is a delta share of the nearest split, not of the tab width.
- `pane focus` and `tab create` (even without `--focus`) switch the user's visible tab. `tab create --no-focus` (socket `focus: false`, the schema's default) leaves the workspace's `active_tab_id` and the focused pane as they were: checked live on a headless `herdr --session <name> server` (herdr 0.9.3), not yet with a client attached. feedr's managed overseer uses it.
- `tab create` answers `{tab, root_pane: PaneInfo}`; `--label` labels the tab, not its pane. `pane rename <pane_id> <label>` (socket `pane.rename {pane_id, label}`) labels the pane without focusing it.
- The CLI can't focus an ordinary pane by id; use the socket's `pane.focus`.
- `pane.list` marks exactly one pane `focused: true` across all workspaces.
- `pane.list`'s `PaneInfo` has **no plugin identity and no zoom/overlay flag**. Zoomed and overlay panes are listed like any other; popups are never listed. feedr recognises its sidebar by the terminal title it sets on itself, `feedr-sidebar` (`terminal_title_stripped`, falling back to `terminal_title`).
- **Session restore drops a plugin pane's command.** `session.json` records each pane as `{cwd, label}` (plus an agent session), so after a server restart a plugin pane comes back as a bare shell in the plugin root, still labelled with the manifest's `[[panes]] title`. feedr's `[[startup]]` hook (`scripts/on-startup.sh` → `feedr revive-sidebars`) execs the sidebar (label `feedr`) or the threads pane (label `feedr threads`) back into those shells; its `tab.focused` hook (`scripts/on-tab-focused.sh`) catches shells still starting when the startup hook's wait ran out.
- **Session restore keeps a pane's label and agent session.** Any pane's label (not only a plugin pane's) and its `agent_session` (`{agent, kind, source, value}`) survive a server restart. A restored pane that came back as a bare shell lists `agent: null` with the old `agent_session` still set, so `pane.list` gives the session id to resume (checked live on a scratch session, herdr 0.9.3). feedr's managed overseer resumes from it. With `[session] resume_agents_on_restore = true` in herdr's config, herdr relaunches `claude --resume <id>` in such a pane itself, with no prompt (checked live); revive then finds an agent there and leaves the pane alone, and `feedr thread overseer ensure` prompts that agent to restart its watch once it is idle.
- `herdr --session <name> server` runs a separate headless server under `~/.config/herdr/sessions/<name>/`, with its own session file and socket but the same `config.toml` and installed plugins (their hooks run there too). Unset `HERDR_SOCKET_PATH` and the other `HERDR_*` pane variables first, or the CLI talks to the session it runs in. `herdr session delete <name>` removes it once stopped.
- `pane report-agent … -- <resume argv>` (socket `pane.report_agent {…, resume_argv}`) is refused with `resume_not_accepted` unless herdr already detects an agent in the pane and the reporter holds it. herdr detects a Claude agent by the foreground process's argv0 `claude`. On restore with `resume_agents_on_restore`, herdr types the saved `resume_argv` into the restored shell once it is ready, and the pane lists `agent: null` until then (checked live on a scratch session).
- `[[startup]]` hooks run once per enabled plugin after the session is restored and the socket is ready, and again on a live handoff. They don't run on client attach, config reload, or `plugin link`/`enable`. No client may be attached yet, so `pane layout` can report the headless size (120 columns by default).
- `pane run <pane_id> <command>` types a command and Enter into a pane without focusing it or activating its tab.
- `server.stop {}` shuts herdr down. herdr otherwise opens a fresh default workspace when the last pane closes.
- `herdr agent list` prints every agent as one JSON line, so `grep` returns all of them. Filter with `jq`: `herdr agent list | jq '.result.agents[] | select(.pane_id=="w1:p81") | {agent_status, terminal_title_stripped}'`.

## Environment herdr sets

- **Pane processes** get `HERDR_ENV`, `HERDR_SOCKET_PATH`, `HERDR_PANE_ID`, `HERDR_TAB_ID`, `HERDR_WORKSPACE_ID` and `HERDR_BIN_PATH` (checked live in a Claude Code pane).
- **`[[startup]]` and other hook processes**: not checked. The puller exits when `HERDR_SOCKET_PATH` stops answering, so whether the startup hook passes that variable decides whether the puller stops with herdr. To check, log `env` from `scripts/on-startup.sh` once and restart herdr.

## Event subscriptions

- Pushed frames are `{"event": …, "data": {…}}`. Global events (`pane_closed`, `layout_updated`, …) repeat the type as `data.type`. Per-pane events use the dotted subscription name (`pane.agent_status_changed`) and have **no** `data.type`. Accept both.
- `pane.agent_status_changed` is **per pane**: subscribe once per agent pane, or no status pushes arrive.
- A second `events.subscribe` on the same connection makes herdr **close the connection**. To change the subscription set, open a new connection.
- `layout.updated` carries the tab id and its pane ids.
- herdr overruns a slow subscriber with `events_lost` and then closes the stream. The frame's exact shape isn't in the schema, so feedr treats a frame whose `event`, `type` or `error.code` is `events_lost` as that notice: it resyncs `agent.list` and opens a new subscription at once.

## Pane metadata

- `pane.report_metadata {pane_id, source, tokens, ttl_ms}` (CLI: `pane report-metadata <pane> --source ID --token NAME=VALUE --ttl-ms N`) sets display-only tokens on a pane and answers `{"type": "ok"}`. It doesn't focus the pane or switch tabs. Verified live on herdr 0.9.3.
- The tokens show up in `pane.list` under each pane's `tokens` object, beside other plugins' tokens. Each `source` keeps its own.
- Limits from the schema: at most 16 tokens per report, names match `^[A-Za-z0-9_-]{1,32}$`, `ttl_ms` is 1 to 86 400 000 (24 h). Research also notes values are capped at 80 characters and 32 tokens are kept per pane. Tokens are lost on a server restart.
- feedr reports as source `herdr-feedr`, with `feedr_thread` and `feedr_state` (SPEC §10.4).

## Prompting and closing agents (the overseer)

From herdr 0.9.3's `--help`, `herdr --skill` and `herdr api schema --json`. The overseer skill calls these; feedr's own code calls only `agent prompt`, in `feedr thread overseer reload`.

- A refused CLI call exits 1 and prints `{"error":{"code","message"},…}` on **stderr**, stdout empty (checked live: `agent prompt` at a pane with no agent gives `agent_not_found`).


- `herdr agent prompt <target> <text> [--wait [--until S]… --timeout MS]` (socket `agent.prompt {target, text, wait?}`) types the text and Enter into the agent's pane as one submission, honouring bracketed paste. `target` is a pane id or a live agent name. It refuses an agent already `blocked` with `agent_blocked` before sending anything. `--wait` returns at the first settled `idle`, `done` or `blocked` after submission (`agent_prompt_stalled` if the agent never starts within 5 s). It doesn't focus the pane. The overseer uses it for findings and for `/retro`; prefer it to `pane run`, which doesn't check for a blocked agent.
- `herdr agent read <target> [--source visible|recent|recent-unwrapped] [--lines N]` reads the agent's terminal output without marking it seen.
- `herdr pane close <pane_id>` closes the pane and ends its process. Closing the last pane makes herdr open a fresh default workspace.
