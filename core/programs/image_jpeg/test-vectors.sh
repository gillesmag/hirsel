#!/bin/sh
# Usage: test-vectors.sh WORK_DIR REFERENCE_DIR [hirsel test options]
# REFERENCE_DIR is the JPEG_REFERENCE_DIR output of build.sh.
set -eu
codec=$(cd "$(dirname "$0")" && pwd)
compiler=${HIRSEL:-hirsel}
work=$1
reference=$2
shift 2
HIRSEL="$compiler" python3 "$codec/vectors/prepare.py" "$work" "$reference"
"$compiler" lock "$work/image_jpeg"
"$compiler" test "$work/image_jpeg" --frozen --exact hirsel.ai/image_jpeg@1/tests/libjpeg_vectors \
    --exact hirsel.ai/image_jpeg@1/tests/decode_rgb_strips \
    --grant Foreign=hirsel.ai/image_jpeg@1/image_jpeg/Jpeg "$@"
