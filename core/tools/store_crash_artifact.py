#!/usr/bin/env python3
"""Build a Store crash executable or record its uncut mutation trace for Buck."""

import argparse
import json
import os
from pathlib import Path
import tempfile

from store_crash_tests import CRASH_LIMIT, bridge_env, build_crash, count_cuts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--backend', required=True, choices=('cranelift', 'llvm', 'llvm-release'))
    parser.add_argument('--bridge', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    commands = parser.add_subparsers(dest='command', required=True)
    build = commands.add_parser('build')
    build.add_argument('--compiler', required=True, type=Path)
    build.add_argument('--runtime', required=True, type=Path)
    build.add_argument('--entry', required=True)
    build.add_argument('--corpus', choices=('disk', 'journal'), required=True)
    build.add_argument('--limit', type=int, default=CRASH_LIMIT)
    trace = commands.add_parser('trace')
    trace.add_argument('executable', type=Path)
    trace.add_argument('scenarios', nargs='+')
    args = parser.parse_args()
    if args.command == 'trace':
        env = dict(bridge_env(args.bridge), HIRSEL_W2_TRACE_CUTS='1')
        traces = {scenario: count_cuts(args.executable.resolve(), scenario, args.backend, env)
                  for scenario in args.scenarios}
        args.output.write_text(json.dumps(traces) + '\n')
        return

    from store_tests import crash_inputs, inputs

    root = Path(__file__).resolve().parents[2]
    with tempfile.TemporaryDirectory(dir=os.environ['BUCK_SCRATCH_PATH']) as tmp:
        work = Path(tmp).resolve()
        manifest = work / 'inputs.json'
        corpus = crash_inputs(root) if args.corpus == 'journal' else inputs(root, tests=True)
        manifest.write_text(json.dumps(corpus))
        env = dict(os.environ, XDG_DATA_HOME=str(work / 'data'), XDG_CACHE_HOME=str(work / 'cache'))
        build_crash(root, args.compiler, args.runtime, args.bridge, None, manifest, work,
                    args.backend, args.entry, env, 'store_crash.c', args.limit, output=args.output)


if __name__ == '__main__':
    main()
