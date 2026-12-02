#!/bin/sh
set -eu
arm=$1
output=$(realpath -m "$2")
sources=$3
base=$4
packages=$5
tool=$(realpath "$6")
runtime=$(realpath "$7")
work=$(mktemp -d "$PWD/checked-arm.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/tmp" "$work/toolchain"
export TMPDIR="$work/tmp" XDG_CACHE_HOME="$work/cache" XDG_STATE_HOME="$work/state" XDG_DATA_HOME="$work/data"
export HIRSEL_JOBS=1 HIRSEL_MEMORY_LIMIT=2G
tar -m -C "$work/toolchain" -xf "$base"
cp "$packages"/*.hpkg "$work/toolchain/core-packages/"
cp -RL "$sources" "$work/core"
cd "$work"
# Keep concurrent arms on different cores on an SMP worker.
cpu=$(python3 -c 'import os, sys
cpus = sorted(os.sched_getaffinity(0))
print(cpus[0] if sys.argv[1] == "installed" else cpus[-1])' "$arm")
if ! taskset -c "$cpu" "$tool" --checked-candidate "$arm" "$work/toolchain/hirsel" "$runtime" 5 "$work" > "$output"; then
    cat "$output" >&2
    exit 1
fi
