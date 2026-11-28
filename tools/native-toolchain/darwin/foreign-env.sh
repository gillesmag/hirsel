#!/bin/sh
# The caller sets darwin_kit and supplies its absolute scratch directory.
darwin_setup() {
    darwin_scratch=$1
    HIRSEL_DARWIN_INPUTS=$(python3 "$darwin_kit/prepare-inputs.py" "$darwin_scratch")
    export HIRSEL_DARWIN_INPUTS
    llvm=$HIRSEL_DARWIN_INPUTS/llvm
    . "$darwin_kit/target.sh"
    stage=$(mktemp -d "$darwin_scratch/hirsel-foreign.XXXXXX")
}
