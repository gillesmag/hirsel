#!/bin/sh
# Usage: test-vectors.sh WORK_DIR REFERENCE_DIR [hirsel test options]
# REFERENCE_DIR is the YUV_REFERENCE_DIR output of build.sh for this host.
set -eu
codec=$(cd "$(dirname "$0")" && pwd)
compiler=${HIRSEL:-hirsel}
llvm=${LLVM_SYS_231_PREFIX:?set LLVM_SYS_231_PREFIX to the pinned LLVM tree}
mkdir -p "$1/fixtures"
work=$(cd "$1" && pwd)
reference=$(cd "$2" && pwd)
shift 2
cp "$codec"/*.hirsel "$codec"/*.a "$codec/vectors/tests.hirsel" "$work"
"$compiler" config vector-package "$codec/hirsel.hcfg" "$codec/vectors/test.hcfg" "$work/fixtures" > "$work/hirsel.hcfg"
"$llvm/bin/clang" -O2 -std=c11 -Wall -Wextra -Werror -I "$reference/include" \
    "$codec/vectors/reference.c" "$reference/libyuv.a" -o "$work/reference"
(cd "$work/fixtures" && ../reference)
"$compiler" lock "$work"
"$compiler" test "$work" --frozen --exact hirsel.ai/video_yuv@1/tests/direct_libyuv_vectors \
    --grant Foreign=hirsel.ai/video_yuv@1/video_yuv/Yuv "$@"
