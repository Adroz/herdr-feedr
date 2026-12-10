#!/usr/bin/env bash
# The `toggle-feedr` action (bind it to a keybinding via a herdr `[[keys.command]]` of type
# "shell"): close the focused tab's feedr sidebar if it has one, otherwise open one there.
# A thin wrapper over `feedr sidebar --toggle` (src/tui/dock.rs's `toggle()`): a sidebar is
# per tab, so one open in another tab is left alone. Opening docks exactly like open-feedr.
# HERDR_BIN_PATH / HERDR_SOCKET_PATH, when set, pass through to feedr unchanged.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" && pwd)"
feedr_bin="${FEEDR_BIN_PATH:-$script_dir/../target/release/feedr}"

exec "$feedr_bin" sidebar --toggle
