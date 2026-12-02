#!/bin/sh
set -eu
prefix="$HOME/.hirsel"
mkdir -p "$prefix/bin"
cp "$(dirname "$0")/hirsel" "$prefix/bin/hirsel"
printf '%s\n' "${HIRSEL_VERSION#v}" > "$prefix/version"
