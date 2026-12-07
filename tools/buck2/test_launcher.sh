#!/bin/sh
# Run one libtest harness (or gate command) as `cargo test` would: from its
# package directory (HIRSEL_TEST_CWD), with an existing CARGO_TARGET_TMPDIR,
# the pinned LLVM as LLVM_SYS_231_PREFIX (its bin first on PATH, for tests that
# run `clang` by name, and its lib on the loader path), and test threads and
# campaign workers bounded by the action's CPU share.
set -eu
# Workers can mount the supervisor's public trust.hcfg and signed depot/ here.
# Start with the environment declared by Buck; arbitrary host credentials and
# the host's writable Cargo, Hirsel and XDG homes must not follow the mirror.
if [ -n "${HIRSEL_TEST_DEPOT_SPOT_CHECKS:-}" ]; then
  case " $HIRSEL_TEST_DEPOT_SPOT_CHECKS " in
    *" ${TEST_TARGET#root} "*) HIRSEL_TEST_DISABLE_DEPOT=1 ;;
  esac
fi
if [ -z "${HIRSEL_TEST_DISABLE_DEPOT:-}" ] &&
   [ "$(uname -sm)" = "Linux x86_64" ]; then
  config="${HIRSEL_DEPOT_CONFIG:-/run/hirsel-test-depot/trust.hcfg}"
  if [ -n "${HIRSEL_DEPOT_CONFIG:-}" ] || [ -f "$config" ]; then
    root_dir="$(dirname -- "$config")"
    [ "$config" = "$(realpath -e -- "$config")" ] && [ -d "$root_dir/depot" ] &&
      [ "$(basename -- "$config")" = trust.hcfg ] &&
      findmnt -rnR -M "$root_dir" -o VFS-OPTIONS | awk -F, '$1 != "ro" {bad=1} END {exit bad || NR==0}' || {
        echo 'test_launcher.sh: a dedicated read-only Depot mount is required' >&2; exit 2;
      }
    if [ "$1" = --depot-environment ]; then
      shift
    else
      exec python3 -c '
import os, sys
config, script, *args = sys.argv[1:]
names = os.environ.get("HIRSEL_TEST_ACTION_ENV", "").split()
names += ["TMPDIR", "HIRSEL_TEST_CACHE_ROOT", "HIRSEL_TEST_FILTER_CASES", "HIRSEL_TEST_ACTION_ENV",
          "HIRSEL_TEST_SUPERVISED", "HIRSEL_TEST_PHASE_DIR", "HIRSEL_TEST_REPORT_ACTIVE", "HIRSEL_OPERATOR_TEST_ROOT",
          "HIRSEL_TEST_SMALL_TMPFS_DIR", "HIRSEL_TEST_NETNS_ENTERED"]
env = {name: os.environ[name] for name in names if name in os.environ}
env.update(PATH="/usr/local/bin:/usr/bin:/bin", HIRSEL_DEPOT_CONFIG=config)
os.execve("/bin/sh", ["sh", script, "--depot-environment", *args], env)
' "$config" "$0" "$@"
    fi
  fi
else
  unset HIRSEL_DEPOT_CONFIG
fi
# Outermost: the leaf's wall budget (tools/buck2/leaf_timeouts.bzl). Past it the supervisor kills
# the whole owned process tree, bwrap and pool reporter included, and exits 124 (a `timeout` red).
if [ -n "${HIRSEL_TEST_TIMEOUT_S:-}" ] && [ -z "${HIRSEL_TEST_SUPERVISED:-}" ]; then
  HIRSEL_TEST_SUPERVISED=1 exec python3 "$HIRSEL_TEST_LEAF_SUPERVISOR" --timeout "$HIRSEL_TEST_TIMEOUT_S" -- sh "$0" "$@"
fi
if [ -n "${HIRSEL_TEST_REPORTER:-}" ] && [ -z "${HIRSEL_TEST_REPORT_ACTIVE:-}" ]; then
  exec python3 "$HIRSEL_TEST_REPORTER" sh "$0" "$@"
fi
# The dedicated Exec laws use no network and run on the host without bwrap isolation.
# Namespace laws enter their own namespace without bwrap as well.
# Other tests run in a network namespace whose only interface is lo, so only
# the test reaches the loopback ports it listens on. Programs on a developer
# host probe new loopback listeners (one connects and sends `GET /` to each),
# which stopped test servers and added foreign requests to what tests
# observed. A pool worker's action sandbox already is such a namespace, and
# forbids nesting another. Elsewhere the launcher enters one through bwrap:
# where AppArmor restricts unprivileged user namespaces, only bwrap's profile
# may bring up lo. The namespace is read from /proc/self/net, which follows
# the calling process; /sys/class/net shows whoever mounted sysfs.
only_lo() {
  [ "$(awk 'NR > 2 { sub(":", "", $1); print $1 }' /proc/self/net/dev)" = lo ]
}
# A bubblewrap user namespace maps the operator UID but shows all other owners
# (including root) as the same overflow UID. Give operator-pin tests a real
# operator-owned ancestor for their pins while preserving loopback isolation.
operator_root="${HIRSEL_TEST_OPERATOR_ROOT:-}"
case "${1:-}" in
  */operator_remote.py | operator_remote.py | \
  */deploy_e2e_golden_path.py | deploy_e2e_golden_path.py | \
  */store_restore.py | store_restore.py | \
  */store_host_recovery.py | store_host_recovery.py | \
  */cold_wake_probe.py | cold_wake_probe.py | \
  */ingress_front.py | ingress_front.py | \
  */fleet_deploy_delivery.py | fleet_deploy_delivery.py | \
  */fleet_host_erase.py | fleet_host_erase.py | \
  */fleet_host_move.py | fleet_host_move.py | \
  */fleet_journal_law.py | fleet_journal_law.py | \
  */fleet_link_grant.py | fleet_link_grant.py | \
  */core_store_no_sync.py | core_store_no_sync.py | \
  */runner_tests.py | runner_tests.py)
    operator_root=1 ;;
esac
if [ -n "$operator_root" ] && [ -z "${HIRSEL_OPERATOR_TEST_ROOT:-}" ] && [ -z "${HIRSEL_TEST_POOL:-}" ]; then
  set -- sh "$0" "$@"
  for entry in /*; do
    set -- --dev-bind "$entry" "$entry" "$@"
  done
  HIRSEL_OPERATOR_TEST_ROOT=/ HIRSEL_TEST_NETNS_ENTERED=1 exec bwrap --unshare-net --die-with-parent --tmpfs / "$@"
fi
# HIRSEL_TEST_SMALL_TMPFS=BYTES asks for a tmpfs of that size, mounted in the same
# bwrap namespace at HIRSEL_TEST_SMALL_TMPFS_DIR, for laws that need a nearly full
# filesystem. bwrap cannot nest, so such a test runs on the host, never the pool.
if [ -z "${HIRSEL_TEST_NATIVE_EXEC:-}${HIRSEL_TEST_OWNS_NETNS:-}" ] && { ! only_lo || [ -n "${HIRSEL_TEST_SMALL_TMPFS:-}" ]; }; then
  # The marker only stops a second entry: the namespace itself decides.
  if [ -n "${HIRSEL_TEST_NETNS_ENTERED:-}" ]; then
    if ! only_lo; then
      echo "test_launcher.sh: bwrap --unshare-net did not give a namespace with only lo" >&2
      exit 2
    fi
  else
    if ! command -v bwrap >/dev/null 2>&1; then
      echo "test_launcher.sh: tests run in a network namespace with only lo; this one has other interfaces and bwrap (bubblewrap) is not on PATH to enter one" >&2
      exit 2
    fi
    if [ -z "${HIRSEL_TEST_SMALL_TMPFS:-}" ]; then
      HIRSEL_TEST_NETNS_ENTERED=1 exec bwrap --unshare-net --dev-bind / / --die-with-parent sh "$0" "$@"
    fi
    small_tmpfs="$(mktemp -d "${TMPDIR:-/tmp}/hirsel-small-tmpfs.XXXXXX")"
    status=0
    HIRSEL_TEST_NETNS_ENTERED=1 HIRSEL_TEST_SMALL_TMPFS_DIR="$small_tmpfs" bwrap --unshare-net --dev-bind / / --die-with-parent \
      --size "$HIRSEL_TEST_SMALL_TMPFS" --tmpfs "$small_tmpfs" sh "$0" "$@" || status=$?
    rmdir "$small_tmpfs"
    exit "$status"
  fi
fi
unset HIRSEL_TEST_NETNS_ENTERED
root="$(pwd)"
# Keep SDK copies on the executor's original scratch filesystem, before the
# recording tests select their ancestry-safe /dev/shm TMPDIR.
native_inputs_tmp="${TMPDIR:-/tmp}"
# The pool binds the operation's disk scratch at /tmp. Use the same default
# on the host, where the caller can set TMPDIR to /dev/shm, or /var/tmp where
# the host's /tmp is a tmpfs.
cache_root="${HIRSEL_TEST_CACHE_ROOT:-/tmp}"
if [ -z "${HIRSEL_TEST_CACHE_ROOT:-}" ] && [ "$(stat -f -c %T /tmp)" = tmpfs ]; then
  cache_root=/var/tmp
fi
mkdir -p -- "$cache_root"
cache_fs="$(stat -f -c %T -- "$cache_root")"
if [ "$cache_fs" = tmpfs ]; then
  printf 'test_launcher.sh: cache root %s is on tmpfs. Set HIRSEL_TEST_CACHE_ROOT to a disk directory.\n' "$cache_root" >&2
  exit 2
fi
scratch_owner="$(realpath "${HIRSEL_SCRATCH_OWNER:-$root/tools/buck2/scratch.py}")"
scratch=""
action_scratch=""
cache_scratch=""
private_native_inputs=""
cleanup_scratch() {
  status=$?
  keep_scratch=""
  if [ "$status" -ne 0 ]; then
    keep_scratch="${HIRSEL_KEEP_TEST_SCRATCH:-}"
  fi
  for owned in "$private_native_inputs" "$cache_scratch" "$action_scratch" "$scratch"; do
    [ -n "$owned" ] || continue
    if python3 "$scratch_owner" release "$owned" '' "$$" "$keep_scratch"; then
      [ -z "$keep_scratch" ] || printf 'Kept failed test scratch at %s\n' "$owned" >&2
    fi
  done
}
trap cleanup_scratch 0
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
# Scratch lives outside the project: Buck2 watches the project tree and stops
# at a file name that is not UTF-8, which native launch tests create on purpose.
# One directory per checkout, linked in atomically, since launchers that share a
# checkout run concurrently: host tests here, and pool-labelled tests too under
# `prepare.py --local` (hosted CI), where every action shares one checkout.
# Leases retain the target until the last launcher exits. Replace a pre-link
# directory by rename before removing it.
if [ -n "${HIRSEL_TEST_POOL:-}" ]; then
  # A pool action's private /dev tmpfs is mounted at its root.
  action_root=/dev/shm
else
  action_root="$native_inputs_tmp"
  # The file-ring law checks O_DIRECT on its temporary journal segment.
  if [ -n "${HIRSEL_TEST_REQUIRE_FILE_RING:-}" ]; then
    action_root="$cache_root"
  fi
fi
scratch="$(python3 "$scratch_owner" create "$action_root" hirsel-test- "$$" '' "$(printf %s "$root" | cksum | cut -d' ' -f1)")"
mkdir -p "$scratch" "$(dirname "$HIRSEL_TEST_TMPDIR")"
until [ "$(readlink "$HIRSEL_TEST_TMPDIR" || true)" = "$scratch" ]; do
  if [ -d "$HIRSEL_TEST_TMPDIR" ] && [ ! -L "$HIRSEL_TEST_TMPDIR" ] &&
    mv -T "$HIRSEL_TEST_TMPDIR" "$HIRSEL_TEST_TMPDIR.stale.$$" 2>/dev/null; then
    rm -rf "$HIRSEL_TEST_TMPDIR.stale.$$"
  fi
  ln -sfn "$scratch" "$HIRSEL_TEST_TMPDIR.$$"
  mv -T "$HIRSEL_TEST_TMPDIR.$$" "$HIRSEL_TEST_TMPDIR" 2>/dev/null || rm -f "$HIRSEL_TEST_TMPDIR.$$"
done
# Put even anonymous tempfile directories under an owned action directory.
# The shared checkout symlink above only serves compile-time CARGO_TARGET_TMPDIR.
action_scratch="$(python3 "$scratch_owner" create "$action_root" hirsel-action- "$$" '')"
cache_scratch="$(python3 "$scratch_owner" create "$cache_root" hirsel-cache- "$$" '')"
native_input_materializer=""
# Each test also gets its own empty HOME and config and state directories, so
# the host's ~/.config/hirsel/config.hcfg (schema limits, foreign arguments,
# remote cache and registry routes), git config and operation receipts never
# decide a result. A test that needs configuration writes its own. Host tests
# that build the config exporter still find the Rust toolchain: name its homes
# explicitly before HOME moves.
if [ -n "${HOME:-}" ]; then
  [ -n "${CARGO_HOME:-}" ] || [ ! -d "$HOME/.cargo" ] || export CARGO_HOME="$HOME/.cargo"
  [ -n "${RUSTUP_HOME:-}" ] || [ ! -d "$HOME/.rustup" ] || export RUSTUP_HOME="$HOME/.rustup"
fi
export TMPDIR="$action_scratch/tmp"
export HOME="$action_scratch/home"
export XDG_CONFIG_HOME="$action_scratch/config"
export XDG_STATE_HOME="$action_scratch/state"
export XDG_CACHE_HOME="$cache_scratch/cache"
export XDG_DATA_HOME="$cache_scratch/data"
export XDG_RUNTIME_DIR="$action_scratch/runtime"
export HIRSEL_NO_RESIDENT="${HIRSEL_NO_RESIDENT:-1}"
mkdir -m 700 "$TMPDIR" "$HOME" "$XDG_CONFIG_HOME" "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR"
if [ -n "${LLVM_SYS_231_PREFIX:-}" ]; then
  LLVM_SYS_231_PREFIX="$(cd "$LLVM_SYS_231_PREFIX" && pwd)"
  export LLVM_SYS_231_PREFIX
fi
if [ -n "${HIRSEL_NATIVE_ENVIRONMENT:-}" ]; then
  # The shared CAS inode's ctime may change when another action creates or
  # removes a hard link. Detach every tool/shared-library file before strict
  # native hashing; preserve private aliases and the existing input bytes.
  native_input_materializer="$(realpath "${HIRSEL_PRIVATE_NATIVE_INPUTS:?missing native input materializer}")"
  unset HIRSEL_PRIVATE_NATIVE_INPUTS
  # Each row of tools/buck2/native-toolchain/environment.tsv is a variable, the
  # toolchain whose tree HIRSEL_TOOLCHAIN_<TARGET> names, and a path inside it.
  # A PATH row prepends its directory, for tools tests run by name (git).
  trees=""
  while IFS="$(printf '\t')" read -r variable target path; do
    case "$variable" in "" | "#"*) continue ;; esac
    name="HIRSEL_TOOLCHAIN_$(printf '%s' "$target" | tr '[:lower:]-' '[:upper:]_')"
    eval "tree=\${$name}"
    value="$(cd "$tree" && pwd)/$path"
    if [ "$variable" = PATH ]; then
      export PATH="$value:${PATH:-/usr/bin:/bin}"
    else
      export "$variable=$value"
    fi
    trees="$trees $name"
  done < "$HIRSEL_NATIVE_ENVIRONMENT"
  unset HIRSEL_NATIVE_ENVIRONMENT $trees
fi
# Listing and empty shards never execute native work, so do not copy an SDK.
materialize_native_inputs() {
  [ -n "$native_input_materializer" ] || return 0
  for argument in "$@"; do
    case "$argument" in --list | --help | -h) return 0 ;; esac
  done
  private_native_inputs="$(python3 "$scratch_owner" create "$native_inputs_tmp" hirsel-native-inputs- "$$" '')"
  LLVM_SYS_231_PREFIX="$(python3 "$native_input_materializer" "$LLVM_SYS_231_PREFIX" "$private_native_inputs/llvm")"
  export LLVM_SYS_231_PREFIX
  export PATH="$LLVM_SYS_231_PREFIX/bin:$PATH"
  export LD_LIBRARY_PATH="$LLVM_SYS_231_PREFIX/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
}
if [ -n "${LLVM_SYS_231_PREFIX:-}" ]; then
  export PATH="$LLVM_SYS_231_PREFIX/bin:${PATH:-/usr/bin:/bin}"
  export LD_LIBRARY_PATH="$LLVM_SYS_231_PREFIX/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi
# defs.bzl passes the executor's effective CPU reservation explicitly: a
# worker's cgroup files need not be visible inside its action sandbox. Never
# infer a pool reservation from the worker host's CPU count.
jobs="${HIRSEL_TEST_CPUS:-}"
case "$jobs" in
  "")
    if [ -n "${HIRSEL_TEST_POOL:-}" ]; then
      echo "test_launcher.sh: pool action requires HIRSEL_TEST_CPUS" >&2
      exit 2
    fi
    jobs="$(nproc 2>/dev/null || echo 1)"
    [ "$jobs" -le 4 ] || jobs=4 ;;
  *[!0-9]* | 0) echo "test_launcher.sh: invalid HIRSEL_TEST_CPUS=$jobs" >&2; exit 2 ;;
esac
# A visible, tighter cgroup quota and caller settings can only reduce it.
cgroup="$(sed -n 's/^0:://p' /proc/self/cgroup 2>/dev/null)" || cgroup=""
while :; do
  if read -r quota period 2>/dev/null < "/sys/fs/cgroup${cgroup%/}/cpu.max" && [ "$quota" != max ]; then
    cpus=$((quota / period))
    [ "$cpus" -ge 1 ] || cpus=1
    [ "$cpus" -ge "$jobs" ] || jobs=$cpus
  fi
  [ -n "$cgroup" ] && [ "$cgroup" != / ] || break
  cgroup="${cgroup%/*}"
done
# The run's memory grant (defs.bzl) caps its data before anything runs, so
# scripts and the native programs a test launches are capped too; hirsel
# binaries set the same limit again and name it when they reach it. The limit
# is soft: only a sanitizer's child lifts it (AddressSanitizer maps terabytes
# of shadow address space), and the pool's reservation still bounds that run.
if [ -n "${HIRSEL_MEMORY_LIMIT:-}" ]; then
  case "$HIRSEL_MEMORY_LIMIT" in
    *K) limit_kb="${HIRSEL_MEMORY_LIMIT%K}" ;;
    *M) limit_kb="$((${HIRSEL_MEMORY_LIMIT%M} * 1024))" ;;
    *G) limit_kb="$((${HIRSEL_MEMORY_LIMIT%G} * 1024 * 1024))" ;;
    *) limit_kb="$((HIRSEL_MEMORY_LIMIT / 1024))" ;;
  esac
  ulimit -S -d "$limit_kb"
fi
RUST_TEST_THREADS="${RUST_TEST_THREADS:-$jobs}" HIRSEL_JOBS="${HIRSEL_JOBS:-$jobs}"
[ "$RUST_TEST_THREADS" -le "$jobs" ] || RUST_TEST_THREADS=$jobs
[ "$HIRSEL_JOBS" -le "$jobs" ] || HIRSEL_JOBS=$jobs
export RUST_TEST_THREADS HIRSEL_JOBS
harness="$root/$1"
shift
suite_selection=false
if [ -n "${HIRSEL_TEST_FILTER_CASES:-}" ] && [ -n "${HIRSEL_TEST_SUITE_ARG_COUNT:-}" ]; then
  # The planner already intersected the caller's selection with the compiled
  # suite inventory. Passing both sets of filters to libtest would OR them.
  shift "$HIRSEL_TEST_SUITE_ARG_COUNT"
  suite_selection=true
fi
unset HIRSEL_TEST_SUITE_ARG_COUNT
expected_cases() {
  printf '%s\n' "$HIRSEL_TEST_FILTER_CASES" |
    awk -v target="$TEST_TARGET" '$1 == target {print $2}' | LC_ALL=C sort
}
# Value-taking options from the pinned libtest --help. Keep values quoted,
# even when they contain spaces or look like flags.
takes_value() {
  case "$1" in
    --logfile | --test-threads | --skip | --color | --format | --shuffle-seed | -Z) return 0 ;;
    *) return 1 ;;
  esac
}
# libtest's command-line setting overrides RUST_TEST_THREADS. Bound both
# spellings too, preserving all other arguments and literal filters after --.
remaining=$#
literal=false
unset requested_logfile ignore_mode
while [ "$remaining" -gt 0 ]; do
  argument=$1; shift; remaining=$((remaining - 1))
  if "$literal"; then set -- "$@" "$argument"; continue; fi
  case "$argument" in
    --) literal=true ;;
    --logfile | --logfile=*)
      if [ -n "${HIRSEL_TEST_FILTER_CASES:-}" ]; then
        [ "${requested_logfile+x}" != x ] || { echo "duplicate --logfile" >&2; exit 2; }
        if [ "$argument" = --logfile ]; then
          [ "$remaining" -gt 0 ] || { echo "$argument requires a value" >&2; exit 2; }
          requested_logfile=$1; shift; remaining=$((remaining - 1))
        else
          requested_logfile=${argument#*=}
        fi
        continue
      fi ;;
    --ignored | --include-ignored)
      # A target that bakes an ignore mode keeps it; libtest refuses a second.
      # Filtered execution checks the completed bodies against the dealt names.
      if [ -n "${HIRSEL_TEST_FILTER_CASES:-}" ]; then
        [ "${ignore_mode+x}" != x ] || continue
        ignore_mode=$argument
      fi ;;
    --test-threads | --test-threads=*)
      case "$argument" in
        --test-threads)
          [ "$remaining" -gt 0 ] || { echo "$argument requires a value" >&2; exit 2; }
          threads=$1; shift; remaining=$((remaining - 1)) ;;
        *) threads=${argument#*=} ;;
      esac
      case "$threads" in
        "" | *[!0-9]* | 0) echo "test_launcher.sh: invalid --test-threads=$threads" >&2; exit 2 ;;
      esac
      [ "$threads" -le "$jobs" ] || threads=$jobs
      set -- "$@" --test-threads "$threads"
      continue ;;
  esac
  set -- "$@" "$argument"
  if takes_value "$argument" && [ "$remaining" -gt 0 ]; then
    value=$1; shift; remaining=$((remaining - 1)); set -- "$@" "$value"
  fi
done
if [ -n "${HIRSEL_TEST_BIN_EXES:-}" ]; then
  # The harness names the package's binaries (CARGO_BIN_EXE_<name>) under
  # HIRSEL_TEST_BIN_EXE_DIR, so its compile never waits for them
  # (tools/buck2/defs.bzl). Link those names to this run's binaries. Shards on
  # the host share the directory: each replaces a link by an atomic rename.
  mkdir -p "$HIRSEL_TEST_BIN_EXE_DIR"
  for entry in $HIRSEL_TEST_BIN_EXES; do
    link="$HIRSEL_TEST_BIN_EXE_DIR/${entry%%=*}"
    ln -s "$root/${entry#*=}" "$link.$$"
    mv -f "$link.$$" "$link"
  done
fi
cd "$HIRSEL_TEST_CWD"
# Only the selector can exempt an intentional empty partition from body counts.
report_empty_partition() {
  if [ -n "${HIRSEL_TEST_REPORT_ACTIVE:-}" ] && ! "$discovery"; then
    printf 'HIRSEL_TEST_EMPTY_PARTITION %s\n' "$test_binary"
  fi
}
# Only Rust harness runs use the libtest event protocol. Discovery and help
# retain their own formats, and scripts keep their original argument surface.
run_harness() (
  case "$harness" in
    *.py) PYTHONPATH="$root${PYTHONPATH:+:$PYTHONPATH}" exec python3 "$harness" "$@" ;;
  esac
  if [ -n "$test_binary" ] && [ -n "${HIRSEL_TEST_REPORT_ACTIVE:-}" ]; then
    for argument in "$@"; do
      case "$argument" in --list | --help | -h) "$harness" "$@"; exit $? ;; esac
    done
    remaining=$#
    literal=false
    set -- "$@" -Zunstable-options --format=json
    while [ "$remaining" -gt 0 ]; do
      argument=$1; shift; remaining=$((remaining - 1))
      if "$literal"; then set -- "$@" "$argument"; continue; fi
      case "$argument" in
        --) literal=true; set -- "$@" -- ;;
        --format=* | --quiet | -q | -Zunstable-options) ;;
        -Z)
          [ "$remaining" -gt 0 ] || { echo "$argument requires a value" >&2; exit 2; }
          value=$1; shift; remaining=$((remaining - 1))
          [ "$value" = unstable-options ] || set -- "$@" -Z "$value" ;;
        --format)
          [ "$remaining" -gt 0 ] || { echo "$argument requires a value" >&2; exit 2; }
          shift; remaining=$((remaining - 1)) ;;
        *)
          set -- "$@" "$argument"
          if takes_value "$argument" && [ "$remaining" -gt 0 ]; then
            value=$1; shift; remaining=$((remaining - 1)); set -- "$@" "$value"
          fi ;;
      esac
    done
    export RUSTC_BOOTSTRAP=1
  fi
  if [ -z "${HIRSEL_TEST_FILTER_CASES:-}" ]; then
    "$harness" "$@"
    exit $?
  fi
  # libtest writes results directly to this file, even with --nocapture.
  expected="$(expected_cases)"
  unset HIRSEL_TEST_FILTER_CASES
  logfile="$action_scratch/libtest-results"
  status=0
  "$harness" --logfile "$logfile" "$@" || status=$?
  if [ "${requested_logfile+x}" = x ] && [ -f "$logfile" ]; then
    cat "$logfile" > "$requested_logfile"
  fi
  [ "$status" -eq 0 ] || exit "$status"
  completed="$(sed -n 's/^ok //p' "$logfile" | LC_ALL=C sort)"
  if [ -z "$expected" ] || [ "$completed" != "$expected" ]; then
    printf 'test_launcher.sh: %s expected bodies:\n%s\ncompleted bodies:\n%s\n' \
      "$TEST_TARGET" "$expected" "$completed" >&2
    exit 2
  fi
)
test_binary="${HIRSEL_TEST_BINARY:-}"
unset HIRSEL_TEST_TMPDIR HIRSEL_TEST_CWD HIRSEL_TEST_BIN_EXES HIRSEL_TEST_BIN_EXE_DIR HIRSEL_TEST_POOL
unset HIRSEL_TEST_BINARY
set -f # Rust case names and declared patterns are words, never shell globs.
list_cases() (
  remaining=$#
  set -- "$@" --list --format terse --color never
  literal=false
  exact=false
  while [ "$remaining" -gt 0 ]; do
    argument=$1; shift; remaining=$((remaining - 1))
    if "$literal"; then set -- "$@" "$argument"; continue; fi
    case "$argument" in
      --) literal=true; set -- "$@" -- ;;
      --exact)
        if ! "$exact"; then set -- "$@" --exact; exact=true; fi ;;
      --list | --quiet | -q | --format=* | --color=* | --logfile=*) ;;
      --format | --color | --logfile)
        [ "$remaining" -gt 0 ] || { echo "$argument requires a value" >&2; exit 2; }
        shift; remaining=$((remaining - 1)) ;;
      *)
        set -- "$@" "$argument"
        if takes_value "$argument"; then
          [ "$remaining" -gt 0 ] || { echo "$argument requires a value" >&2; exit 2; }
          value=$1; shift; remaining=$((remaining - 1)); set -- "$@" "$value"
        fi ;;
    esac
  done
  listing="$("$harness" "$@")" || exit $?
  printf '%s\n' "$listing" | sed -n 's/: test$//p' | LC_ALL=C sort
)
# --ignored can legitimately select only host-disabled bodies. Distinguish
# that skip from a name absent from the binary, using libtest's full listing.
selection_exists() (
  remaining=$#
  literal=false
  while [ "$remaining" -gt 0 ]; do
    argument=$1; shift; remaining=$((remaining - 1))
    if "$literal"; then set -- "$@" "$argument"; continue; fi
    case "$argument" in
      --) literal=true ;;
      --ignored) continue ;;
    esac
    set -- "$@" "$argument"
    if takes_value "$argument" && [ "$remaining" -gt 0 ]; then
      value=$1; shift; remaining=$((remaining - 1)); set -- "$@" "$value"
    fi
  done
  [ -n "$(list_cases "$@")" ]
)
# Discover positive selectors before deciding which shard owns them. A stale
# selector fails on every shard, rather than becoming an empty exact filter.
filtered=false
restricted=false
skip=false
literal=false
discovery=false
for argument in "$@"; do
  if "$skip"; then skip=false; continue; fi
  if "$literal"; then filtered=true; continue; fi
  case "$argument" in
    --) literal=true ;;
    --list | --help | -h) discovery=true ;;
    --skip) restricted=true; skip=true ;;
    --skip=*) restricted=true ;;
    -*) if takes_value "$argument"; then skip=true; fi ;;
    *) filtered=true ;;
  esac
done
if "$discovery" && [ -n "${HIRSEL_TEST_FILTER_CASES:-}" ]; then
  echo "test_launcher.sh: filtered execution requires test bodies" >&2
  exit 2
fi
excluded_cases="${HIRSEL_TEST_HOST_CASES:-}${HIRSEL_TEST_POOL_CASES:+ $HIRSEL_TEST_POOL_CASES}${HIRSEL_TEST_GATE_CASES:+ $HIRSEL_TEST_GATE_CASES}"
shard_count="${HIRSEL_TEST_SHARD_COUNT:-1}"
shard_index="${HIRSEL_TEST_SHARD_INDEX:-0}"
unset HIRSEL_TEST_SHARD_COUNT HIRSEL_TEST_SHARD_INDEX
unset HIRSEL_TEST_HOST_CASES HIRSEL_TEST_POOL_CASES HIRSEL_TEST_GATE_CASES
if "$discovery" && [ "$shard_count" -eq 1 ] && [ -z "$excluded_cases" ] && [ -z "${HIRSEL_TEST_DEDICATED_CASE:-}" ]; then run_harness "$@"; exit $?; fi
if ! "$suite_selection" && [ "$shard_count" -eq 1 ] && [ -z "$excluded_cases" ] && [ -z "${HIRSEL_TEST_DEDICATED_CASE:-}" ]; then
  if [ -n "$test_binary" ] && { "$filtered" || "$restricted"; }; then
    cases="$(list_cases "$@")"
    if [ -z "$cases" ] && ! selection_exists "$@"; then
      printf 'test_launcher.sh: selector [%s] matched no test bodies\n' "$*" >&2
      exit 2
    fi
  fi
  materialize_native_inputs "$@"; run_harness "$@"; exit $?
fi
cases="$(list_cases "$@")"
if [ -z "$cases" ] && { "$filtered" || "$restricted"; } && ! "$discovery" && ! selection_exists "$@"; then
  printf 'test_launcher.sh: selector [%s] matched no test bodies\n' "$*" >&2
  exit 2
fi
if [ -n "${HIRSEL_TEST_DEDICATED_CASE:-}" ]; then
  if ! "$discovery" && [ -z "$(list_cases --exact "$HIRSEL_TEST_DEDICATED_CASE")" ]; then
    printf 'test_launcher.sh: selector [%s] matched no test bodies\n' "$HIRSEL_TEST_DEDICATED_CASE" >&2
    exit 2
  fi
  cases="$(printf '%s\n' "$cases" | awk -v selected="$HIRSEL_TEST_DEDICATED_CASE" '$0 == selected')"
  excluded_cases=""
fi
unset HIRSEL_TEST_DEDICATED_CASE
# Deal the full compiled inventory before applying a caller's selection. Include
# ignored names so an explicit --ignored run uses the same owners as inventory.
if [ "$shard_count" -gt 1 ]; then
  inventory="$(list_cases --include-ignored)"
  shard="$(printf '%s\n' "$inventory" | awk -v isolated="$excluded_cases" \
    -v count="$shard_count" -v part="$shard_index" '
      BEGIN { n = split(isolated, names, " "); for (i = 1; i <= n; i++) excluded[names[i]] = 1 }
      NF && !($0 in excluded) { if (next_case++ % count == part) print }')"
  if [ -z "$shard" ]; then
    printf 'test_launcher.sh: no compiled test names in shard %s of %s for %s\n' \
      "$((shard_index + 1))" "$shard_count" "$test_binary" >&2
    exit 2
  fi
  cases="$(printf '%s\n' "$cases" | awk -v owned="$shard" '
    BEGIN { n = split(owned, names, "\n"); for (i = 1; i <= n; i++) keep[names[i]] = 1 }
    $0 in keep')"
elif [ -n "$excluded_cases" ]; then
  cases="$(printf '%s\n' "$cases" | awk -v isolated="$excluded_cases" '
    BEGIN { n = split(isolated, names, " "); for (i = 1; i <= n; i++) excluded[names[i]] = 1 }
    !($0 in excluded)')"
fi
if "$suite_selection"; then
  cases="$(printf '%s\n' "$cases" | awk -v selected="$(expected_cases)" '
    BEGIN { n = split(selected, names, "\n"); for (i = 1; i <= n; i++) keep[names[i]] = 1 }
    $0 in keep')"
fi
if [ -z "$cases" ] && "$filtered" && ! "$discovery"; then
  printf 'test_launcher.sh: selector [%s] matched no test bodies on %s\n' "$*" "$test_binary" >&2
  exit 2
fi
# The caller's positive filters already shaped the listing. Replace them with
# the exact selected names, preserving flags and paired values. In particular,
# an empty partition must use an empty exact filter: no filters would run all.
remaining=$#
if [ -n "$cases" ]; then
  # shellcheck disable=SC2086 # Rust case names contain no spaces; globbing is off.
  set -- "$@" --exact $cases
else
  report_empty_partition
  set -- "$@" --exact ""
fi
literal=false
while [ "$remaining" -gt 0 ]; do
  argument=$1; shift; remaining=$((remaining - 1))
  if "$literal"; then continue; fi
  case "$argument" in
    --) literal=true ;;
    --exact) ;;
    -*)
      set -- "$@" "$argument"
      if takes_value "$argument"; then
        [ "$remaining" -gt 0 ] || { echo "$argument requires a value" >&2; exit 2; }
        value=$1; shift; remaining=$((remaining - 1)); set -- "$@" "$value"
      fi ;;
  esac
done
[ -z "$cases" ] || materialize_native_inputs "$@"
run_harness "$@"
