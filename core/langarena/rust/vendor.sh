#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "$0")"
cargo vendor --locked vendor >/dev/null
printf '%s\n' 'Dependencies ready. Build with: cargo build --offline --locked --release'
