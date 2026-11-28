#!/bin/sh
set -eu
kit=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
. "$kit/target.sh"
llvm=${HIRSEL_DARWIN_INPUTS:?initialize the Darwin archive build with foreign-env.sh}/llvm
if [ "$1" = --native ]; then
    shift
    exec "$llvm/bin/llvm-ar" --format=darwin rcs "$@"
fi
archive=$1 prefix=$2
shift 2

# Capture ld64.lld's native object before it links the temporary dylib.
# LTO drops unreachable code. Localize the remaining implementation symbols.
"$llvm/bin/ld.lld" -flavor darwin -arch "$darwin_arch" \
    -platform_version "$darwin_platform" "$darwin_floor" "$darwin_floor" \
    -L"$kit/lib" -dylib -dead_strip -undefined dynamic_lookup -exported_symbol "_$prefix*" \
    --threads="${HIRSEL_JOBS:-4}" -object_path_lto "$archive.lto" \
    -o "$archive.dylib" "$@"
object="$archive.lto/0.$darwin_arch.lto.o"
"$llvm/bin/llvm-objcopy" --wildcard --keep-global-symbol="_$prefix*" "$object"
"$llvm/bin/llvm-ar" --format=darwin rcs "$archive" "$object"
