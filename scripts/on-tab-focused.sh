#!/usr/bin/env bash
# herdr-plugin.toml's `[[events]]` `tab.focused` hook: relaunch any sidebar or threads pane
# a herdr restart left as a bare shell that the startup hook did not get to.
#
# On a cold boot with many tabs, some restored shells can still be starting when
# on-startup.sh's wait runs out. This catches them the next time any tab is focused.
# With nothing to relaunch, `revive-sidebars` is one `herdr pane list`.
#
# `--fit`: a focus event means a client is attached, so the tab width is real. It sizes
# relaunched sidebars only; a threads pane keeps its restored size.
# The lock (revive-lock.sh) keeps this from running beside on-startup.sh or another
# focus event's run; a run that finds the lock held exits at once.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" && pwd)"
feedr_bin="${FEEDR_BIN_PATH:-$script_dir/../target/release/feedr}"
. "$script_dir/revive-lock.sh"

take_revive_lock || exit 0
"$feedr_bin" revive-sidebars --fit --wait 15
