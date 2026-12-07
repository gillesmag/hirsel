#!/bin/bash
# Link the S12 corpus with a fresh build cache per package and mode.
set -euo pipefail
hirsel=$1
out=$2
mkdir "$out"
scratch=$(mktemp -d "${TMPDIR:-/tmp}/hirsel-corpus.XXXXXX")
trap 'rm -rf "$scratch"' EXIT

realtime=$(PYTHONPATH=core/tools python3 - "$hirsel" "$scratch" <<'PY'
from pathlib import Path
import sys

from pinned_workspace import realtime

print(realtime(Path(sys.argv[2]), Path(sys.argv[1]).resolve()))
PY
)

# TOML, YAML, XML and tz moved to hirsel-lang/formats (c9b0e540); the corpus links what core pins.
for pkg in media_bits jwtbind; do
  package="core/programs/$pkg"
  if [ "$pkg" = media_bits ]; then
    package="$realtime/$pkg"
  fi
  for mode in dev llvm release; do
    case "$mode" in
      dev) flags=(--backend cranelift) ;;
      llvm) flags=(--backend llvm) ;;
      release) flags=(--release) ;;
    esac
    cache="$out/$pkg-$mode"
    mkdir "$cache"
    cache=$(cd "$cache" && pwd)
    if ! XDG_CACHE_HOME="$cache" XDG_STATE_HOME="$scratch/state-$pkg-$mode" TMPDIR="$scratch" \
      "$hirsel" test "$package" --libraries core --target aarch64-apple-darwin \
      "${flags[@]}" --link-only --json > "$cache/tests.json"; then
      cat "$cache/tests.json"
      exit 1
    fi
    python3 - "$cache/tests.json" <<'PY'
import json
import sys
from pathlib import Path

path = Path(sys.argv[1])
report = json.loads(path.read_text())["result"]
if not report["tests"] or not report["linked"]:
    raise SystemExit(f"{path}: no successful corpus links")
print(f"{path}: {len(report['tests'])} laws linked for Darwin")
PY
  done
done
