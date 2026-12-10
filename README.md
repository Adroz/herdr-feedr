# herdr-feedr

The feed rack for your herd — a markdown-backed to-do sidebar for [Herdr](https://herdr.dev), shared between you and your coding agents. You keep a plain to-do list; agents pull work from it, add their own, and report back — all through one file you can always open in any editor.

<img src="docs/screenshot.png" alt="The feedr sidebar: a Today panel with three items above sections of to-dos, two of them claimed by @claude" width="331">

- **One markdown file** (`~/.config/herdr-feedr/feed.md` by default): GFM checkboxes, `##` sections, an indented body per item for agent context. Hand edits are respected.
- **A sidebar in every tab**: click a checkbox to advance `[ ]` → `[~]` → `[x]`, click a title to edit, mark up to three items as **Today**, select text to copy.
- **Agents work the same list** through the `feedr` CLI and a shipped skill: they list, claim (`@agent(...)`), add, and hand items back for review (`[?]`).
- **Safe to share**: every write is locked and atomic, so you and your agents never lose each other's edits.

The design is in [docs/SPEC.md](docs/SPEC.md).

## Install

**Requirements:** [herdr](https://herdr.dev) 0.9.0+ on macOS or Linux. Windows isn't supported yet.

```sh
herdr plugin install Adroz/herdr-feedr
```

herdr clones the repo, runs `scripts/fetch-or-build.sh`, and registers the `feedr-sidebar` pane plus two actions: `open-feedr` (open or focus the current tab's sidebar, docked to the configured side, left by default) and `toggle-feedr` (close the current tab's sidebar if open, else open one). Then install the agent skill (see [Teach your agent](#teach-your-agent) below).

`fetch-or-build.sh` downloads the prebuilt binary released for this version on macOS (Apple silicon or Intel) and x86_64 Linux, and verifies its SHA-256. A [Rust toolchain](https://rustup.rs) is only needed on fallback: when there's no prebuilt for your platform (e.g. Linux arm64) or the download or checksum fails, it says why and runs `cargo build --release` instead.

Outside herdr, `cargo install --path .` gives you the `feedr` CLI, and `feedr sidebar` runs the sidebar in any terminal.

### Local development

Link this working tree instead of a published release:

```sh
herdr plugin link /path/to/herdr-feedr-sidebar
```

Rebuild loop while iterating:

1. Edit the code.
2. `cargo build --release`. (Re-running `herdr plugin link <path>` re-runs `scripts/fetch-or-build.sh`, which installs the *released* binary for this version over your build; set `FEEDR_FROM_SOURCE=1` to make it build your checkout instead.) herdr reads `herdr-plugin.toml` only at link time, so a manifest change (a new hook, action or pane) does need that re-link: `FEEDR_FROM_SOURCE=1 herdr plugin link <path>`.
3. Restart the sidebars so they pick up the new binary — herdr doesn't hot-reload a running pane's process. `bash scripts/reload-feedr.sh` does steps 2–3 for every open sidebar in every tab (`--dry-run` to preview, `--tab <id>` for one tab); or close and reopen a single one by hand (`toggle-feedr` twice).

`herdr plugin list` shows whether herdr-feedr loaded, with its pane and both actions.

### Live end-to-end tests

Two test suites touch real systems, so they're opt-in and pass trivially otherwise (CI):

- `FEEDR_E2E_HERDR=1 cargo test --test herdr_e2e` — sidebar auto-close against a throwaway herdr server (needs `herdr` on PATH, or `FEEDR_E2E_HERDR_BIN`). Each test starts its own server under temp `HOME`/XDG dirs and socket, so your running herdr, session and plugin registry are never touched.
- `FEEDR_E2E_CLIPBOARD=1 cargo test clipboard_e2e` (macOS) — a real clipboard round-trip through `pbcopy`/`pbpaste`; your clipboard's text is put back afterwards.

### Render snapshots

Sidebar layouts (Today panel, list, edit modal, Done archive, file view) are pinned as [`insta`](https://insta.rs) text snapshots in `src/tui/snapshots/`, so a layout change shows up as a reviewable diff. When `cargo test` fails on a snapshot:

1. `cargo install cargo-insta` (once).
2. `cargo insta review` — read each diff. Accept it only if the change is one you meant to make; otherwise fix the code.
3. Commit the updated `.snap` files with the change that caused them. Never commit `.snap.new` files.

A new snapshot test fails until its first `.snap` is accepted the same way. CI never writes snapshots, so an unreviewed one fails the build there. Snapshots are text only — colour and style are asserted in ordinary tests.

### Releasing

Bump `version` in `Cargo.toml`, `herdr-plugin.toml` and each skill's version line together, merge, then push a matching tag (`git tag v0.3.0 && git push origin v0.3.0`). `.github/workflows/release.yml` refuses a tag that doesn't match both manifests, then builds and publishes the binaries and `SHA256SUMS` that `fetch-or-build.sh` downloads.

### Bind keys

Bind the actions to keys in `~/.config/herdr/config.toml` (`type = "plugin_action"`, `command = "<plugin-id>.<action-id>"` — the same shape herdr-file-viewer uses for its own binding):

```toml
[[keys.command]]
key = "prefix+t"
type = "plugin_action"
command = "herdr-feedr.open-feedr"

[[keys.command]]
key = "prefix+shift+t"
type = "plugin_action"
command = "herdr-feedr.toggle-feedr"
```

(Pick keys that don't collide with existing bindings — check `~/.config/herdr/config.toml` for what's already taken.)

## Work threads pane

`feedr threads` shows your open work threads (recorded with `feedr thread …`, see `docs/SPEC.md` §10) grouped by state: Needs you, Ready to close, Waiting on others, Agent working, Parked and Unclaimed evidence. The top line says how old the pulled facts are; each group header counts its threads. Open it from herdr with the manifest's `feedr-threads` pane:

```sh
herdr plugin pane open --plugin herdr-feedr --entrypoint feedr-threads
```

or run `feedr threads` in any pane. Each thread takes two or three lines: its goal (up to two lines), then how long ago it was last reported on, after a short reason when there is one that its group doesn't already say.

| Key | Does |
|---|---|
| `↑`/`↓` (`k`/`j`) | Move the cursor |
| `Tab` | Jump to the next group |
| `Enter` | On a group header: open or close the group. On a thread: open its recall card |
| `Esc` | Leave the recall card (or click `← Esc` at its top left) |
| `r` | Re-pull the thread's PRs from GitHub now (`feedr thread pull <id>`) |
| `o` | Open the thread's PR in the browser |
| `a` | On unclaimed evidence: pick a thread to attach it to (`feedr thread attach <id> <evidence>`) |
| `d` | On unclaimed evidence: dismiss it until something new happens on it (`feedr thread dismiss <evidence>`) |
| `q` | Quit |

The recall card shows the thread's state and age, its goal, who it waits on, progress (not while it needs you), next step, its pulled facts, sessions and last report. The rest of the key map (`p`, `s`, `R`) is reserved: those keys do nothing until their features land. The pane reloads when a thread or the facts change.

### GitHub facts

The plugin's startup hook runs a puller in the background (`feedr thread puller`, one at a time) that searches your open PRs with `gh` every 2 minutes. Facts that need you (red CI, changes requested, a merge conflict) put a thread in Needs you whatever its report says, and a report the facts disagree with is flagged stale in yellow. It needs `gh` signed in. To scope the search, or when your repo marks review and conflict state with labels rather than GitHub's own fields, add to `config.toml`:

```toml
[threads.github]
search = "org:your-org"            # added to "is:pr is:open author:@me"

[threads.github.labels]            # label → fact, matched ignoring case
"your changes label" = "changes-requested"
"your conflict label" = "conflicted"
```

### Ticket-board facts

The puller also reads each ticket-board card a thread holds (`ticket:<id>` evidence) through the board's REST API, with a personal token from the macOS keychain. A card's section is its state (a done section counts as finished), and a new comment by someone else after your last story on the card puts the thread in Needs you. Without the config or a token, ticket evidence shows as unverified and nothing fails. Store the token with `security add-generic-password -a "$USER" -s <service> -w`, then add:

```toml
[threads.tickets]
api = "https://board.example.com/api/1.0"
project = "<board id>"             # the board whose section counts
done_sections = ["Done"]           # section names or ids
me = "<your user id>"              # comments by anyone else are for you
token_service = "<service>"        # keychain service holding the token
# token_account = "<account>"      # default: $USER
```

### CI facts

Every 5 minutes the puller also lists recent builds from your CI's REST API with `curl`, using a token it reads from the macOS keychain (`security find-generic-password -s <token_service> -w`). Deploy builds you started become deploy evidence with their result; a build a bot ran for you that opened a PR links that PR to you, so its GitHub facts are pulled too. Without the config or a token, deploy evidence shows as unverified and nothing fails.

```toml
[threads.ci]
api = "https://ci.example.com/api/your-org"  # builds are listed from <api>/pipelines/<p>/builds
token_service = "your-ci-token"    # keychain service holding the token
me = "your-ci-user-id"             # builds you started name this id
pipelines = ["your-deploy-pipeline", "your-batch-pipeline"]
started_by_key = "your-started-by-key"  # meta-data naming who a bot build ran for
pr_key = "your-pr-url-key"         # meta-data holding the URL of the PR a build opened

[threads.ci.deploy]                # a build is a deploy when any of these match
pipelines = ["your-deploy-pipeline"]
message_prefix = "Deploy "
item_env = "YOUR_ITEM_VAR"         # env var naming the deployed item
```

## Teach your agent

The feed is only half the point: agents work items off it. herdr-feedr ships a skill at
`skills/herdr-feedr/SKILL.md` that teaches them the protocol — claim before working, finish by
provenance, never edit the feed file directly.

herdr has no skill-delivery mechanism of its own (a plugin's `skills/` directory is inert
convention), so installing the skill is one explicit step:

```sh
npx skills add Adroz/herdr-feedr -g   # agent-neutral; needs Node
feedr skill install                   # same thing, no Node required
```

Either lands the canonical copy in `~/.agents/skills/herdr-feedr/` and links
`~/.claude/skills/herdr-feedr` at it. Those two paths are the only places `feedr skill install`
ever writes.

```sh
feedr skill status    # where it's installed, and whether it matches this binary
```

`scripts/fetch-or-build.sh` runs `feedr skill install --refresh-only`, which refreshes copies that
already exist and never creates one — so `herdr plugin install` updates an installed skill
without planting files in your home directory unasked.

For runners with no skill support, paste the skill's "golden rule" and "Finishing" sections into
your project's `AGENTS.md`.

`feedr skill install` also installs a second skill, `feedr-overseer` (same two homes, under its
own name). It turns one long-lived Claude session into the work-threads overseer: start a
session in its own herdr pane and tell it to be the overseer. It follows `feedr thread watch`
(thread reports, ready-to-close claims, confirms and herdr agent status, as NDJSON), gates each
ready-to-close claim with a fresh-eyes review and `/verify` in fresh subagents, sends failed
findings back to the working agent, and after you `feedr thread confirm <id>` (refused until
the gate passed) runs `/retro`, marks the thread done and closes the agent's pane. Retro
findings go to the thread's scratch dir and a findings queue (`[threads] findings_queue`,
default `findings.md` in the threads dir).

To keep the overseer open for good, turn on the managed overseer:

```toml
[threads]
overseer = true
# overseer_command = "claude"   # the agent command the pane runs (default `claude`)
```

On every herdr start, the plugin's startup hook runs `feedr thread overseer ensure`. When no pane
is labelled `feedr overseer`, it opens one in a new tab labelled the same, without switching your
tab, in the threads dir (or `$HOME` when that doesn't exist), running
`claude "<prompt to use the feedr-overseer skill and follow feedr thread watch>"`. With one present
it does nothing, so there is never a second overseer. You can run it by hand too.

After a herdr restart the overseer pane comes back as a bare shell, like the sidebar. The revive
hooks relaunch it in place: `claude --resume <id> "<prompt to re-read the skill and restart the
watch>"` when herdr kept the pane's Claude session id, else a fresh overseer. They type only into
an idle shell. If herdr's own `[session] resume_agents_on_restore` brings the Claude session back
first, the startup hook's `ensure` finds that agent idle with no `feedr thread watch` running in
its pane, and
sends it the same prompt `reload` sends. A live handoff keeps the watch running, so nothing is
sent then. Close the pane (quit the agent) to stop the overseer until the next
herdr start; set `overseer = false` to stop it for good.

After updating feedr, run `feedr thread overseer reload`: it refreshes both installed skills,
then prompts the running overseer (through `herdr agent prompt --wait`) to read its skill again,
restart `feedr thread watch` and reply with what changed. It fails, and says so, when no overseer
is running, when the overseer is blocked, or when it doesn't finish within `--timeout` (5 minutes).

## Agent identity

`feedr claim` stamps the claiming agent's ref so the sidebar can jump to its pane. The ref
resolves from `--agent`, then `FEEDR_AGENT`, then `herdr pane current`, then
`CLAUDE_CODE_SESSION_ID` — the last two carry the same session id, so claims work inside and
outside herdr:

```sh
feedr whoami          # claude:2f62ad27-… (from herdr pane current)
```

It never claims untagged: an unlinked claim is a dead link, so unresolvable identity fails loudly.

A claim isn't permanent. `feedr unclaim <item>` clears the tag and puts the item back to `[ ]`;
agents may release only their own claims, while you (and the sidebar's `[ Release ]` button, shown
on a claimed item's edit modal) may release anyone's. In the sidebar, an `@agent` sub-line carries
a live marker when herdr can see that session — no marker means "not visible", never "dead".

## Claude Code hooks

Two hooks keep work threads honest (SPEC §10.5). `SessionStart` tells a resumed session which
thread it is on, with the thread's goal and last report, so it carries on instead of starting a
new one. A new session in a herdr pane whose last thread is still open (after `/clear`, say) is
told to ask you whether to continue that thread or park it; a session with no thread at all gets
one line suggesting `feedr thread start` when it is a piece of work with an outcome. `Stop`
blocks a session from stopping when it pushed, opened a PR or commented after its
last `feedr thread report`, or when its last report still says `agent-working`. A session with no
thread that took no outward action stops freely, so a quick question makes no thread.

Add both to `~/.claude/settings.json` (or a project's `.claude/settings.json`):

```json
{
  "hooks": {
    "SessionStart": [
      { "hooks": [{ "type": "command", "command": "feedr thread hook session-start" }] }
    ],
    "Stop": [
      { "hooks": [{ "type": "command", "command": "feedr thread hook stop" }] }
    ]
  }
}
```

The `Stop` hook counts `git push`, `gh pr create`, `gh pr comment` and `gh pr review` as outward
actions. To count your deploy command too, list every pattern in `config.toml`; the list replaces
the defaults:

```toml
[threads.hooks]
outward_actions = ["git push", "gh pr create", "gh pr comment", "gh pr review", "deploy-tool run"]
```

### Priorities

To link threads to your priorities, point feedr at your priorities list, a markdown checklist
whose items start with a `{slug}`, such as `- [ ] {ship-v2} Ship v2 of the importer`:

```toml
[threads]
priorities_path = "/path/to/priorities.md"
```

Then `feedr thread start <goal> --priority ship-v2` or `feedr thread set <id> priority ship-v2`
links a thread, and its recall card shows the priority's text. feedr never writes the list.

## Copying text

In the edit modal and the read-only Done archive and file views, dragging over text copies it on release; a double-click copies the word under the pointer and a triple-click the whole line. Ctrl+C copies the current selection again. For anything else on screen, including the sidebar list, use herdr copy mode: `prefix+[`, then `v` to select and `y` to copy.
