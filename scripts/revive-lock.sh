# Sourced by on-startup.sh and on-tab-focused.sh: one `feedr revive-sidebars` at a time.
#
# Two runs typing into the same restored shell would put a second `exec` line into the
# running sidebar, so a hook that finds the lock held exits quietly. The lock is a
# directory holding its owner's pid; one left by a dead owner is taken over.
#
# Usage: take_revive_lock || exit 0

revive_lock_dir="${FEEDR_REVIVE_LOCK:-${TMPDIR:-/tmp}/herdr-feedr-revive.lock}"

take_revive_lock() {
  local owner
  if ! mkdir "$revive_lock_dir" 2>/dev/null; then
    owner="$(cat "$revive_lock_dir/pid" 2>/dev/null || true)"
    if [ -n "$owner" ] && kill -0 "$owner" 2>/dev/null; then
      return 1
    fi
    rm -rf "$revive_lock_dir"
    mkdir "$revive_lock_dir" 2>/dev/null || return 1
  fi
  echo "$$" >"$revive_lock_dir/pid"
  trap 'rm -rf "$revive_lock_dir"' EXIT
}
