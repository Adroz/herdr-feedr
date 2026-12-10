#!/bin/sh
# PROTOTYPE — throwaway. Opens a second Herdr app window on a scratch home and an
# isolated herdr-core (HC_SESSION), with the three feedr sidebar variants installed.
# Nothing touches ~/.config/herdr-app or the default herdr-core.
#   usage: prototype/herdr-app-sidebar/run.sh [scratch-home]     quit: run.sh --quit [scratch-home]
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
if [ "${1:-}" = "--quit" ]; then
  HERDR_APP_HOME=${2:-${TMPDIR:-/tmp}/feedr-proto-app-home} herdr-app do app.quit || true
  HC_SESSION=feedr-proto hc server stop || true
  exit 0
fi
export HERDR_APP_HOME=${1:-${TMPDIR:-/tmp}/feedr-proto-app-home} HC_SESSION=feedr-proto
mkdir -p "$HERDR_APP_HOME"
# A bare environment, like a Finder launch: the app builds PATH from the login shell itself.
(env -i HOME="$HOME" USER="$USER" SHELL="${SHELL:-/bin/zsh}" PATH=/usr/bin:/bin:/usr/sbin:/sbin TMPDIR="${TMPDIR:-/tmp}" \
  HERDR_APP_HOME="$HERDR_APP_HOME" HC_SESSION="$HC_SESSION" nohup /Applications/Herdr.app/Contents/MacOS/Herdr >/dev/null 2>&1 &)
until herdr-app status >/dev/null 2>&1; do sleep 1; done; sleep 2
mkdir -p "$HERDR_APP_HOME/mods" && cp -R "$HERE/mods/feedr-proto" "$HERDR_APP_HOME/mods/"
[ -f "$HERDR_APP_HOME/layouts/feedr-a.json" ] || herdr-app do layout.clone '{"name":"main","as":"feedr-a"}' >/dev/null
[ -f "$HERDR_APP_HOME/layouts/feedr-b.json" ] || herdr-app do layout.clone '{"name":"main","as":"feedr-b"}' >/dev/null
sleep 1; python3 "$HERE/patch.py" "$HERDR_APP_HOME"
herdr-app ls | grep -q '"spaces": *\[ *\]' && herdr-app do space.new "{\"name\":\"feedr demo\",\"folder\":\"$HOME\"}" >/dev/null || true
herdr-app do layout.switch '{"name":"feedr-a"}' >/dev/null
echo "Variants: ‹ › on the blue bar (or ←/→ with the panel focused). cmd-shift-j: floating window. cmd-j: hide/show column A."
