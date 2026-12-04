#!/bin/bash
set -euo pipefail

cd "$(dirname "$(readlink -f "$0")")/.."
export PYTHONDONTWRITEBYTECODE=1
export LLVM_SYS_231_PREFIX="$PWD/tools/buck2/toolchains/llvm-files"
export LD_LIBRARY_PATH="$LLVM_SYS_231_PREFIX/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

results="${HIRSEL_BRIEFS:-$HOME/.local/share/hirsel/evidence}/rtc10/nightly"
mkdir -p "$results"
run=$(mktemp -d "$results/$(date -u +%Y-%m-%dT%H%M%SZ)-XXXXXX")
trap 'rm -rf -- "$run/bundle" "$run/store" "$run/frames.hirsel" "$run/inputs.json" "$run/realtime"' EXIT

python3 tools/buck2/prepare.py
outputs=$(.buck2/bin/buck2 build -j4 --show-json-output \
  //:hirsel-toolchain //:core-driver-runtime-pic)
prefix=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["root//:hirsel-toolchain"])' <<<"$outputs")
driver=$prefix/hirsel
runtime=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["root//:core-driver-runtime-pic"])' <<<"$outputs")

# N3 lives in the realtime commit core/programs/realtime_cohort pins; it builds against this checkout.
checkout=$(python3 -c 'import sys; sys.path.insert(0, "core/tools"); from pathlib import Path
from pinned_workspace import realtime; print(realtime(Path(sys.argv[1]), Path(sys.argv[2])))' "$run" "$driver")
runner=$checkout/webrtc_sfu/nightly/run.py
python3 "$runner" build --compiler "$driver" --runtime "$runtime" --scratch "$run"
python3 "$runner" run --scratch "$run"
