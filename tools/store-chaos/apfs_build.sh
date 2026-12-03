#!/usr/bin/env bash
# Cross-link the same checkout's real Directory Store and Darwin provider.
set -euo pipefail

output=$1
driver=//:hirsel-cli-bin-hirsel
runtime='//:hirsel-core-rt-archives[aarch64-apple-darwin]'
kit=//tools/buck2/native-toolchain:kit
outputs=$(.buck2/bin/buck2 build -j4 --show-json-output "$driver" "$runtime" "$kit")
path_for() { jq -er --arg target "root$1" '.[$target]' <<< "$outputs"; }
compiler=$(path_for "$driver")
archive=$(path_for "$runtime")
link_kit=$(path_for "$kit")
prefix="$output/toolchain"
fixture="$output/fixture"
mkdir -p "$output"
python3 tools/buck2/native-toolchain/darwin_sync_ban.py \
  tools/buck2/native-toolchain/link_kit.py tools/buck2/toolchains/llvm-files "$archive"
"$compiler" core-product --install "$prefix" --runtime "$archive" \
  --target aarch64-apple-darwin --link-kit "$link_kit"
python3 tools/store-chaos/build.py "$prefix/hirsel" "$fixture" --target aarch64-apple-darwin
file "$fixture"
