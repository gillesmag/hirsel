#!/bin/sh
set -eu
kit=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
. "$kit/target.sh"
inputs=${HIRSEL_DARWIN_INPUTS:?initialize the Darwin archive build with foreign-env.sh}
sysroot=$inputs/sysroot
compiler=clang
if [ "${0##*/}" = darwin-cxx ]; then
    compiler=clang++
    set -- "--config=$sysroot/libc++.cfg" "$@"
fi
exec "$inputs/llvm/bin/$compiler" "--target=$darwin_triple" -isysroot "$sysroot" \
    -D_FORTIFY_SOURCE=0 -fno-ident -fno-autolink "$@"
