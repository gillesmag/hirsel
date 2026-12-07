#!/bin/bash
# The nightly VOPR's steps, run by .github/workflows/vopr.yml:
#
#   nightly-vopr.sh build BUILT
#     Build the toolchain, both runtimes, the crash bridge and the scripted
#     runtime once, and stage them in BUILT for every shard.
#   nightly-vopr.sh shard RUN SHARD SHARDS BLOCK BUILT [--law DEFINITION]...
#     Prepare the shard's laws, replay their earlier reds, run the night's
#     controls on shard 0, then sweep fresh seeds until HIRSEL_VOPR_MINUTES
#     (45) after the shard started.
#   nightly-vopr.sh verdict NIGHT SHARDS DOWNLOADS BUILD_RESULT [--publish]
#     Join the shards' directories into one night, write its receipt, and with
#     --publish keep the night's state on the rolling `nightly-vopr` release.
#
# RUN and NIGHT are night directories named <UTC start>-<suffix>. The night's
# date rotates the laws over the shards; BLOCK (the workflow's run number) puts
# each shard's seeds in its own 2^32 range, never reused by a later night.
# `--law` makes a focused night: those laws only and no controls.
set -euo pipefail

cd "$(dirname "$(readlink -f "$0")")/.."
checkout=$PWD
release=nightly-vopr
targets=(hirsel-toolchain core-driver-runtime-pic core-driver-record-runtime-pic
         'core-store-crash-provider[shared]' core-scripted-runtime-pic)

usage() {
  sed -n '3,18p' "$0" | sed 's/^# \{0,1\}//' >&2
  exit 2
}

# Download the named asset of the nightly release into a directory. A missing
# release or asset downloads nothing: the first night bootstraps.
fetch_asset() {
  local name=$1 directory=$2 listed
  if ! listed=$(gh release view "$release" --json assets --jq '.assets[].name' 2>&1); then
    [[ $listed == *"release not found"* ]] && return 0
    echo "$listed" >&2
    return 1
  fi
  grep -qxF -- "$name" <<<"$listed" || return 0
  gh release download "$release" --pattern "$name" --dir "$directory" --clobber
}

build() {
  (( $# == 1 )) || usage
  local built
  built=$(realpath -m -- "$1")
  mkdir -p "$built"
  local log="$built/build.log" outputs
  outputs=$(.buck2/bin/buck2 build -j4 --show-json-output "${targets[@]/#/root//:}" 2> >(tee -a "$log" >&2))
  printf '%s\n' "$outputs" >> "$log"
  # One line per target: its staged output, relative to BUILT.
  python3 -c '
import json, shutil, sys
from pathlib import Path
built = Path(sys.argv[1])
outputs = json.loads(sys.argv[2])
with (built / "paths").open("w") as paths:
    for target in sys.argv[3:]:
        source = Path(outputs["root//:" + target]).resolve(strict=True)
        copy = built / target / source.name
        copy.parent.mkdir(parents=True)
        (shutil.copytree if source.is_dir() else shutil.copy2)(source, copy)
        print(copy.relative_to(built), file=paths)
' "$built" "$outputs" "${targets[@]}"
}

shard() {
  (( $# >= 5 )) || usage
  run=$(realpath -m -- "$1")
  shard=$2
  local shards=$3 block=$4 built
  built=$(realpath -- "$5")
  shift 5
  local law_filter=()
  while (( $# )); do
    [[ $1 == --law && $# -ge 2 ]] || usage
    law_filter+=(--law "$2")
    shift 2
  done
  local nights night
  nights=$(dirname "$run")
  night=$(basename "$run")
  mkdir -p "$run"
  phase=inventory
  manifest=
  scratch=$(mktemp -d)
  trap shard_end EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
  if (( ${#law_filter[@]} )); then
    touch "$run/focused"
  fi
  TMPDIR=$scratch/tmp
  HIRSEL_NETWORK_SETTINGS="$scratch/network.hcfg"
  mkdir "$TMPDIR"
  printf '%s\n' 'host_v1.Network(udp: Some(UdpSettings(backend: Some(Epoll))))' > "$HIRSEL_NETWORK_SETTINGS"
  export TMPDIR HIRSEL_NETWORK_SETTINGS
  export LLVM_SYS_231_PREFIX="$checkout/tools/buck2/toolchains/llvm-files"
  export LD_LIBRARY_PATH="$LLVM_SYS_231_PREFIX/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
  local paths
  readarray -t paths < "$built/paths"
  local compiler="$built/${paths[0]}/hirsel" runtime="$built/${paths[1]}" recording="$built/${paths[2]}"
  local bridge="$built/${paths[3]}" crash_runtime="$built/${paths[4]}"

  # The realtime members come from the one revision their pinset binds, so both the
  # inventory and the preparation read the pinset of this commit. Their fetched
  # manifests have no RE projection, so the built compiler reads them.
  local external=(--external-workspace core/programs/realtime_cohort)
  python3 core/tools/sim_campaign.py --list --compiler "$compiler" --nightly-results "$run" \
    "${external[@]}" "${law_filter[@]}" > "$scratch/listed"
  local laws law_args=()
  python3 core/tools/vopr_nightly_shards.py slice "$scratch/listed" "${night:0:10}" \
    "$shard" "$shards" --inventory "$run/inventory" > "$scratch/laws"
  readarray -t laws < "$scratch/laws"
  if (( ${#laws[@]} == 0 )); then
    echo "shard $shard has no law tonight" >&2
    phase=finished
    exit 0
  fi
  for law in "${laws[@]}"; do
    law_args+=(--law "$law")
  done
  local seed_budget=()
  if [[ -n ${HIRSEL_VOPR_SEEDS:-} ]]; then
    seed_budget=(--seeds "$HIRSEL_VOPR_SEEDS")
  fi
  phase=prepare
  python3 core/tools/sim_campaign.py --compiler "$compiler" \
    --runtime "$runtime" --recording-runtime "$recording" --work "$scratch/prepared" \
    --nightly-results "$run" "${external[@]}" "${seed_budget[@]}" "${law_args[@]}"
  manifest="$scratch/prepared/manifest.json"
  if [[ ! -s $manifest ]]; then
    echo "VOPR preparation produced no manifest: $manifest" >&2
    exit 2
  fi
  # From here on the night has evidence to keep: a stop before the sweep's end is a failed sweep.
  phase=sweep-failed
  local status=0
  # Earlier nights' reds of this shard's laws first; this uses no fresh seed.
  mkdir -p "$nights/previous"
  fetch_asset failure-history.jsonl "$scratch"
  if [[ -f $scratch/failure-history.jsonl ]]; then
    mv -- "$scratch/failure-history.jsonl" "$nights/previous/failure-groups.jsonl"
  fi
  python3 tools/sim-campaign reds-first "$manifest" "$run" --inventory "$run/inventory" || status=$?

  if (( shard == 0 && ${#law_filter[@]} == 0 )); then
    python3 core/tools/vopr_nightly_negative.py "$compiler" "$runtime" \
      "$manifest" "$scratch/negative" "$run/negative.jsonl" \
      --bridge "$bridge" --crash-runtime "$crash_runtime" || status=$?
    fetch_asset last-green-w2.tar.zst "$scratch"
    mkdir "$scratch/last-green-w2"
    if [[ -f $scratch/last-green-w2.tar.zst ]]; then
      tar -C "$scratch/last-green-w2" --zstd -xf "$scratch/last-green-w2.tar.zst"
    fi
    python3 core/tools/store_cross_build.py reopen \
      --compiler "$compiler" --runtime "$crash_runtime" --bridge "$bridge" \
      --stage-bins "$scratch/w2-bins" --saved "$scratch/last-green-w2" \
      --output "$run/cross-build.jsonl" || status=$?
    if [[ -x "$scratch/w2-bins/disk" && -x "$scratch/w2-bins/journal" ]]; then
      python3 core/tools/store_cross_build.py capture \
        --disk-bin "$scratch/w2-bins/disk" --journal-bin "$scratch/w2-bins/journal" \
        --bridge "$bridge" --commit "$(git rev-parse HEAD)" \
        --stage "$run/cross-build-stage" || status=$?
    fi
    python3 core/tools/store_ace_tests.py \
      --compiler "$compiler" --runtime "$crash_runtime" --bridge "$bridge" \
      --max-len 3 --workers "$(nproc)" --report "$run/ace.json" || status=$?
    python3 core/tools/vopr_second_witness.py "$compiler" "$recording" \
      "$scratch/second-witness" "$run/second-witness.jsonl" || status=$?
    python3 core/tools/vopr_second_witness.py "$compiler" "$recording" \
      "$scratch/runner-events-witness" "$run/runner-events-witness.jsonl" --runner-events || status=$?
  fi

  # The shard's budget, HIRSEL_VOPR_MINUTES, runs from its start; the sweep gets what is left,
  # and always one batch.
  local first=$(( ((block * shards + shard) << 32) + 1 )) sweep_status=0
  local minutes=$(( ${HIRSEL_VOPR_MINUTES:-45} - SECONDS / 60 ))
  (( minutes >= 1 )) || minutes=1
  # The sweep writes each batch's coverage in its working directory; only it runs there.
  (cd "$scratch" && exec python3 "$checkout/tools/sim-campaign" sweep "$manifest" --nightly "$run" \
    --prefix "nightly-s$shard" --minutes "$minutes" \
    --first-seed "$first" --stop-seed "$(( first + (1 << 32) - 1 ))") || sweep_status=$?
  # Each batch merged one coverage profile per law group; fold them into the shard's.
  # Coverage never changes the night's status.
  shopt -s nullglob
  local -A groups=()
  local profile name
  for profile in "$scratch"/*.coverage/*.json; do
    groups[$(basename "$profile")]+=" $profile"
  done
  mkdir -p "$run/coverage"
  for name in "${!groups[@]}"; do
    # shellcheck disable=SC2086 # one word per batch profile
    "$compiler" coverage merge ${groups[$name]} -o "$run/coverage/$name" >/dev/null \
      || echo "coverage ${name%.json}: merge failed" >&2
  done
  local batches=("$run"/*.jsonl.gz)
  shopt -u nullglob
  if (( ${#batches[@]} == 0 )); then
    phase=sweep-not-run
    status=2
  elif (( sweep_status > 1 )); then
    status=$sweep_status
  else
    phase=finished
    (( status )) || status=$sweep_status
  fi
  exit "$status"
}

shard_end() {
  local status=$?
  if [[ -n $manifest && -s $manifest ]]; then
    python3 "$checkout/core/tools/vopr_nightly_shards.py" pack "$run" "$manifest" || (( status )) || status=2
  fi
  printf '{"shard": %d, "phase": "%s", "status": %d}\n' "$shard" "$phase" "$status" > "$run/shard.json"
  rm -rf -- "$scratch"
  exit "$status"
}

verdict() {
  (( $# == 4 || $# == 5 )) || usage
  local night nights shards=$2 downloads build_result=$4 publish=0
  night=$(realpath -m -- "$1")
  nights=$(dirname "$night")
  downloads=$(realpath -- "$3")
  if (( $# == 5 )); then
    [[ $5 == --publish ]] || usage
    publish=1
  fi
  local scratch
  scratch=$(mktemp -d)
  mkdir -p "$nights/previous"
  fetch_asset receipts.ndjson "$nights"
  fetch_asset failure-history.jsonl "$scratch"
  if [[ -f $scratch/failure-history.jsonl ]]; then
    # Earlier groups decide each group's `new` flag.
    cp -- "$scratch/failure-history.jsonl" "$nights/previous/failure-groups.jsonl"
  fi
  local joined=(--build-log "$downloads/vopr-build-log/build.log")
  [[ $build_result == success ]] || joined+=(--build-failed)
  shopt -s nullglob
  local status=0
  python3 core/tools/vopr_nightly_shards.py verdict "$night" "$shards" "$(git rev-parse HEAD)" \
    "$downloads"/vopr-shard-* "${joined[@]}" || status=$?
  shopt -u nullglob
  echo "night $(basename "$night"): status $status"
  tail -n 1 "$nights/receipts.ndjson" || true
  if (( publish )); then
    gh release view "$release" > /dev/null 2>&1 ||
      gh release create "$release" --prerelease --latest=false --target "$(git rev-parse HEAD)" \
        --title "Nightly VOPR state" \
        --notes "Rolling state of .github/workflows/vopr.yml: night receipts, failure history and the last green W2 set."
    local assets=("$nights/receipts.ndjson")
    if [[ ! -e $night/focused ]]; then
      python3 core/tools/vopr_nightly_shards.py history "$nights/previous/failure-groups.jsonl" \
        "$night/failure-groups.jsonl" "$(basename "$night")" > "$scratch/failure-history.jsonl"
      assets+=("$scratch/failure-history.jsonl")
      if (( status == 0 )) && [[ -f $night/cross-build-stage/manifest.json ]]; then
        python3 core/tools/store_cross_build.py promote \
          --stage "$night/cross-build-stage" --target "$scratch/last-green-w2"
        tar -C "$scratch/last-green-w2" --zstd -cf "$scratch/last-green-w2.tar.zst" .
        assets+=("$scratch/last-green-w2.tar.zst")
      fi
    fi
    gh release upload "$release" --clobber "${assets[@]}"
  fi
  rm -rf -- "$scratch"
  exit "$status"
}

case ${1:-} in
  build|shard|verdict) command=$1; shift; "$command" "$@" ;;
  *) usage ;;
esac
