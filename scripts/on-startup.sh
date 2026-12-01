#!/usr/bin/env bash
# herdr-plugin.toml's `[[startup]]` hook: bring the sidebars back after a herdr restart.
#
# herdr's session file records a plugin pane as only its cwd and label, not its command,
# so a restored session reopens every sidebar pane as a bare shell in the plugin root.
# herdr runs this once the session is restored and its socket is ready (and again when a
# new server takes over in a live handoff); `feedr revive-sidebars` execs the sidebar
# back into each of those shells, in place. See src/tui/dock.rs's `revive_sidebars`.
#
# No `--fit`: no client may be attached yet, so the tab width herdr reports can be its
# headless default rather than the real window's. `--wait` covers shells that are still
# reading their rc files when the hook fires; it returns as soon as none are left. A cold
# boot with ~35 tabs took longer than 120 s for every shell to go idle, so shells left
# over when the wait runs out are picked up by on-tab-focused.sh.
#
# No `exec`: the lock (revive-lock.sh) is released when this script exits.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" && pwd)"
feedr_bin="${FEEDR_BIN_PATH:-$script_dir/../target/release/feedr}"
. "$script_dir/revive-lock.sh"

take_revive_lock || { echo "revive-sidebars: another run holds the lock"; exit 0; }
"$feedr_bin" revive-sidebars --wait 300
