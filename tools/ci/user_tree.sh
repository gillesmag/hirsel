#!/bin/bash
# Give a hosted runner the systemd user manager and delegated cgroup v2 subtree the host sentinel's
# tests run in (NEW-REDS-5350: //:core-evaluator-cgroup, //:hirsel-compiler-unittest and the
# `requires-user-scope` leaves need both).
#
#   user_tree.sh provision     start the runner user's manager and export its bus to later steps
#   user_tree.sh run CMD...    run CMD from a cgroup under the manager's app.slice, as on the host
#
# The tests probe what the sentinel has: their process's parent cgroup delegates `memory` and `pids`
# and its cgroup.procs is writable (hirsel-compiler's CgroupGuard), and `systemd-run --user --scope`
# can adopt them. A step shell starts in the runner's system cgroup, which the unprivileged manager
# cannot adopt from, so `run` moves itself into the manager's tree with sudo before CMD starts. A
# failed probe is an `::error::` and CMD still runs, so the other leaves keep their verdicts.
set -euo pipefail
uid=$(id -u)
export XDG_RUNTIME_DIR="/run/user/$uid"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
app="/sys/fs/cgroup/user.slice/user-$uid.slice/user@$uid.service/app.slice"

memlock() {
  echo "memlock: ulimit -l $(ulimit -l); $(grep 'Max locked memory' /proc/self/limits)"
}

case "${1:-}" in
  provision)
    sudo loginctl enable-linger "$USER"
    sudo systemctl start "user@$uid.service"
    for _ in $(seq 100); do
      [[ -S "$XDG_RUNTIME_DIR/bus" ]] && break
      sleep 0.1
    done
    systemctl --user start app.slice
    if [[ -n "${GITHUB_ENV:-}" ]]; then
      echo "XDG_RUNTIME_DIR=$XDG_RUNTIME_DIR" >> "$GITHUB_ENV"
      echo "DBUS_SESSION_BUS_ADDRESS=$DBUS_SESSION_BUS_ADDRESS" >> "$GITHUB_ENV"
    fi
    echo "user manager: $(systemctl --user is-system-running || true); app.slice delegates" \
      "$(cat "$app/cgroup.controllers")"
    memlock
    ;;
  run)
    shift
    (( $# )) || { echo 'usage: user_tree.sh run CMD...' >&2; exit 2; }
    problem=""
    leaf="$app/hirsel-ci-$$"
    if echo '+memory +pids' > "$app/../cgroup.subtree_control" &&
      echo '+memory +pids' > "$app/cgroup.subtree_control" &&
      mkdir "$leaf" && echo $$ | sudo tee "$leaf/cgroup.procs" > /dev/null; then
      # Replay CgroupGuard::try_create_under on the parent the tests will use.
      probe="$app/hirsel-probe-$$"
      { grep -qw memory "$app/cgroup.subtree_control" && grep -qw pids "$app/cgroup.subtree_control" &&
        [[ -w "$app/cgroup.procs" ]] && mkdir "$probe" &&
        grep -qw memory "$probe/cgroup.controllers" && grep -qw pids "$probe/cgroup.controllers" &&
        echo 268435456 > "$probe/memory.max" && echo 0 > "$probe/memory.swap.max" &&
        echo 1 > "$probe/pids.max"; } || problem="no delegated memory+pids subtree at $app"
      rmdir "$probe" 2> /dev/null || true
      scope_error=$(systemd-run --user --scope --quiet true 2>&1) ||
        problem="${problem:+$problem; }systemd-run --user --scope: $scope_error"
    else
      problem="could not join $app"
    fi
    echo "user tree: $(cat /proc/self/cgroup); app.slice subtree_control" \
      "$(cat "$app/cgroup.subtree_control" 2> /dev/null || true)"
    memlock
    [[ -z "$problem" ]] || echo "::error::user_tree.sh: $problem; delegated-cgroup and user-scope laws will fail"
    # Buck2's daemon, and so every test, inherits the cgroup it starts in: stop one started outside.
    [[ ! -x .buck2/bin/buck2 ]] || .buck2/bin/buck2 kill > /dev/null 2>&1 || true
    exec "$@"
    ;;
  *)
    echo 'usage: user_tree.sh provision | run CMD...' >&2
    exit 2
    ;;
esac
