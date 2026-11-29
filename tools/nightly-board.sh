#!/bin/bash
# Nightly goal board (board-1270). Build CPUs 8-11, measure CPUs 16-17.
set -euo pipefail
script=$(readlink -f "$0")
tools=$(dirname "$script")
if [[ ${1:-} == --self-check ]]; then
  exec python3 "$tools/tests/test_board_freshness.py"
fi
base=$(realpath -m -- "${HIRSEL_BOARD_BASE:-"$HOME/.local/share/hirsel-board"}")
current=${HIRSEL_BOARD_CURRENT:-/workspace/code/hirsel-briefs/CURRENT-BOARD.md}
mkdir -p "$base/runs"
# Every stage runs under run_stage NAME BUDGET: past its budget in seconds it is killed and is its own red.
source "$tools/board-environment.sh"
# The lock belongs to flock alone, outside the board's process tree.
if [[ ${1:-} != --locked ]]; then
  exec flock --close "$base/nightly.lock" "$script" --locked
fi
started=$(date +%s)
run=$(mktemp -d "$base/runs/$(date -u -d "@$started" +%Y%m%dT%H%M%SZ)-XXXXXX")
commit=$(git -C "$base/main" rev-parse --verify origin/main 2>/dev/null) || commit=
step="fetch origin/main"
bootstrap_status=
toolchain_status=
cgroup_status=
containment_status=
ownership_status=
vopr_status=
law_status=
media_status=
w2_status=
n1_status=
sanitizers_status=
decoder_status=
record() {
  local auxiliary=() stage field
  for stage in bootstrap toolchain cgroup containment ownership vopr law media w2 n1 sanitizers decoder; do
    field=${stage}_status
    if [[ -n "${!field}" ]]; then auxiliary+=("--${stage}-status" "${!field}"); fi
  done
  python3 "$tools/board-freshness.py" --base "$base" --current "$current" \
    --record "$run" --started "$started" --commit "$commit" --step "$step" "${auxiliary[@]}" "$@"
}
# shellcheck disable=SC2317 # Invoked by the EXIT trap.
finish() {
  local exit_status=$? status
  status=${performance_status:-$exit_status}
  if (( status != 0 )); then
    printf 'Nightly board failed at %s (exit %s). See %s\n' "$step" "$status" "$run" >&2
  fi
  local recorded=0
  record --status "$status" || {
    if (( exit_status == 0 )); then
      exit 1
    fi
    recorded=1
  }
  if [[ -f "$run/bisect/alert.txt" ]]; then
    { mkdir -p "$base/alerts" && cat "$run/bisect/alert.txt" >>"$base/alerts/$(date -u +%F).txt"; } ||
      printf 'Board bisect alert could not be copied from %s/bisect/alert.txt.\n' "$run" >&2
  fi
  if [[ -s "$run/containment/alert.txt" ]]; then
    { mkdir -p "$base/alerts" && cat "$run/containment/alert.txt" >>"$base/alerts/$(date -u +%F).txt"; } ||
      printf 'Containment alert could not be copied from %s/containment/alert.txt.\n' "$run" >&2
  fi
  if [[ -s "$run/ownership-soundness/alert.txt" ]]; then
    { mkdir -p "$base/alerts" && cat "$run/ownership-soundness/alert.txt" >>"$base/alerts/$(date -u +%F).txt"; } ||
      printf 'Ownership soundness alert could not be copied from %s/ownership-soundness/alert.txt.\n' "$run" >&2
  fi
  if [[ -s "$run/decoder-discovery/alert.txt" ]]; then
    { mkdir -p "$base/alerts" && cat "$run/decoder-discovery/alert.txt" >>"$base/alerts/$(date -u +%F).txt"; } ||
      printf 'Decoder discovery alert could not be copied from %s/decoder-discovery/alert.txt.\n' "$run" >&2
  fi
  if python3 "$tools/board-history.py" append --base "$base" "$run" >>"$run/run.log" 2>&1; then
    if (( recorded == 0 )); then
      flock --close "$base/baseline.lock" python3 "$tools/board-freshness.py" \
        --base "$base" --prune "$run" >>"$run/run.log" 2>&1 ||
        printf 'Board run pruning failed. See %s/run.log.\n' "$run" >&2
    fi
    local markdown=()
    if [[ -f "$run/board/board.md" ]]; then markdown=(--markdown "$run/board/board.md"); fi
    python3 "$tools/board-history.py" detect --base "$base" --run "$(basename "$run")" \
      --alert "$base/alerts/$(date -u +%F).txt" "${markdown[@]}" \
      >"$run/history-detect.jsonl" 2>>"$run/run.log" || history_failed "History detector exited $?"
  else
    history_failed "Board history append failed"
  fi
}
# shellcheck disable=SC2317 # Invoked by finish.
history_failed() {
  local line
  line="$(date -u '+%F %T') UTC Hirsel nightly board $1. See $run/run.log."
  printf '%s\n' "$line" >&2
  { mkdir -p "$base/alerts" && printf '%s\n' "$line" >>"$base/alerts/$(date -u +%F).txt"; } ||
    printf 'History alert could not be written to %s/alerts.\n' "$base" >&2
  if [[ -f "$run/board/board.md" ]]; then
    printf '\n## History detector\n\nNot run: %s.\n' "$1" >>"$run/board/board.md" || true
  fi
  # A silent detector hides regressions. Fail an otherwise green service.
  if (( status == 0 )); then
    exit 4
  fi
}
trap finish EXIT
trap 'exit 143' TERM
trap 'exit 130' INT
record
if [[ ${2:-} != --fetched ]]; then
  taskset -c 8-11 git -C "$base/main" fetch -q origin main
fi
step="check out origin/main"
cd "$base/main"
if [[ ${2:-} == --fetched ]]; then
  commit=$(git rev-parse --verify HEAD)
else
  commit=$(git rev-parse --verify origin/main)
  if ! taskset -c 8-11 git switch -q --detach "$commit"; then
    git status --porcelain | tee -a "$run/run.log" >&2
    exit 2
  fi
fi
step="check clean checkout"
checkout_status=$(git status --porcelain)
if [[ -n "$checkout_status" ]]; then
  printf '%s\n' "$checkout_status" | tee -a "$run/run.log" >&2
  exit 2
fi
step="Fresh worktree bootstrap"
record
bootstrap_status=0
run_stage "Fresh worktree bootstrap" 1800 python3 tools/tests/fresh_worktree.py >>"$run/run.log" 2>&1 || {
  bootstrap_status=$?
  printf 'Fresh worktree bootstrap exited %s.\n' "$bootstrap_status" >>"$run/run.log"
}
checkout=$PWD
# Keep the shims first and make the tools they delegate to visible.
step="prepare board environment"
board_environment
# Build the toolchain once, first. Stages that need it take it from here and run only when it
# built; the board measures every row that does not need it either way, and nothing rebuilds it.
# shellcheck disable=SC2317 # Invoked by run_stage.
build_toolchain() {
  local output
  taskset -c 8-11 python3 tools/buck2/prepare.py >&2 || return
  # board-history.py append reads the event log for the build and upload duration rows.
  output=$(taskset -c 8-11 .buck2/bin/buck2 build -j4 --show-json-output //:hirsel-toolchain \
    --event-log "$run/toolchain-events.pb.zst") || return
  python3 -c 'import json, sys; print(json.load(sys.stdin)["root//:hirsel-toolchain"])' <<<"$output"
}

step="Toolchain build"
record
toolchain_status=0
compiler=$(run_stage "Toolchain build" 7200 build_toolchain 2>>"$run/run.log") || toolchain_status=$?
# Warm peer Rust caches before board.py invokes cargo --offline.
status=0
for manifest in "$base/peers/langarena/rust/Cargo.toml" "$base/peers/awfy/rust/Cargo.toml"; do
  if [[ -f "$manifest" ]]; then
    step="cargo +1.99.0 fetch ${manifest#"$base/peers/"}"
    run_stage "$step" 900 taskset -c 8-11 cargo +1.99.0 fetch --locked --manifest-path "$manifest" 2>&1 | tee -a "$run/run.log"
  fi
done
baseline=()
# Pass the pointer as a positional argument to the shell inside flock.
# shellcheck disable=SC2016
baseline_state=$(flock --close "$base/baseline.lock" bash -c '
  if [[ -e "$1" || -L "$1" ]]; then
    realpath -m -- "$1" && stat -Lc "%d:%i" -- "$1"
  fi
' _ "$base/last-complete.json" 2>>"$run/run.log") || {
  status=1
  printf 'Could not resolve the performance baseline.\n' >>"$run/run.log"
}
baseline_path=${baseline_state%%$'\n'*}
baseline_inode=${baseline_state#*$'\n'}
if [[ -n "$baseline_path" ]]; then
  baseline=(--baseline "$baseline_path")
fi
law_baseline=()
if previous=$(python3 "$tools/board-freshness.py" --base "$base" --last-complete-commit); then
  if [[ -n "$previous" ]]; then law_baseline=(--commit "$previous"); fi
else
  law_status=$?
  printf 'Could not resolve the law comparison baseline (exit %s).\n' "$law_status" >>"$run/run.log"
fi

toolchain=()
if (( toolchain_status == 0 )); then
  toolchain=(--toolchain "$checkout/$compiler")
  step="S4 fixed counts"
  record
  run_stage "S4 fixed counts" 3600 taskset -c 8-11 python3 core/tools/law_board.py s4 --compiler "$checkout/$compiler/hirsel" \
    --compiler-scratch "$run" --logs "$run/s4" >>"$run/run.log" 2>&1 ||
    printf 'S4 count collection failed. See %s/run.log.\n' "$run" >>"$run/run.log"
fi

# Structures (bench/structures): built on 8-11, measured on CPU 16 under the board's timing hold.
# board.py ingests its rows like S4's; a failed stage leaves them missing, so the board is incomplete.
step="Structures"
record
run_stage "Structures" 2000 taskset -c 8-11,16-19 python3 bench/awfy/board_structures.py run "$run/structures" \
  --build-cpus 8-11 --measure-cpu 16 >>"$run/run.log" 2>&1 ||
  printf 'Structures stage failed. See %s/run.log.\n' "$run" >>"$run/run.log"

step=board
record
if (( status == 0 )); then
  # board.py bounds itself and its stages; this budget only stops a board.py that ignores its own.
  board_budget=$(( $(python3 "$tools/../bench/awfy/board.py" budget) + 1800 ))
  run_stage board "$board_budget" taskset -c 8-11,16-19 python3 bench/awfy/board.py "$run/board" "$run/s4/counts.json" \
    --build-cpus 8-11 --measure-cpus 16-19 --awfy "$base/peers/awfy" \
    --resid "$base/peers/resid" --goose "$base/peers/goose" --langarena "$base/peers/langarena" \
    --structures "$run/structures/structures.json" --history "$base/history.sqlite" "${baseline[@]}" "${toolchain[@]}" \
    >>"$run/run.log" 2>&1 || status=$?
fi
if (( status == 0 )); then
  step="promote baseline"
  run_stage "promote baseline" 600 taskset -c 8-11 python3 bench/awfy/board.py rebaseline "$run" \
    --base "$base" --expected-baseline "$baseline_path" --expected-baseline-inode "$baseline_inode" \
    >>"$run/run.log" 2>&1 || status=$?
elif (( status == 2 )); then
  step="board comparison"
  echo "Comparison refused. Baseline retained." >>"$run/run.log"
elif (( status == 3 )); then
  step="board comparison"
fi
performance_step=$step

# shellcheck disable=SC2317 # Invoked by run_stage.
run_vopr() (
  local ledger vopr manifest prepare_status=0 batch_status=0
  vopr="$run/vopr"
  ledger=${HIRSEL_VOPR_LEDGER:-/workspace/code/hirsel-briefs/vopr/seeds.sqlite}
  mkdir -p "$vopr" "$(dirname "$ledger")" || return
  taskset -c 8-11 python3 core/tools/sim_campaign.py --compiler "$checkout/$compiler/hirsel" \
    --work "$vopr/prepared" --prepare-results "$vopr" \
    --external-workspace tools/pins/realtime || prepare_status=$?
  manifest="$vopr/prepared/manifest.json"
  if (( prepare_status != 0 )); then
    printf 'VOPR preparation exited %s. See %s.\n' "$prepare_status" "$vopr/prepare.jsonl"
    if [[ ! -s "$manifest" || $(<"$manifest") == '[]' ]]; then
      return "$prepare_status"
    fi
  fi
  cd "$vopr" || return
  taskset -c 8-11 "$checkout/tools/sim-campaign" batch "$(basename "$run")" prepared/manifest.json \
    --ledger "$ledger" --results results.jsonl || batch_status=$?
  if (( prepare_status != 0 )); then
    printf 'VOPR batch exited %s after partial preparation.\n' "$batch_status"
    return "$prepare_status"
  fi
  return "$batch_status"
)

step="Launcher cgroup law"
record
cgroup_status=0
run_stage "Launcher cgroup law" 3600 .buck2/bin/buck2 test -j4 //:core-driver-cgroup >>"$run/run.log" 2>&1 || cgroup_status=$?
if (( cgroup_status != 0 )); then
  printf 'Launcher cgroup law exited %s. See %s/run.log.\n' "$cgroup_status" "$run" >>"$run/run.log"
fi
if (( toolchain_status == 0 )); then
  step="Law board"
  record
  # Build stores and caches go to disk under the run; each law's working files stay on
  # tmpfs. With both on the shared /dev/shm, a night's stores filled it beside other lanes
  # and stopped 197 laws with ENOSPC or SIGBUS (run 20261126T031505Z-YivHTQ).
  # Check every workspace and fixture lock with the shipped compiler.
  run_stage "Law lock check" 3600 taskset -c 8-11 python3 core/tools/law_board.py check --compiler "$checkout/$compiler/hirsel" \
    --compiler-scratch "$run" >>"$run/run.log" 2>&1 || {
    law_status=$?
    printf 'Law lock check exited %s.\n' "$law_status" >>"$run/run.log"
  }
  run_stage "Law execution" 7200 taskset -c 8-11 python3 core/tools/law_board.py nightly --compiler "$checkout/$compiler/hirsel" \
    --compiler-scratch "$run" "${law_baseline[@]}" --logs "$run/laws" >>"$run/run.log" 2>&1 || {
    law_status=$?
    printf 'Law execution exited %s.\n' "$law_status" >>"$run/run.log"
  }
  # Store retention trace (proofs/store/TraceStoreRetention.tla): one fresh run of the
  # crash sim's trace law, then TLC checks its cuts, publications and pack removals
  # against StoreRetention (seconds; apart from the bounded exploration in check_proofs.py).
  # A mismatch or a red law is a Store law red.
  mkdir -p "$run/laws/store-retention-trace"
  { run_stage "Store retention trace law" 900 taskset -c 8-11 "$checkout/$compiler/hirsel" test core/programs/store --libraries core \
      --exact store@1/store/test_store_retention_trace --json --test-timeout 300 --store "$run/store-retention-trace" \
      >"$run/laws/store-retention-trace/tests.json" || true
    run_stage "Store retention trace check" 1800 taskset -c 8-11 python3 proofs/store/check_proofs.py --trace-only \
      --trace-from-tests "$run/laws/store-retention-trace/tests.json"
  } >>"$run/run.log" 2>&1 || {
    trace_status=$?
    printf 'Store retention trace check exited %s.\n' "$trace_status" >>"$run/run.log"
    law_status=${law_status:-$trace_status}
  }
  mkdir -p "$run/laws/fleet-sm1-trace"
  {
    run_stage "Fleet SM1 trace law" 900 "$checkout/$compiler/hirsel" test core/programs/fleet --libraries core \
        --exact hirsel.ai/fleet@1/laws/sim_sm1_trace_export_ndjson_and_itf --json --rerun \
        --test-timeout 300 --store "$run/fleet-sm1-trace" \
        >"$run/laws/fleet-sm1-trace/tests.json" &&
    run_stage "Fleet SM1 trace check" 1800 python3 proofs/fleet/check_proofs.py --only trace \
        --trace-from-tests "$run/laws/fleet-sm1-trace/tests.json"
  } >>"$run/run.log" 2>&1 || {
    trace_status=$?
    printf 'Fleet law red (SM1 trace check exit %s). See %s/laws/fleet-sm1-trace/tests.json.\n' "$trace_status" "$run" >>"$run/run.log"
    law_status=${law_status:-$trace_status}
  }
  law_status=${law_status:-0}
fi
if (( law_status != 0 )); then
  printf 'Law board exited %s. See %s/run.log.\n' "$law_status" "$run" >>"$run/run.log"
fi
# Containment generator (docs/internal/containment-generator.md, "Hook"): random programs on
# the evaluator and every native build for one CPU-hour of child CPU. A red adds one line to
# the day's alert file (seed and minimised package).
# shellcheck disable=SC2317 # Invoked by run_stage.
run_containment() (
  local output compiler runtime meter evaluator
  output=$(taskset -c 8-11 .buck2/bin/buck2 build -j4 --show-json-output //:hirsel-core-driver-bin-hirsel \
    //:core-driver-runtime-pic //:core-scripted-runtime-pic //:hirsel-core-contract-eval-bin-hirsel-core-contract-eval) || return
  read -r compiler runtime meter evaluator < <(python3 -c 'import json, sys; j = json.load(sys.stdin); print(*(j["root//:" + target] for target in ("hirsel-core-driver-bin-hirsel", "core-driver-runtime-pic", "core-scripted-runtime-pic", "hirsel-core-contract-eval-bin-hirsel-core-contract-eval")))' <<<"$output") || return
  export LLVM_SYS_231_PREFIX="$checkout/tools/buck2/toolchains/llvm-files"
  export LD_LIBRARY_PATH="$LLVM_SYS_231_PREFIX/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
  exec taskset -c 8-11 python3 core/tools/containment_fuzz.py nightly --cpu-seconds 3600 --base-seed "$started" \
    --jobs 4 --run-jobs 1 --builds evaluator,cranelift-dev,llvm-dev,llvm-release --compiler "$compiler" \
    --runtime "$runtime" --meter-runtime "$meter" --evaluator "$evaluator" \
    --out "$run/containment" --alert "$run/containment/alert.txt"
)

step="Containment generator"
record
containment_status=0
run_stage "Containment generator" 7200 run_containment >>"$run/containment.log" 2>&1 || containment_status=$?
if (( containment_status != 0 )); then
  printf 'Containment generator exited %s. See %s/containment.log.\n' "$containment_status" "$run" >>"$run/run.log"
fi
# Ownership & capability soundness fuzzer: curated negative controls + bounded multi-feature
# campaign checked against CoreIR wf::own (R1-R3), Evaluator, Cranelift, and LLVM.
# shellcheck disable=SC2317 # Invoked by run_stage.
run_ownership_soundness() (
  local output compiler runtime evaluator
  python3 core/tools/test_ownership_soundness_fuzz.py || return
  output=$(taskset -c 8-11 .buck2/bin/buck2 build -j4 --show-json-output //:hirsel-core-driver-bin-hirsel \
    //:core-driver-runtime-pic //:hirsel-core-contract-eval-bin-hirsel-core-contract-eval) || return
  read -r compiler runtime evaluator < <(python3 -c 'import json, sys; j = json.load(sys.stdin); print(*(j["root//:" + target] for target in ("hirsel-core-driver-bin-hirsel", "core-driver-runtime-pic", "hirsel-core-contract-eval-bin-hirsel-core-contract-eval")))' <<<"$output") || return
  export LLVM_SYS_231_PREFIX="$checkout/tools/buck2/toolchains/llvm-files"
  export LD_LIBRARY_PATH="$LLVM_SYS_231_PREFIX/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
  exec taskset -c 8-11 python3 core/tools/ownership_soundness_fuzz.py nightly --count 240 --cpu-seconds 600 \
    --base-seed "$started" --jobs 4 --builds evaluator,cranelift-dev,llvm-dev --shrink \
    --compiler "$compiler" --runtime-archive "$runtime" --evaluator "$evaluator" \
    --out "$run/ownership-soundness" --alert "$run/ownership-soundness/alert.txt"
)

step="Ownership soundness"
record
ownership_status=0
run_stage "Ownership soundness" 3600 run_ownership_soundness >>"$run/ownership-soundness.log" 2>&1 || ownership_status=$?
if (( ownership_status != 0 )); then
  printf 'Ownership soundness exited %s. See %s/ownership-soundness.log.\n' "$ownership_status" "$run" >>"$run/run.log"
fi
if (( toolchain_status == 0 )); then
  step="VOPR campaign"
  record
  vopr_status=0
  run_stage "VOPR campaign" 7200 run_vopr >>"$run/run.log" 2>&1 || vopr_status=$?
fi
if (( vopr_status == 75 )); then
  echo "VOPR deferred until a spare Boat start is available." >>"$run/run.log"
elif (( vopr_status != 0 )); then
  printf 'VOPR campaign exited %s. See %s/vopr.\n' "$vopr_status" "$run" >>"$run/run.log"
fi
toolchain_hirsel="$checkout/$compiler/hirsel"

# shellcheck disable=SC2317 # Invoked by run_stage.
run_media_vectors() (
  if ! command -v ffmpeg >/dev/null 2>&1 || ! command -v ffprobe >/dev/null 2>&1; then
    echo "ffmpeg or ffprobe is missing; media_record vectors skipped."
    return 0
  fi
  HIRSEL="$toolchain_hirsel" timeout 300 core/programs/media_record/test-vectors.sh \
    "$run/media-record/work" --libraries "$checkout/core"
)

if (( toolchain_status == 0 )); then
  step="Media vectors"
  record
  media_status=0
  run_stage "Media vectors" 900 run_media_vectors >>"$run/media-vectors.log" 2>&1 || media_status=$?
fi
if (( media_status != 0 )); then
  printf 'media_record vectors exited %s. See %s/media-vectors.log.\n' "$media_status" "$run" >>"$run/run.log"
fi
printf 'VOPR exit %s · Laws exit %s · Media vectors exit %s\n' \
  "${vopr_status:-skipped}" "${law_status:-skipped}" "${media_status:-skipped}" | tee -a "$run/run.log" >&2

# shellcheck disable=SC2317 # Invoked by run_stage.
run_w2() (
  local output compiler runtime bridge
  output=$(taskset -c 8-11 .buck2/bin/buck2 build -j4 --show-json-output \
    //:hirsel-core-driver-bin-hirsel //:core-scripted-runtime-pic '//:core-store-crash-provider[shared]') || return
  read -r compiler runtime bridge < <(python3 -c 'import json, sys; j = json.load(sys.stdin); print(*(j["root//:" + target] for target in ("hirsel-core-driver-bin-hirsel", "core-scripted-runtime-pic", "core-store-crash-provider[shared]")))' <<<"$output") || return
  export LLVM_SYS_231_PREFIX="$checkout/tools/buck2/toolchains/llvm-files"
  export LD_LIBRARY_PATH="$LLVM_SYS_231_PREFIX/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
  taskset -c 8-11 python3 core/tools/store_crash_tests.py prepare \
    --compiler "$compiler" --runtime "$runtime" --bridge "$bridge" --bundle "$run/w2" || return
  exec taskset -c 8-11 tools/boat-dispatch --log-dir "$run/boat-logs" --job-class vopr \
    w2-damage "$run/w2" "python3 store_crash_tests.py sweep $((started * 4))"
)

step="W2 damage sweep"
record
w2_status=0
run_stage "W2 damage sweep" 3600 run_w2 >>"$run/w2.log" 2>&1 || w2_status=$?
if (( w2_status == 75 )); then
  echo "W2 damage sweep deferred until a spare Boat start is available." >>"$run/run.log"
elif (( w2_status != 0 )); then
  printf 'W2 damage sweep exited %s. See %s/w2.log.\n' "$w2_status" "$run" >>"$run/run.log"
fi
# N1 browser_room (webrtc.md): headless Chromium and Firefox against the SFU deployment on
# 127.0.0.1 (ports 7800, 7810-7811 and 3478). Playwright installs into ~/.cache/hirsel/n1.
# shellcheck disable=SC2317 # Invoked by run_stage.
run_n1() (
  local work="$run/n1" node=${BOARD_NODE:-}
  if [[ -z $node || ! -x $node ]]; then
    node=$(board_mise_tool node || true)
  fi
  if [[ -z $node || ! -x $node ]]; then
    node=$(command -v node 2>/dev/null || true)
  fi
  if [[ -z $node || ! -x $node ]]; then
    printf 'N1 browser_room requires a node executable.\n'
    return 1
  fi
  board_prepend_path "${node%/*}"
  python3 core/programs/webrtc_sfu/service/run.py \
    --hirsel "$toolchain_hirsel" --work "$work" --build-only || return
  TMPDIR="$work" exec timeout 900 "$node" core/programs/webrtc_sfu/service/n1.mjs --sfu "$work/sfu"
)

if (( toolchain_status == 0 )); then
  step="N1 browser_room"
  record
  n1_status=0
  run_stage "N1 browser_room" 3600 run_n1 >>"$run/n1.log" 2>&1 || n1_status=$?
fi
if (( n1_status != 0 )); then
  printf 'N1 browser_room exited %s. See %s/n1.log.\n' "$n1_status" "$run" >>"$run/run.log"
fi
step="Sanitizers & Miri"
record
sanitizers_status=0
run_stage "Sanitizers & Miri" 7200 taskset -c 8-11 python3 "$checkout/tools/sanitizers/run.py" all \
  --defer-if-missing --clean-target \
  --target-dir "$run/sanitizers-target" \
  --json "$run/sanitizers.json" >>"$run/sanitizers.log" 2>&1 || sanitizers_status=$?
if (( sanitizers_status == 75 )); then
  echo "Sanitizers & Miri deferred (nightly/miri toolchain unavailable)." >>"$run/run.log"
elif (( sanitizers_status != 0 )); then
  printf 'Sanitizers & Miri exited %s. See %s/sanitizers.log.\n' "$sanitizers_status" "$run" >>"$run/run.log"
fi
# Decoder discovery (tools/decoder-fuzz/discover.py): the libFuzzer hosts of the Rust
# cohorts and the covered law images of the native ones. HTTP/1 searches in a warm
# worker. Each target has 60 child CPU-seconds for search and 10 for reduction.
# It runs after the stages above have released 8-11, so
# their allocations stay whole, and it defers (75) unless one of those CPUs is measured
# idle. A confirmed red adds one line to the day's alert file.
# shellcheck disable=SC2317 # Invoked by run_stage.
run_decoder_discovery() (
  local output compiler runtime
  local -a hosts
  output=$(taskset -c 8-11 .buck2/bin/buck2 build -j4 --show-json-output //:hirsel-pkg-decoder-fuzz \
    //:hirsel-data-decoder-fuzz //:hirsel-mod-decoder-fuzz //:hirsel-core-net-decoder-fuzz \
    //:hirsel-core-driver-bin-hirsel //:core-driver-runtime-pic) || return
  mapfile -t hosts < <(python3 -c 'import json, sys; j = json.load(sys.stdin); print(*(j["root//:" + target] for target in ("hirsel-core-driver-bin-hirsel", "core-driver-runtime-pic")), *(option for target in sorted(j) if target.endswith("-decoder-fuzz") for option in ("--host", j[target])), sep="\n")' <<<"$output") || return
  compiler=${hosts[0]} runtime=${hosts[1]}
  (( ${#hosts[@]} == 10 )) || return
  export LLVM_SYS_231_PREFIX="$checkout/tools/buck2/toolchains/llvm-files"
  export LD_LIBRARY_PATH="$LLVM_SYS_231_PREFIX/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
  exec taskset -c 8-11 python3 tools/decoder-fuzz/discover.py nightly --seed "$started" \
    --search-cpu-seconds 60 --reduction-cpu-seconds 10 "${hosts[@]:2}" --compiler "$compiler" \
    --runtime "$runtime" --out "$run/decoder-discovery" --alert "$run/decoder-discovery/alert.txt"
)

step="Decoder discovery"
record
decoder_status=0
run_stage "Decoder discovery" 3600 run_decoder_discovery >>"$run/decoder-discovery.log" 2>&1 || decoder_status=$?
if (( decoder_status == 75 )); then
  echo "Decoder discovery deferred: no spare CPU among 8-11." >>"$run/run.log"
elif (( decoder_status != 0 )); then
  printf 'Decoder discovery exited %s. See %s/decoder-discovery.log.\n' "$decoder_status" "$run" >>"$run/run.log"
fi
if (( status == 3 )) && [[ -n "$baseline_path" ]]; then
  step="Board bisect"
  record
  run_stage "Board bisect" 7200 python3 "$checkout/bench/awfy/board_bisect.py" "$run/bisect" \
    --baseline "$baseline_path" --board "$run/board/board.json" --alert "$run/bisect/alert.txt" \
    --awfy "$base/peers/awfy" --langarena "$base/peers/langarena" >>"$run/run.log" 2>&1 ||
    printf 'Board bisect unresolved. See %s/run.log.\n' "$run" >&2
fi
echo "$run"
performance_status=$status
step=$performance_step
# Keep the performance verdict and promotion independent of the service exit.
if (( status == 0 )); then
  if (( bootstrap_status || toolchain_status || cgroup_status || containment_status ||
        ownership_status || (vopr_status && vopr_status != 75) || law_status || media_status ||
        (w2_status && w2_status != 75) || n1_status ||
        (sanitizers_status && sanitizers_status != 75) || (decoder_status && decoder_status != 75) )); then
    echo "Nightly board auxiliary checks failed. See $current and $run." >&2
    exit 4
  fi
fi
exit "$status"
