#!/usr/bin/env bash
# herdr-plugin.toml's `[[startup]]` hook: start the facts puller, bring the sidebars back
# after a herdr restart, then make sure the managed overseer pane exists.
#
# The puller (`feedr thread puller`, SPEC §10.3) runs in the background, detached from this
# hook, and pulls GitHub every 2 minutes. Only one runs at a time: a second exits at once, so
# starting one on every herdr start is safe. It exits once herdr's socket stops accepting connections.
#
# herdr's session file records a plugin pane as only its cwd and label, not its command,
# so a restored session reopens every sidebar and threads pane as a bare shell in the plugin root.
# herdr runs this once the session is restored and its socket is ready (and again when a
# new server takes over in a live handoff); `feedr revive-sidebars` execs the sidebar (or threads pane)
# back into each of those shells, in place. See src/tui/dock.rs's `revive_sidebars`.
#
# No `--fit`: no client may be attached yet, so the tab width herdr reports can be its
# headless default rather than the real window's. `--wait` covers shells that are still
# reading their rc files when the hook fires; it returns as soon as none are left. A cold
# boot with ~35 tabs took longer than 120 s for every shell to go idle, so shells left
# over when the wait runs out are picked up by on-tab-focused.sh.
#
# Then `feedr thread overseer ensure` (SPEC §10.10): with `[threads] overseer = true` it opens
# the overseer pane, in a new unfocused tab, unless a pane labelled `feedr overseer` exists.
# It runs after the revive and under the same lock, so a restored overseer (relaunched by
# revive-sidebars, or still a starting shell) counts as present and never gets a twin.
# When herdr resumed the overseer's Claude session itself (`resume_agents_on_restore`), its
# watch died with the old server: ensure finds the agent idle with no `feedr thread watch`
# running and sends it the reload prompt. With the overseer off it does nothing.
#
# The puller starts before the lock is taken, so it starts even when another run holds
# the lock and this hook exits without reviving. No `exec`: the lock (revive-lock.sh)
# is released when this script exits.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" && pwd)"
feedr_bin="${FEEDR_BIN_PATH:-$script_dir/../target/release/feedr}"
. "$script_dir/revive-lock.sh"

nohup "$feedr_bin" thread puller </dev/null >/dev/null 2>&1 &

take_revive_lock || { echo "revive-sidebars: another run holds the lock"; exit 0; }
"$feedr_bin" revive-sidebars --wait 300
"$feedr_bin" thread overseer ensure
