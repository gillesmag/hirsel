#!/bin/sh
set -eu
kit=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
. "$kit/target.sh"
inputs=${HIRSEL_DARWIN_INPUTS:?initialize the Darwin archive build with foreign-env.sh}
headers=$inputs/zig/lib/libc/include/any-darwin-any
compiler=clang
if [ "${0##*/}" = darwin-cxx ]; then
    compiler=clang++
    set -- -nostdinc++ -isystem "$inputs/zig/lib/libcxx/include" \
        -D_LIBCPP_HARDENING_MODE_DEFAULT=_LIBCPP_HARDENING_MODE_NONE \
        -D_LIBCPP_ASSERTION_SEMANTIC_DEFAULT=_LIBCPP_ASSERTION_SEMANTIC_IGNORE "$@"
fi
exec "$inputs/llvm/bin/$compiler" "--target=$darwin_triple" -nostdlibinc \
    -D_FORTIFY_SOURCE=0 -fno-ident -fno-autolink "$@" -isystem "$headers"
