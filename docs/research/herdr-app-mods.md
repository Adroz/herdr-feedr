# Research: what a Herdr app mod can do

**Ticket:** [#90](https://github.com/Adroz/herdr-feedr/issues/90) (part of map #89)
**Versions investigated:** Herdr app 0.1.21 (`herdr-app --version`), herdr-core 0.1.23 (`hc --version`), macOS. Both are installed on this machine.
**Method:** read-only. No mod was written, installed or run; no `herdr-app do` was run. Everything marked *inferred* still needs a prototype to confirm.

**How to read the marks**

- **[docs]** — stated in first-party documentation.
- **[app]** — seen on this machine: files the app wrote, shipped mod source, CLI output.
- **[source]** — read in the public source at `herdrdev/herdr-app` HEAD (may be newer than 0.1.21).
- **[inferred]** — my conclusion from the above; not tested.

**Sources**

- `~/.config/herdr-app/AGENTS.md` — the mod and layout guide. The app rewrites it on every start to match its version; it is the same file as [`defaults/AGENTS.md`](https://github.com/herdrdev/herdr-app/blob/main/defaults/AGENTS.md) in the repo. Cited below as **AGENTS.md §heading**.
- `~/.config/herdr-app/herdr.d.ts` and `~/.config/herdr-app/gpui-kit.d.ts` — the generated type files; AGENTS.md calls them "the truth" for the installed version.
- `~/.config/herdr-app/mods/*` — the 25 shipped mods, as source. `~/.config/herdr-app/layouts/main.json`, `keys.json`.
- `herdr-app --help`, `herdr-app --skill`, `herdr-app commands`, `herdr-app status`, `hc --help`.
- Repo docs: [README](https://github.com/herdrdev/herdr-app/blob/main/README.md), [docs/mods.md](https://github.com/herdrdev/herdr-app/blob/main/docs/mods.md), [docs/security.md](https://github.com/herdrdev/herdr-app/blob/main/docs/security.md), [docs/labels.md](https://github.com/herdrdev/herdr-app/blob/main/docs/labels.md), [CHANGELOG](https://github.com/herdrdev/herdr-app/blob/main/CHANGELOG.md).
- Repo source: [`src/mods.rs`](https://github.com/herdrdev/herdr-app/blob/main/src/mods.rs), [`src/mod_files.rs`](https://github.com/herdrdev/herdr-app/blob/main/src/mod_files.rs).
- Upstream issues: herdrdev/herdr-app [#835](https://github.com/herdrdev/herdr-app/issues/835), [#1016](https://github.com/herdrdev/herdr-app/issues/1016), [#1155](https://github.com/herdrdev/herdr-app/issues/1155), [#1529](https://github.com/herdrdev/herdr-app/issues/1529), [#1833](https://github.com/herdrdev/herdr-app/issues/1833).
- <https://herdr.dev/app>, <https://herdr.dev/mods> (the gallery), <https://herdr.dev/core>. `https://herdr.dev/llms.txt` covers terminal herdr only (0.9.5); it has nothing on mods.

The app bundle itself (`/Applications/Herdr.app`) holds one binary and no loose JS. The mods and docs are embedded in it and written out to `~/.config/herdr-app/` on start, so that folder is the place to read them. **[app]**

---

## TL;DR

**Yes, a mod can be the feedr sidebar.** A mod is trusted JavaScript drawing native UI in a layout block. It can read the feed file, be woken when the file changes (`watchFolder`), run `feedr` (`exec`), draw a scrolling list with keyboard and mouse handling, open dialogs, and run every app command. It lives in the window's layout, so there is one sidebar per window, not one per tab, and it comes back with the layout after a restart. Most of the terminal sidebar's machinery (per-tab panes, `revive-sidebars`, `[[startup]]`, the pane-close guard) has no job on this host.

The real gaps: no lifecycle events (a mod sees snapshots and must diff them); mod commands take no arguments; no streaming `exec`; a personal mod cannot be added to the shipped `main` layout by editing it, so placing the sidebar is the open design point.

---

## 1. What a mod is made of

A folder `~/.config/herdr-app/mods/<name>/`: **[docs: AGENTS.md §Mods]**

| File | Role |
|---|---|
| `main.js` | The view. Default-exports a class extending `View` with `init(props, cx)` (once) and `render(cx)`. Optional `async close(cx)` for cleanup (250 ms budget, best-effort). |
| `mod.json` | Manifest. `place` (`"left"`, `"right"`, `"top"`, `"bottom"`, `"none"`) and `size` say where it first appears. Optional: `focusable`, `palette`, `link_handlers`, `title`, `overlay` (default overlay kind and size). |
| `link.js` | Optional handler for Ctrl/Cmd-clicked links in terminals. |
| `*.js`, `*.svg` | More modules (`import "./ui.js"`) and assets. |

`title` and `overlay` are not described in AGENTS.md; they are **[app]**, seen in `mods/picker/mod.json`.

Imports: **[docs: AGENTS.md §What mods are written in, §The `herdr` module]**

- `"gpui-kit"` / `"gpui-base"` — the UI builders (`View`, `div`, `h_flex`, `v_flex`, lists, inputs, `TextView`, `Editor`).
- `"herdr"` — the app's data and commands. Full list in `herdr.d.ts` (about 60 exports).
- Runtime built-ins: `localStorage`, `console.log`, `fetch`, and the modules `fs/promises`, `path`, `url`, `crypto`, `zlib`, `buffer`, `os`, `process`, `net`, `websocket` (`gpui-kit.d.ts` lines 22228–22321). **[app]**

The language is plain JavaScript on an embedded engine (QuickJS, per `crates/herdr-shell/src/engine/quickjs/` **[source]**). There is no DOM, HTML, CSS, web view, Node, `setTimeout` or top-level `await`. Timers are `cx.timer.every/after`; async work is `cx.spawn`. **[docs: AGENTS.md §What you can and can't do, §A mod]**

There is no build step and no package format: the folder is the mod. Type checking is optional (`jsconfig.json` and the `.d.ts` files are written by the app). **[app]** feedr's "strongly typed" preference can only be met with JSDoc + `tsc --checkJs`, or by compiling TypeScript to `main.js` ourselves. **[inferred]**

## 2. What UI it can draw

All from **[docs: AGENTS.md §UI]** unless marked.

- **A side panel.** A mod fills a layout `block`. The shipped left sidebar is exactly this (see §8). A block has `size` (`px` or `weight`), `min`, `max`, `hidden`; the user can drag its edge and toggle it (`layout.toggle {id}`).
- **Lists.** Flex containers with `.overflow_y_scrollbar()`, plus lazy `list`, `uniform_list`, `v_virtual_list`. `ScrollHandle.scroll_to_item(i)` reveals a row.
- **Mouse.** `.on_click`, `.on_mouse_down("left" | "right" | …)`, `.hover`, `.on_hover`, `.tooltip`, scroll wheel, drag sources and drop targets, window-wide drag tracking.
- **Keyboard.** `this.h = cx.focus_handle()`, then `.track_focus(this.h).on_key_down((e, cx) => …)`. With `"focusable": true` in `mod.json`, `pane.go` can move the keyboard onto the panel; the mod then receives `"focus"` from `nextCommand()` and calls `this.h.focus()`. Without it the panel takes keys only after a click.
- **Text input.** `InputState` + `Input`, `TextareaState`, and a full `Editor` with syntax colors.
- **Markdown.** `TextView.markdown(id, text)` renders Markdown, with selectable text and highlight ranges.
- **Modals and popups.** `openOverlay({ mod, props, kind: "dialog" | "popup" | "window", width, height, at, modal })`. Esc closes the top dialog or popup. The shipped `prompt` and `confirm` mods are reusable dialogs. **[app: `mods/prompt`, `mods/confirm`]**
- **Toasts.** `notify({ title, body, level, timeout, action })`; clicking runs a command.
- **Other surfaces.** A mod can also be a pane beside terminals (`pane.split {mod, props}`), a whole tab (`tab.new {mod, props}`), a floating block or drawer, or a kept window. **[docs: AGENTS.md §The model, §Floating blocks]**
- **Theme.** `theme()` gives every color by name, including `working`, `blocked`, `done`, `idle`. A mod that uses them follows the user's theme.
- **Dock badge and window title.** `setBadge(text)`, `setWindowTitle(title)`.

Limits: a mod draws only inside its block, except through overlays. It cannot change how a terminal draws. Every mod redraw redraws the whole window, so animation must use the native helpers (`.frames`, `.spin`, `.loop`), never a fast timer. **[docs: AGENTS.md §A mod]** A render has a time limit of about 50 ms; past it the app shows "This view could not be re-rendered; showing the last version that worked". **[docs: issue #1529; the limit is not in AGENTS.md]**

## 3. Files and commands

**Read the feed markdown: yes.** `readTextFile(path, { on })` reads UTF-8 text up to 1 MiB, or returns `null` if the file is absent. **[docs: `herdr.d.ts` line 29]**

**Watch it for changes: yes.** `watchFolder(dir)` returns a promise that resolves with the changed paths the next time anything under `dir` changes; the pattern is a loop in `cx.spawn`. It takes a folder, not a file; on macOS it is recursive. At most 64 folders are watched across all mods, and idle watches can be reclaimed, so reload when starting a watch. The shipped Files and Changes mods pair it with a slow poll (10 s, only while the window is focused). **[docs: `herdr.d.ts` lines 544–565; AGENTS.md §The `herdr` module]** **[app: `mods/files/main.js` lines 91–113]**

**Run `feedr`: yes.** `exec(command, args, { cwd, on, timeout })` runs a program with the user's real environment (HOME, PATH, auth) and resolves with `{ code, stdout, stderr }`. Output is capped at 8 MiB; timeout defaults to 30 s, maximum 10 min. `hc(args)` is the same for herdr-core. **[docs: `herdr.d.ts` lines 4–17]** Shipped mods use it heavily for `git`. **[app: `mods/changes/main.js`, `mods/files/main.js`]**

**Write the feed markdown: probably, two ways.**

- `writeTextFile(path, text, expected)` is a compare-and-swap write: it succeeds only if the file still equals `expected` (`null` creates), and replaces atomically. **[docs: `herdr.d.ts` line 32]** In the source it has no path restriction; "here only" in AGENTS.md means "this machine, not a remote one". **[source: `src/mods.rs` `writeTextFile`, `src/mod_files.rs` `write`]** The repo's security page says "The built-in file API limits writes to the app home", which reads as a contradiction. **[docs: docs/security.md]** My reading is that the limit belongs to the `fs/promises` module ("read in home, write under `~/.config/herdr-app`", AGENTS.md §The `herdr` module) and not to `writeTextFile`. **[inferred — test before relying on it]**
- `exec("feedr", [...])` writes wherever feedr writes. This is certain, and it keeps one writer for the feed format.

**State.** `localStorage` (per mod and props; stored in `data/<mod>/store.json`, 1 MiB per value, 8 MiB per store), and `shared(key)` / `setShared(key, value)` (visible to every mod, persisted in `shared.json`, re-renders all mods). **[docs: AGENTS.md §The files, §The `herdr` module]** **[app: `data/sheet-tabs/store.json`]** **[source: `src/mods.rs` lines 135–158]**

**Network.** `fetch`, `net.connect`, `websocket` are unrestricted. **[docs: AGENTS.md §The `herdr` module; docs/security.md]**

Cost note: since 0.1.18 each `exec`/`hc` call forks the whole app, and a burst of a few dozen at once can push renders past the limit. Run one command per refresh, not one per row. **[docs: issue #1529, open]**

## 4. What it can react to

There is **no event API**. A mod gets live snapshots, and `render(cx)` runs again whenever one changes: "spaces, agents, terminals, focus, theme, shared state. Don't poll those." **[docs: AGENTS.md §A mod]**

| feedr needs | What the mod has | Mark |
|---|---|---|
| Tab or pane created / closed | `spaces()` (each with its `tabs`), `panes()`, `terminals()`; compare with the previous render | docs: `herdr.d.ts` 109–160, 224–270 |
| Tab or pane focused | `focused()` → `{ space, tab, pane, terminal, agent, cwd }`; `TabInfo.active`, `PaneInfo.focused` | docs: `herdr.d.ts` 302 |
| Agent status | `agents()` → `status` (`working`, `blocked`, `done`, `idle`), `since`, `app`, `seq`, `pinned`, `address`, `pane`, `tab`, `space` | docs: `herdr.d.ts` 180–210 |
| Sub-agents | `terminals()` rows carry `parent` | docs: AGENTS.md §The model |
| Terminal labels | `terminals()` rows carry `labels` (as `hc ls --json`); written with `hc label <t> k=v` | docs: `herdr.d.ts` 263–270; docs/labels.md |
| Terminal text | `hc(["read", t])`; `terminalRows()` for an attached view | docs: AGENTS.md §The `herdr` module |
| File changed | `watchFolder` | see §3 |
| A key or palette command for this mod | `nextCommand()` | see §5 |
| Window hidden | `window()?.visible` | docs: `herdr.d.ts` 338 |

Consequences: **[inferred]**

- "On created / on closed" means diffing ids between renders. A mod sees the state after the change; it cannot veto or delay a close. Upstream request for real lifecycle events and a cancellable close hook is open ([#1016](https://github.com/herdrdev/herdr-app/issues/1016)).
- A mod copy only runs once its block has been shown, and "`<mod>.<command>` reaches shown copies only". A sidebar that was never shown, or whose layout is not the active one, reacts to nothing. Once started it keeps running while hidden. **[docs: AGENTS.md §Mods]**
- A mod cannot tell when its own pane is hidden ([#1155](https://github.com/herdrdev/herdr-app/issues/1155), open), and cannot observe which commands ran ([#1833](https://github.com/herdrdev/herdr-app/issues/1833), open).
- Agent status comes from the program itself (OSC 7501), not from screen scraping. **[docs: AGENTS.md §The model; herdr.dev/core]**

## 5. Keybindings and actions

**Running app commands.** `run(name, args)` runs any command from `herdr-app commands` — the same list keys, menus and `herdr-app do` use: `tab.new`, `tab.select`, `pane.split`, `pane.focus`, `pane.close`, `agent.focus`, `terminal.open`, `layout.toggle`, and so on. **[docs: AGENTS.md §Commands; `herdr.d.ts` line 102]**

**The mod's own commands.** A mod defines commands only by listening: `nextCommand()` resolves with a command name. They are delivered by `run("<mod>.<command>")`, by `herdr-app do <mod>.<command>`, by a key, or by a palette entry. **[docs: `herdr.d.ts` 535–542]** They carry **no arguments**: `nextCommand()` returns a bare string, and extra arguments are dropped silently. To pass a value, write it to `shared()` or a file first. **[docs: issue #835, open]**

**Keys.** Keys are not declared in the mod. They live in the user's `~/.config/herdr-app/keys.json`, in sections `global`, `layout:<name>`, `terminal`, `mod:<name>`; an action can be `"<mod>.<command>"`. **[docs: AGENTS.md §Keys]** A shared mod ships its own `keys.json` "with the keys it expects", and the installer merges it into the user's by hand, asking before replacing a key in use. **[docs: AGENTS.md §Layouts and mods other people made]** One catch: once the user's `keys.json` is edited at all, it stops receiving new default shortcuts on upgrade. **[docs: AGENTS.md §Keys]**

While the panel has the keyboard, plain keys (`j`, `k`, Enter) are handled in `on_key_down` and need no `keys.json` entry. **[docs: AGENTS.md §UI]**

**Command palette.** `"palette": [{ "title", "command", "args", "words" }]` in `mod.json` adds entries each time the palette opens; the command is an app command with arguments, or this mod's own command with none. **[docs: AGENTS.md §Mods]**

**From outside.** The `feedr` CLI can drive the window with `herdr-app do <command>` (a local control socket in the app home) and can reach the mod with `herdr-app do <mod>.<command>`. **[docs: `herdr-app --help`; docs/security.md]**

## 6. Install, update, reload, restart

**Install.** Copy the folder to `~/.config/herdr-app/mods/<name>/`. There is no install command and no registry client; the gallery at herdr.dev/mods lists public GitHub repos with the topic `herdr-mod`, and the documented way to add one is "ask your agent to copy it". A shared mod repo holds `mods/<name>/`, optionally `keys.json`, plus `RECIPE.md` and `preview.png`. **[docs: AGENTS.md §Layouts and mods other people made; herdr.dev/mods]** `HERDR_APP_HOME` picks another home (useful for tests). **[docs: `herdr-app --help`]**

**First appearance.** "The first time Herdr sees a folder, it docks one copy per `mod.json` into the shown layout (`"none"`: only where a layout or another mod puts it). After that, the layouts decide." **[docs: AGENTS.md §Mods]** How this behaves when the shown layout is the shipped, read-only `main` is not documented and I could not find the code. **[open question 1]**

**Placing it deliberately.** A layout block names the mod: `{ "type": "block", "content": { "mod": "feedr", "props": {…} } }`. But "Herdr's own layouts and mods are read-only. They are replaced whole on every start"; an edited shipped file is moved to `<name>-edited`. To change structure you clone the layout (`layout.clone {name: "main", as: …}`) and edit the clone, and "clones are yours and never updated". **[docs: AGENTS.md §Layouts]**

**Update.** Overwrite the files. Personal mods are never touched by app updates. **[docs: AGENTS.md §Layouts; README]**

**Reload.** Automatic. "Saving any file reloads every copy in place"; the old build's timers and tasks stop. A broken save keeps the old version running and the error shows in `herdr-app status`. **[docs: AGENTS.md §Mods]** No equivalent of the `reload-feedr` dance is needed. **[inferred]**

**Check.** `herdr-app check <mod folder>` loads and renders the mod once and exits nonzero with the error. It runs `init()` for real (guard side effects with `checking()`), and does not lay out or run later async states. It needs no open window, so it can run in CI wherever the app binary is installed. **[docs: AGENTS.md §Changing things safely, §Check before you finish]** `herdr-app shot file.png` saves the window as a PNG for visual checks. **[docs: AGENTS.md §Seeing the window]**

**After a restart.** Nothing to do. The mod belongs to the layout; when the app starts and shows the layout, the copy starts "the first time it shows". Mod panes are saved with their tab. Kept windows (`openOverlay({ kind: "window", key, keep: true })`) reopen. Terminals live in herdr-core and survive the window closing. **[docs: AGENTS.md §Mods, §The model]** So `[[startup]]` and `revive-sidebars` have no counterpart to build. **[inferred]**

## 7. Trust and safety

"Mods are trusted code: commands and network access (including `fetch`) are unrestricted." There is no permission prompt and no sandbox. **[docs: AGENTS.md §The `herdr` module; docs/security.md]** Commands that close things end terminals: `pane.close`, `tab.close`, `space.close` "end the terminals in them". A mod calling `run()` gets no confirmation dialog unless it opens one itself. **[docs: AGENTS.md §Commands]**

## 8. Worked example: the built-in sidebar (`sheet-side`)

All **[app]**, from `~/.config/herdr-app/mods/sheet-side/` and `~/.config/herdr-app/layouts/main.json`.

**Placement.** `mod.json` is `{ "place": "none" }`: the mod never docks itself. The `main` layout places it four times in a `sidebar` column (268 px, min 44, max 480), each copy with a different `props.part`:

```
root (row)
  sidebar (column, 268px)
    sidebar-top    block 46px   sheet-side {part: "top"}
    sidebar-lists  column
      spaces       block w=1    sheet-side {part: "spaces"}
      agents       block w=1    sheet-side {part: "agents"}
    sidebar-footer block 32px   sheet-side {part: "foot"}
  work (column)
    tabs           block 46px   sheet-tabs
    work-body … main {tab: "active"}, panel (files | changes)
```

So "the sidebar" is not one mod instance: it is a layout column of blocks. A new section in that column is one more block.

**Structure.** 1,385 lines over five files. `main.js` (164 lines) is one `View` that reads `props().part` in `init` and switches on it in `render`; the same mod also serves its own popup menus (`props().menu`). `spaces.js` (633) and `agents.js` (338) are plain classes that build rows. `menus.js` (197) draws popups. `sidebar.js` (53) holds fold/hide logic.

**Patterns worth copying.**

- Data straight from live functions in `render`: `agents()`, `spaces()`, `panes()`, `focused()`. No polling for these.
- Rows are `h_flex().id(...).hover(...).on_click(() => run("space.select", { id }))`.
- Width-aware: it finds its own node with `layout()` and draws a compact rail under 160 px.
- Fold/hide is done with commands: `run("layout.resize", { id: "sidebar", px })`, `run("layout.hide", { id: "sidebar" })`. `cmd-b` is bound to `layout.toggle:sidebar` in `keys.json`.
- Small state in `localStorage` (`idle.open`, `helpers.folded`); cross-mod state in `shared()` (sidebar width).
- `checking()` guards persistence so `herdr-app check` writes nothing.
- A gentle timer: `cx.timer.every(30000, …)` only while `window()?.visible`.
- `watchFolder` + `exec("git", …)` for each space's branch state (`spaces.js`).
- `hc(["label", address, "herdr.pinned=1"])` for state that should follow the terminal.
- Calls `setAgentOrder(...)` on render so `agent.next` / `agent.prev` follow the list as drawn.

Closer in shape to feedr: `mods/files/main.js` (290 lines) and `mods/changes/main.js` (336 lines) — a watched folder, a list, keyboard handling, `readTextFile`.

## 9. Is that enough for the feedr sidebar?

| feedr sidebar need | On the Herdr app | Verdict |
|---|---|---|
| Show the feed list | `readTextFile` + list UI, or `exec("feedr", …)` for parsed output | yes |
| Refresh on change | `watchFolder(feed dir)` | yes |
| Keyboard navigation in the list | `focusable` + `on_key_down` | yes |
| Add / edit an item | `Input`, or the shipped `prompt` dialog | yes |
| Claim, finish, reorder | `exec("feedr", …)`; maybe `writeTextFile` | yes (writer to be chosen) |
| Jump to the session working an item | `run("pane.focus", { terminal })` or `agent.focus` | yes, if the claim stores a terminal address |
| Show agent status per item | `agents()` / `terminals()` joined by terminal address or label | yes |
| Open a new agent for an item | `run("tab.new", { argv, task, focus })` | yes |
| One sidebar in every tab | It is part of the window, not of a tab | not needed |
| Survive restart | Layout-owned | not needed |
| Keybinding to toggle / focus it | `keys.json` entry + `layout.toggle:<id>` | yes, but the user's `keys.json` must be edited |

All **[inferred]** from the sections above; none prototyped.

## What a mod cannot do

- **Use HTML, CSS, a web view, Node, npm packages with native code, `setTimeout`.** **[docs: AGENTS.md §What you can and can't do]**
- **Draw outside its block** except through overlays, or change how a terminal draws text. **[docs: same]**
- **Read or change other mods' code at run time.** **[docs: same]** It also cannot filter or extend the shipped Spaces/Agents lists; changing them means cloning (upstream #1666, #289).
- **Subscribe to events.** No "tab created", "pane closed", "agent changed" callbacks; only snapshots and re-render. No veto on close. **[docs: issue #1016]**
- **Receive arguments on its own commands.** **[docs: issue #835]**
- **Stream a long-running process.** `exec` returns once, at exit, capped at 8 MiB and 10 minutes. `feedr thread watch` or `hc events` cannot be followed through `exec`. **[docs: `herdr.d.ts` lines 10–14]** (`net`/`websocket` exist in the runtime, but only as TCP `connect(host, port)`; no Unix-socket client is declared. **[app: `gpui-kit.d.ts` 22310–22321]**)
- **Declare its own keys.** Keys are the user's `keys.json`. **[docs: AGENTS.md §Keys]**
- **Edit the shipped `main` layout to add itself.** Shipped layouts are replaced on every start. **[docs: AGENTS.md §Layouts]**
- **Run before it is first shown, or receive commands while not shown.** **[docs: AGENTS.md §Mods]**
- **Read a file over 1 MiB with `readTextFile`,** or watch more than its share of 64 folders. **[docs: `herdr.d.ts`]**
- **Run as a terminal program.** A mod is not a pane running the Rust TUI; the existing ratatui sidebar cannot be reused as the mod. (The Rust sidebar could still run in an ordinary terminal pane on the app, but the map has decided against that.) **[inferred]**
- **Be sandboxed.** There is no permission model to declare or rely on. **[docs: docs/security.md]**

## Open questions

1. **Where does a personal mod with `"place": "left"` land on the shipped `main` layout, and does it stay after a restart?** AGENTS.md says it is docked on first sight, and also that `main` is read-only and replaced on every start. Whether the dock is stored as a "click" in `layouts/.state/`, and whether it lands inside the existing `sidebar` column or as a new column, is not documented and I did not find the code. This decides between "drop a folder in and it works" and "the user must run a cloned layout that never gets upstream updates". Needs a prototype in a scratch `HERDR_APP_HOME`.
2. **Can `writeTextFile` write outside `~/.config/herdr-app`?** Source says yes; docs/security.md suggests no. One test call settles it. It decides whether the mod can ever write the feed without `feedr`.
3. **Does `exec` find `feedr` on PATH when the app is started from Finder/Dock?** `herdr.d.ts` says exec uses "the user's real environment", and AGENTS.md says agent launches load login profiles on macOS, but README warns that Finder launches do not inherit shell variables. Not stated for `exec` specifically.
4. **What identifies "this session's terminal" for a claim?** `$HC_TERMINAL_ID` is the terminal address (per `herdr-app --skill`), and `terminals()` exposes labels. Whether a label written by `feedr` (`hc label`) is the right replacement for pane metadata tokens belongs to the herdr-core research ticket.
5. **How fast does `watchFolder` fire, and does it see atomic-rename writes of the feed file?** Documented as "the next time anything under `dir` changes"; latency and rename behaviour were not measured.
6. **How is the 50 ms render limit applied to a large list?** Only known from an issue. A feed of a few hundred rows should use a virtual list; not measured.
7. **Which version does the public repo HEAD correspond to?** The `[source]` facts were read at HEAD on 2026-12-10; the installed app is 0.1.21 (released 2026-12-08). They may differ.
