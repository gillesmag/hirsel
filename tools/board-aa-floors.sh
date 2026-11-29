#!/bin/bash
# Weekly A/A floors: run the board's counter tier three times at one origin/main commit
# and write the per-row spread to $base/floors.json (bench/awfy/board_floors.py).
# Runs from its own clean checkout ($base/aa-main) under the nightly lock, so it never
# overlaps a nightly board. Nothing installs or enables its unit; see hirsel-board-aa.service.
set -euo pipefail
script=$(readlink -f "$0")
tools=$(dirname "$script")
base=$(realpath -m -- "${HIRSEL_BOARD_BASE:-"$HOME/.local/share/hirsel-board"}")
runs=3
if [[ ${1:-} != --locked ]]; then
  exec flock --close "$base/nightly.lock" "$script" --locked
fi
checkout="$base/aa-main"
cd "$checkout"
taskset -c 8-11 git fetch -q origin main
commit=$(git rev-parse --verify origin/main)
taskset -c 8-11 git switch -q --detach "$commit"
if [[ -n "$(git status --porcelain)" ]]; then
  git status --porcelain >&2
  exit 2
fi
source "$tools/board-environment.sh"
board_environment
set_dir="$base/aa-runs/$(date -u +%Y%m%dT%H%M%SZ)-${commit:0:12}"
mkdir -p "$set_dir"
outs=()
for ((index = 1; index <= runs; index++)); do
  out="$set_dir/aa-$index"
  # Exit 1 (incomplete) still yields rows; board_floors reports rows missing from any run.
  taskset -c 8-11 python3 bench/awfy/board.py "$out" --counter-tier-only >>"$set_dir/run.log" 2>&1 || {
    status=$?
    printf 'A/A run %s exited %s.\n' "$index" "$status" >>"$set_dir/run.log"
  }
  outs+=("$out")
done
python3 bench/awfy/board_floors.py "$base/floors.json" "${outs[@]}" 2>&1 | tee -a "$set_dir/run.log"
# Keep only the set that produced the current floors.
find "$base/aa-runs" -mindepth 1 -maxdepth 1 -type d ! -path "$set_dir" -exec rm -rf {} +
