#!/usr/bin/env bash
set -euo pipefail

usage() {
    cat <<'USAGE'
Usage:
  tools/tla-check.sh [-config FILE] [-workers N] [-deadlock] MODEL.tla
  tools/tla-check.sh conform [-config FILE] -trace FILE.jsonl MODEL.tla

The config defaults to MODEL.cfg beside the module. Explicit paths are relative
to the caller. Model checks run in the module directory. Use -deadlock to
disable deadlock checking, as in TLC. The default is one worker.

Model checks use the pinned TLC and CommunityModules jars in
${FORMAL_TOOLS:-~/.local/opt/fleet-formal}. Install everystate 0.4.1 at
~/.local/bin/everystate or on PATH for the conform command.

Conform reads everystate JSONL observations and prints its JSON report. Use the
existing TLC replay commands for raw simulator captures:
  python3 proofs/fleet/check_proofs.py --trace-only
  python3 proofs/store/check_proofs.py --trace-only
  python3 proofs/runner/check_proofs.py --trace-only
Real TLC has no equivalent to the generic conform command. The generic
wrapper does not cache; the proof runners declare their inputs and outcomes.
USAGE
}

fail() {
    printf 'tla-check: %s\n' "$*" >&2
    exit 1
}

find_everystate() {
    local version
    if [[ -x "$HOME/.local/bin/everystate" ]]; then
        everystate="$HOME/.local/bin/everystate"
    else
        everystate=$(type -P everystate) || fail 'everystate 0.4.1 is required (pin 875466de)'
    fi
    [[ $everystate = /* ]] || everystate="$PWD/$everystate"
    version=$("$everystate" --version)
    [[ $version == 'everystate 0.4.1' ]] || fail "expected everystate 0.4.1, got $version"
    printf 'tla-check: using %s\n' "$version" >&2
}

mode=model
if [[ ${1:-} == conform ]]; then
    mode=conform
    shift
fi

model=
config=
trace=
workers=
skip_deadlock=false
while (( $# )); do
    case "$1" in
        -h|--help) usage; exit 0 ;;
        -deadlock) skip_deadlock=true ;;
        -config|-trace|-workers)
            [[ ${2:-} && $2 != -* ]] || fail "$1 needs a value"
            case "$1" in
                -config) config=$2 ;;
                -trace) trace=$2 ;;
                -workers) workers=$2 ;;
            esac
            shift
            ;;
        -*) fail "unknown option $1 (see --help)" ;;
        *)
            [[ ! $model ]] || fail 'expected one TLA+ module'
            model=$1
            ;;
    esac
    shift
done

[[ $model == *.tla && -f $model && -r $model ]] ||
    fail 'expected a readable .tla module (see --help)'
model_dir=$(cd -- "$(dirname -- "$model")" && pwd -P)
module=${model##*/}
model="$model_dir/$module"
config=${config:-${model%.tla}.cfg}
[[ $config = /* ]] || config="$PWD/$config"
[[ -f $config && -r $config ]] || fail "missing or unreadable config $config (use -config FILE)"

if [[ $mode == conform ]]; then
    [[ ! $workers && $skip_deadlock == false ]] ||
        fail 'conform requires everystate and accepts only -config and -trace'
    [[ -f $trace && -r $trace ]] || fail 'conform requires a readable -trace FILE'
    [[ $trace = /* ]] || trace="$PWD/$trace"
    find_everystate
    cd -- "$model_dir"
    if report=$("$everystate" conform -json -config "$config" -trace "$trace" "$module"); then
        # A successful result can omit rows that lack both action and state.
        python3 -c '
import json, sys

report = json.load(sys.stdin)
if report["status"] != "conforms" or report["ignored"]:
    sys.exit("tla-check: conform must check every trace observation")
' <<< "$report"
        printf '%s\n' "$report"
    else
        status=$?
        printf '%s\n' "$report"
        exit "$status"
    fi
    exit 0
fi

[[ ! $trace ]] || fail 'use conform for -trace FILE'
workers=${workers:-1}
[[ $workers =~ ^[1-9][0-9]*$ ]] || fail '-workers must be a positive integer'
args=(-config "$config" -workers "$workers")
if [[ $skip_deadlock == true ]]; then
    args+=(-deadlock)
fi
args+=("$model")

exec python3 "$(dirname -- "$0")/../proofs/tlc.py" "${args[@]}"
