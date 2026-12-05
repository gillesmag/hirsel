#!/usr/bin/env python3
"""Gate every evaluator-eligible law through the existing contract walker."""
import argparse
import json
import os
from pathlib import Path
import unittest

import sdk_package
from std_native import ROOT, discover, run

# //:core-evaluator-{1..SHARDS} split the discovered laws; one leaf ran about 3,250 s
# (SENTINEL-LEVERS-5372).
SHARDS = 8


def parse_shard(spec):
    index, _, total = spec.partition('/')
    if not (index.isdigit() and total.isdigit() and 1 <= int(index) <= int(total)):
        raise argparse.ArgumentTypeError(f'expected I/N with 1 <= I <= N, got {spec!r}')
    return int(index), int(total)


def shard_laws(contracts, index, total):
    """Shard I/N of the discovered laws: each law falls in exactly one shard."""
    return contracts[index - 1::total]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--evaluator', type=Path, required=True)
    parser.add_argument('--compiler', type=Path)
    parser.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    parser.add_argument('--root', type=Path, default=ROOT)
    parser.add_argument('--filter', action='append', default=[])
    parser.add_argument('--cgroup', action='store_true',
                        help='run the laws that launch a confined compiler worker')
    parser.add_argument('--node', default='node')
    parser.add_argument('--probe-native-only', action='store_true',
                        help='run only the budget and until exclusions through the evaluator, all of them '
                             'whatever --shard says (the probe selects few laws)')
    parser.add_argument('--shard', type=parse_shard,
                        help='run shard I/N of the selected laws; shard 1 also runs the packed SDK check')
    # The combined core gate asks all harnesses for serial bodies. This harness
    # has one unittest body; accept exactly that same serial setting.
    parser.add_argument('--test-threads', type=int, choices=[1], default=1)
    args = parser.parse_args()
    if args.compiler and not args.runtime:
        parser.error('--compiler requires --runtime for the build revision law')

    root = args.root.resolve()
    node_dist = os.environ.get('HIRSEL_SDK_NODE_DIST')
    packed = (not args.cgroup and not args.probe_native_only and (args.shard is None or args.shard[0] == 1)
              and (sdk_package.SELECTOR in args.filter or (node_dist and not args.filter)))
    filters = args.filter if args.cgroup else [selector for selector in args.filter if selector != sdk_package.SELECTOR]
    if packed and (not node_dist or not args.compiler or not args.runtime):
        parser.error('the packed SDK check requires the Buck SDK toolchain, compiler and runtime')

    class Laws(unittest.TestCase):
        def test_every_evaluator_eligible_law(self):
            if args.cgroup or not args.filter or filters:
                self.check_evaluator_laws()
            if packed:
                tools = [Path(os.environ['HIRSEL_SDK_' + name]).resolve()
                         for name in ('TYPESCRIPT', 'NODE_TYPES', 'UNDICI_TYPES')]
                sdk_package.check(root, args.compiler.resolve(), args.runtime.resolve(), Path(node_dist).resolve(), tools)
                print(f'{sdk_package.SELECTOR}: PASS', flush=True)

        def check_evaluator_laws(self):
            contracts = [case for case in discover(root, filters) if case.requires_compiler_worker == args.cgroup]
            if args.probe_native_only:
                contracts = [case for case in contracts if case.native_only and case.native_only.probe]
                self.assertTrue(contracts, 'zero provisional native-only laws selected')
            elif args.shard:
                contracts = shard_laws(contracts, *args.shard)
                self.assertTrue(contracts, f'shard {args.shard[0]}/{args.shard[1]} selects no law')
            owners = json.loads(Path(__file__).with_name('std_native_owners.json').read_text())
            rows = run(root, args.compiler.resolve() if args.compiler else None,
                       args.runtime.resolve() if args.runtime else None, contracts, ['evaluator'], None, owners,
                       evaluator=args.evaluator.resolve(), compare_revisions=args.compiler is not None, node=args.node,
                       probe_native_only=args.probe_native_only)
            eligible = [row for row in rows if row['applicable']]
            if not args.probe_native_only:
                self.assertTrue(eligible, 'zero evaluator-eligible laws selected')
            findings = [f"{row['file']}:{row['line']} {row['test']}: {row['cause']} "
                        f"({row.get('seconds', 0):.3f}s, {row.get('instruction_budget', 0)} instructions)"
                        for row in eligible if not row['ran'] or not row['passed']]
            findings += [f"{row['test']}: native-only law was counted as a pass"
                         for row in rows if not row['applicable']
                         and (not row['native_only'] or row['passed'] is not None)]
            self.assertFalse(findings, '\n' + '\n'.join(findings))
            if args.probe_native_only:
                self.assertTrue(rows and all(row['ran'] for row in rows), 'a provisional law did not run')

    result = unittest.TextTestRunner(verbosity=2).run(unittest.defaultTestLoader.loadTestsFromTestCase(Laws))
    return int(not result.wasSuccessful())


if __name__ == '__main__':
    raise SystemExit(main())
