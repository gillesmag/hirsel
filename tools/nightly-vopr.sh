#!/bin/bash
set -euo pipefail

law_filter=()
refresh=0
existing_run=
if [[ ${1:-} == --refresh ]]; then
  refresh=1
  shift
elif [[ ${1:-} == --resume && $# -ge 2 ]]; then
  existing_run=$(realpath -m -- "$2")
  shift 2
fi
while (( $# )); do
  if [[ $1 != --law || $# -lt 2 ]]; then
    echo "Usage: $0 [--refresh] [--law DEFINITION]..." >&2
    exit 2
  fi
  law_filter+=(--law "$2")
  shift 2
done

cd "$(dirname "$(readlink -f "$0")")/.."
checkout=$PWD
commit=$(git rev-parse HEAD)
briefs=$(realpath -m -- "${HIRSEL_BRIEFS:-$HOME/.local/share/hirsel/evidence}")
mkdir -p "$briefs/vopr/nightly"
if [[ -n $existing_run ]]; then
  run=$existing_run
else
  run=$(mktemp -d "$briefs/vopr/nightly/$(date -u +%Y-%m-%dT%H%M%SZ)-XXXXXX")
fi
manifest="$run/no-manifest"
scratch=
phase=checkout
run_tmp=
finish() {
  local status=$?
  python3 "$checkout/core/tools/vopr_nightly_receipt.py" "$run" "$manifest" "$commit" "$phase" "$status" "$scratch" \
    || status=$?
  rm -rf -- "${scratch:-}" "${run_tmp:-}"
  exit "$status"
}
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
if (( ${#law_filter[@]} )); then
  touch "$run/focused"
fi
if (( refresh )); then
  git fetch --quiet origin main
  git switch --quiet --detach origin/main
  commit=$(git rev-parse HEAD)
  exec "$checkout/tools/nightly-vopr.sh" --resume "$run" "${law_filter[@]}"
fi
phase=build
scratch=$(mktemp -d "$checkout/../prepare.XXXXXX")
manifest="$scratch/prepared/manifest.json"
run_tmp=$(mktemp -d /dev/shm/hirsel-vopr.XXXXXX)
TMPDIR=$run_tmp
HIRSEL_NETWORK_SETTINGS="$run_tmp/network.hcfg"
printf '%s\n' 'host_v1.Network(udp: Some(UdpSettings(backend: Some(Epoll))))' > "$HIRSEL_NETWORK_SETTINGS"
export TMPDIR HIRSEL_NETWORK_SETTINGS

# Copy each built output into the night's scratch and print the copy's path.
# Buck2's stale sweep deletes outputs left unread for clean_stale_artifact_ttl_hours,
# and preparation can outlast it, so no later step reads buck-out.
stage_outputs() {
  python3 -c '
import json, shutil, sys
from pathlib import Path
staged = Path(sys.argv[1])
outputs = json.load(sys.stdin)
for target in sys.argv[2:]:
    source = Path(outputs["root//:" + target]).resolve(strict=True)
    copy = staged / target / source.name
    copy.parent.mkdir(parents=True)
    if source.is_dir():
        shutil.copytree(source, copy)
    else:
        shutil.copy2(source, copy)
    print(copy)
' "$scratch/outputs" "$@"
}
build_log="$run/build.log"
: > "$build_log"
python3 tools/buck2/prepare.py 2>&1 | tee -a "$build_log"
# Pinned workspaces can bind toolchain packages such as replay@1.
toolchain=hirsel-toolchain
runtime=core-driver-runtime-pic
recording=core-driver-record-runtime-pic
build_stdout="$run_tmp/build.stdout"
build_stderr="$run_tmp/build.stderr"
if .buck2/bin/buck2 build -j4 --show-json-output \
  "//:$toolchain" "//:$runtime" "//:$recording" >"$build_stdout" 2>"$build_stderr"; then
  build_status=0
else
  build_status=$?
fi
cat "$build_stderr" >> "$build_log"
cat "$build_stderr" >&2
if [[ -s $build_stdout ]]; then
  cat "$build_stdout" >> "$build_log"
fi
if (( build_status != 0 )); then
  exit "$build_status"
fi
outputs=$(cat "$build_stdout")
resolved=$(stage_outputs "$toolchain" "$runtime" "$recording" <<<"$outputs" 2>>"$build_log")
readarray -t paths <<<"$resolved"
compiler="${paths[0]}/hirsel"
export LLVM_SYS_231_PREFIX="$checkout/tools/buck2/toolchains/llvm-files"
export LD_LIBRARY_PATH="$LLVM_SYS_231_PREFIX/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
phase=inventory
# The realtime members come from the one revision their pinset binds, so both the
# inventory and the preparation read the pinset of this commit. Their fetched
# manifests have no RE projection, so the built compiler reads them.
external=(--external-workspace core/programs/realtime_cohort)
python3 core/tools/sim_campaign.py --list --compiler "$compiler" --nightly-results "$run" \
  "${external[@]}" "${law_filter[@]}" > "$run/inventory"
status=0
seed_budget=()
if [[ -n ${HIRSEL_VOPR_SEEDS:-} ]]; then
  seed_budget=(--seeds "$HIRSEL_VOPR_SEEDS")
fi
phase=prepare
python3 core/tools/sim_campaign.py --compiler "$compiler" \
  --runtime "${paths[1]}" --recording-runtime "${paths[2]}" --work "$scratch/prepared" \
  --nightly-results "$run" "${external[@]}" "${seed_budget[@]}" "${law_filter[@]}" || exit "$?"
if [[ ! -s $manifest ]]; then
  echo "VOPR preparation produced no manifest: $manifest" >&2
  exit 2
fi
# Earlier nights' reds first; this allocates no seeds.
phase=reds-first
python3 tools/sim-campaign reds-first "$manifest" "$run" || status=$?

if (( ${#law_filter[@]} == 0 )); then
  phase=negative
  bridge_target='core-store-crash-provider[shared]'
  crash_runtime=core-scripted-runtime-pic
  crash_flags=()
  if crash_outputs=$(.buck2/bin/buck2 build -j4 --show-json-output "//:$bridge_target" "//:$crash_runtime" 2>>"$build_log") &&
     crash_paths=$(stage_outputs "$bridge_target" "$crash_runtime" <<<"$crash_outputs" 2>>"$build_log"); then
    readarray -t crash <<<"$crash_paths"
    crash_flags=(--bridge "${crash[0]}" --crash-runtime "${crash[1]}")
  fi
  python3 core/tools/vopr_nightly_negative.py "$compiler" "${paths[1]}" \
    "$manifest" "$scratch/negative" "$run/negative.jsonl" "${crash_flags[@]}" || status=$?
  phase=cross-build
  if (( ${#crash_flags[@]} )); then
    python3 core/tools/store_cross_build.py reopen \
      --compiler "$compiler" --runtime "${crash[1]}" --bridge "${crash[0]}" \
      --stage-bins "$scratch/w2-bins" \
      --saved "$briefs/vopr/nightly/last-green-w2" \
      --output "$run/cross-build.jsonl" || status=$?
    if [[ -x "$scratch/w2-bins/disk" && -x "$scratch/w2-bins/journal" ]]; then
      python3 core/tools/store_cross_build.py capture \
        --disk-bin "$scratch/w2-bins/disk" --journal-bin "$scratch/w2-bins/journal" \
        --bridge "${crash[0]}" --commit "$commit" \
        --stage "$scratch/cross-build-stage" || status=$?
    fi
    phase=ace
    python3 core/tools/store_ace_tests.py \
      --compiler "$compiler" --runtime "${crash[1]}" --bridge "${crash[0]}" \
      --max-len 3 --workers 4 --report "$run/ace.json" || status=$?
  fi
  phase=second-witness
  python3 core/tools/vopr_second_witness.py "$compiler" "${paths[2]}" \
    "$scratch/second-witness" "$run/second-witness.jsonl" || status=$?
  python3 core/tools/vopr_second_witness.py "$compiler" "${paths[2]}" \
    "$scratch/runner-events-witness" "$run/runner-events-witness.jsonl" --runner-events || status=$?
fi

phase=sweep
sweep_deadline=$(( SECONDS + 60 * ${HIRSEL_VOPR_MINUTES:-24} ))
next_batch=1
while :; do
  sweep_status=0
  # The sweep writes its per-batch coverage and tapes into its working directory;
  # only it runs in the scratch, so every later step still runs from the checkout.
  (cd "$scratch" && exec python3 "$briefs/vopr-campaign-2092/sweep2.py" "$checkout/tools/sim-campaign" \
    "$next_batch" $(( (sweep_deadline - SECONDS) / 60 )) --nightly "$run") || sweep_status=$?
  # Boat defers VOPR batches while law shards hold its turn. The deferred batch's
  # receipt says so; wait for the law shards and resume at the next batch while a
  # whole batch (sweep2.py's 720 s) still fits.
  shopt -s nullglob
  receipts=("$run"/nightly-*.jsonl.gz)
  shopt -u nullglob
  (( sweep_status == 75 && ${#receipts[@]} )) || break
  last=${receipts[-1]}
  zgrep -q '"kind": "batch_deferred"' "$last" || break
  (( sweep_deadline - SECONDS - 300 > 720 )) || break
  echo "$(basename "$last" .jsonl.gz): deferred by Boat; retrying in 300 s" >&2
  sleep 300
  index=${last%.jsonl.gz}
  next_batch=$(( 10#${index##*-} + 1 ))
done
# Each batch merged one coverage profile per law group; fold them into the night's.
# Coverage never changes the night's status.
shopt -s nullglob
declare -A groups=()
for profile in "$scratch"/*.coverage/*.json; do
  groups[$(basename "$profile")]+=" $profile"
done
mkdir -p "$run/coverage"
for name in "${!groups[@]}"; do
  # shellcheck disable=SC2086 # one word per batch profile
  "$compiler" coverage merge ${groups[$name]} -o "$run/coverage/$name" >/dev/null \
    || echo "coverage ${name%.json}: merge failed" >&2
done
# A 75 means the sweep stopped before a batch or Boat deferred one. Batches that
# swept seeds still make a complete night; without one the night says it never ran.
if (( sweep_status == 75 )); then
  swept=0
  for receipt in "${receipts[@]}"; do
    zgrep -q '"kind": "batch_deferred"' "$receipt" || swept=1
  done
  if (( swept )); then
    sweep_status=0
  elif (( ${#receipts[@]} )); then
    phase=sweep-deferred
  else
    phase=sweep-not-run
  fi
fi
if (( sweep_status != 0 )); then
  status=$sweep_status
  [[ $phase != sweep ]] || phase=sweep-failed
else
  if (( status == 0 && ${#law_filter[@]} == 0 )) && [[ -f "$scratch/cross-build-stage/manifest.json" ]]; then
    python3 core/tools/store_cross_build.py promote \
      --stage "$scratch/cross-build-stage" \
      --target "$briefs/vopr/nightly/last-green-w2" || status=$?
  fi
  phase=finished
fi
exit "$status"
