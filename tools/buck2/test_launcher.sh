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
body="${HIRSEL_TEST_BODY:-$(dirname -- "$0")/test_body.sh}"
if [ "${1:-}" = --buck-action ]; then shift; fi

config="${HIRSEL_DEPOT_CONFIG:-/run/hirsel-test-depot/trust.hcfg}"
if [ "$(uname -sm)" = "Linux x86_64" ] && { [ -n "${HIRSEL_DEPOT_CONFIG:-}" ] || [ -f "$config" ]; }; then
  root_dir="$(dirname -- "$config")"
  [ "$config" = "$(realpath -e -- "$config")" ] && [ -d "$root_dir/depot" ] && [ ! -L "$root_dir/depot" ] &&
    [ "$(basename -- "$config")" = trust.hcfg ] || {
      echo 'test_launcher.sh: expected a canonical trust.hcfg and sibling depot directory' >&2; exit 2;
    }
  [ -n "${HIRSEL_DEPOT_INPUTS:-}" ] && [ -n "${HIRSEL_DEPOT_SANDBOX:-}" ] || {
    echo 'test_launcher.sh: Depot access requires a confined action with declared inputs' >&2; exit 2;
  }
  exec /usr/bin/python3 -I "$HIRSEL_DEPOT_SANDBOX" "$config" "$HIRSEL_DEPOT_INPUTS" "$body" "$@"
fi
unset HIRSEL_DEPOT_CONFIG
exec /bin/sh "$body" "$@"
