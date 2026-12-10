---
status: accepted
---

# feedr moves to the Herdr app and leaves terminal herdr

feedr was built as a plugin for terminal herdr. herdr's future is the Herdr app, a separate product with its own terminals (herdr-core), its own CLIs (`hc`, `herdr-app`) and JavaScript mods in place of plugins. We first planned one feedr that served both with full parity. The human dropped that on 2026-12-10: feedr targets the Herdr app only, and the terminal-only code is removed once the app side does every job.

## Decisions

- **One target.** feedr does not find out which herdr it is in. `HC_TERMINAL_ID` set means "this process is in an app terminal"; unset means it has no terminal (the mod, a plain shell), and the feed and thread commands still work.
- **The mod is a thin view.** The `feedr` binary does all reading, parsing, rules and writing. The mod runs `feedr … --json`, draws the result and sends every change back as a `feedr` command; a folder watch only wakes it. It never parses or writes the feed or a thread itself.
- **The mod ships inside the binary.** Its source is `mod/feedr/` (`main.js`, `mod.json`), plain JavaScript with `// @ts-check`, embedded and stamped with the crate version as the skills are. `feedr mod install` writes it to `~/.config/herdr-app/mods/feedr/`; `feedr mod status` says whether the copy matches. The mod sends its stamp on each call, and a `feedr` of another version answers "run `feedr mod install`" in place of data.
- **The binary is delivered by an install script.** It puts the checksum-verified release binary in `~/.local/bin` (which the app adds to its PATH) and runs `feedr mod install`. `cargo install` is the fallback. The plugin route (`herdr plugin install`) goes away with terminal herdr.
- **App calls sit behind one job-level seam.** Listing agents, focusing one, opening a tab that runs one, prompt-and-wait, read, close, following status and labelling a terminal are one interface over `hc` and `herdr-app do`, so tests fake it.
- **Cutover: build beside, switch once.** Until the cutover no build ticket may break feedr on terminal herdr, because the overseer and the gate that review the build run there. After the human moves, the last ticket removes the sidebar and threads TUI, the dock, auto-close, revive, the herdr socket client, `herdr-plugin.toml` and its scripts. There is no terminal sidebar afterwards, in herdr or in a plain terminal.

## Considered options

- **One binary, two adapters, full parity on both.** Dropped: about half of `src/` is terminal-only, few calls map one-to-one, and the human is moving to the app. Every job would be specified, built and tested twice for a herdr that is being left.
- **Freeze the terminal code in place.** Rejected: code that still compiles still costs every refactor.
- **A mod that parses the feed itself** (as the prototype did). Rejected: a second parser and a second copy of the rules (Today's cap, the click cycle, who may release a claim), in untested JavaScript.
- **Move to the app now and fill gaps while living there.** Rejected: it breaks the review gate in the middle of the build it has to review.

## Consequences

- Every sidebar refresh starts a `feedr` process. Small at feed sizes; revisit if it shows.
- `feedr list` and the other read commands need `--json` forms they lack today.
- Between the first build ticket and the cutover the repo holds both sidebars.
