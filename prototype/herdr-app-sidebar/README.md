# PROTOTYPE: the feedr sidebar as a native Herdr app mod

Throwaway. Answers [What does the feedr sidebar look like as a native mod?](https://github.com/Adroz/herdr-feedr/issues/94).
Three variants of the feedr sidebar in the Herdr app, switchable from the blue bar at the foot of the panel.

Run: `prototype/herdr-app-sidebar/run.sh` (quit: `run.sh --quit`). It opens a second Herdr app window on a scratch
`HERDR_APP_HOME` with its own herdr-core (`HC_SESSION=feedr-proto`). Your real window and terminals are not touched.
It reads the real feed and `feedr thread list --json`, read-only; clicks change memory only.

| | Where | Needs |
|---|---|---|
| A · Own column | a full-height column at the right edge; Feed / Threads toggle; `[ ]` boxes and the terminal sidebar's keys | a cloned layout |
| B · In Herdr's sidebar | two more sections (Feed, Threads) under Spaces and Agents, in the app's own style, one line per row | a cloned layout |
| C · Floating window | a window over the shipped `main` layout, feed left, threads right, toggled by a key | nothing |

Not real: the claim → terminal link (a claimed item is pinned to a live terminal by hash, marked "demo link"),
and the claims themselves when the feed has none (in-progress items get a fake one).

## Facts settled while building (Herdr app 0.1.21, herdr-core 0.1.23, macOS)

1. **A personal mod never docks itself into a shipped layout.** With `"place": "left"` it did not appear on `main`,
   live or after a restart, and was not added to `seen.json`. On a cloned layout the same mod docked at once, as a
   new outermost column. Source: `src/window.rs` `sync_folders` skips docking when the shown layout is shipped and
   `place` is not `"none"`. So a docked sidebar needs a cloned layout (which records `cloned_from` and gets no
   updates); without a clone the mod can only be an overlay (`mod.open`), a pane (`pane.split {mod}`) or a tab.
2. **`exec` finds `feedr` when the app has a bare, Finder-like environment** (`PATH=/usr/bin:/bin:/usr/sbin:/sbin`).
   The app merges the login shell's PATH (`$SHELL -lc`, so `.zprofile` / `.zshenv`, not `.zshrc`) and a few usual
   dirs, `~/.cargo/bin` and `~/.local/bin` among them, into its own PATH at start (`src/core_bin.rs`).
3. **`writeTextFile` writes outside the app home.** It created a file in an unrelated scratch folder. Its
   compare-and-swap is real: a second create of the same path was refused ("The file changed outside Herdr").

Also seen:

- The mod must not guess the feed's path: on macOS it is `~/Library/Application Support/herdr-feedr/`, not
  `~/.config/herdr-feedr/`. feedr needs to tell the mod (a `--json` on `feedr list`, or a paths command).
- `feedr list` has no `--json`; the prototype parses the markdown itself. `feedr thread list --json` was enough for threads.
- A `mod.open` overlay is not kept across a restart; a kept window needs `openOverlay({kind: "window", key, keep: true})`.
- `watchFolder` on the feedr config dir fired on feed and thread writes.
