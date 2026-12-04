#!/usr/bin/env python3
"""Run the store's S2 evaluator laws and its native crash cuts.

The disk tests themselves run with the rest of the store package under
`hirsel test core/programs/store` (store_tests.py).
"""
import argparse
import contextlib
import json
import os
from pathlib import Path
import re
import tempfile

from std_native import ROOT, Evaluator
from store_tests import inputs
from store_crash_tests import (CUT_SHARDS, SCENARIOS, TIERED_CRASH_LIMIT, TIERED_SCENARIOS, WINDOW_FAILURES,
                               bridge_env, replay_crashes, run_crashes)

# Evaluator instructions measured on the unchanged stress law, plus 25% rounded up.
INSTRUCTION_ALLOWANCES = {'pack_bound': 1_622_341_249}  # measured 1_297_872_999

LAWS = ('frames', 'paged_manifest', 'page_emission', 'paged_inventory', 'page_location_closure',
        'paged_generation', 'import_read_boundaries', 'opening', 'db', 'watermark_reissue',
        'db_refusal', 'schema_refusal', 'publish_refusal', 'pack_bound', 'branches', 'resident_charge')
MANIFEST_LAWS = frozenset({'paged_manifest', 'page_emission', 'page_location_closure'})

# Orchestrator ruling: these evaluator assembly defects ride with owner914.
# Execute and report every law; only this exact failure family is nonblocking.
ASSEMBLY_OWNER = 'core-ops-914'
# Log@1 live reads: one uncut run each, the adapter staging the writer.
LIVE_READ_SCENARIOS = ('follower-durable', 'follower-boundary', 'read-only-durable', 'read-only-creation', 'follower-polls',
                       'follower-poison', 'follower-restart', 'follower-cut')
KNOWN_ASSEMBLY = frozenset({'opening', 'db', 'db_refusal', 'schema_refusal', 'pack_bound'})
# Balanced four-way crash partition so each RE backend target finishes in <= 5 min.
DISK_PART_B = ('index-build',)
DISK_PART_C = ('catch-up',)
DISK_PART_A = tuple(s for s in SCENARIOS if s not in (*DISK_PART_B, *DISK_PART_C))
DISK_NATIVE_PARTS = ('a', 'b', 'c', 'tiered')
DISK_COUNTS = ('checkpoint-reopen', 'checkpoint-reopen-sync-failure', 'install-refusals',
               'watermark-absent', 'watermark-torn', *LIVE_READ_SCENARIOS, *WINDOW_FAILURES)


def disk_part(part):
    return {'a': (DISK_PART_A, DISK_COUNTS, ('window',)), 'b': (DISK_PART_B, (), ()),
            'c': (DISK_PART_C, (), ()), 'tiered': (TIERED_SCENARIOS, (), ())}[part]


def known_assembly(row):
    return (row.get('engine') == 'evaluator' and row.get('law') in KNOWN_ASSEMBLY
            and re.fullmatch(r'not well formed: f[0-9]+: a[0-9]+: base is not a pointer',
                             row.get('result', {}).get('error', '')) is not None)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--root', type=Path, default=ROOT)
    p.add_argument('--compiler', type=Path)
    p.add_argument('--evaluator', type=Path)
    p.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    p.add_argument('--cc', type=Path)
    p.add_argument('--bridge', type=Path, default=os.environ.get('HIRSEL_STORE_CRASH_BRIDGE'))
    p.add_argument('--backend', action='append', choices=['evaluator', 'cranelift', 'llvm', 'llvm-release'])
    selector = p.add_mutually_exclusive_group()
    selector.add_argument('--crash-scenario', choices=SCENARIOS + TIERED_SCENARIOS + LIVE_READ_SCENARIOS + WINDOW_FAILURES)
    selector.add_argument('--directory-eio', action='store_true', help='run only the Directory EIO sweep')
    selector.add_argument('--part', choices=DISK_NATIVE_PARTS, help='balanced native crash partition (a, b, c, or tiered)')
    p.add_argument('--executable', type=Path, default=os.environ.get('HIRSEL_STORE_CRASH_EXECUTABLE'))
    p.add_argument('--trace', type=Path, default=os.environ.get('HIRSEL_STORE_CRASH_TRACE'))
    p.add_argument('--cut-shard', type=int, choices=range(1, CUT_SHARDS + 1))
    p.add_argument('--report', type=Path)
    p.add_argument('--test-threads', type=int, choices=[1], default=1)
    args = p.parse_args()
    if args.executable:
        if not (args.bridge and args.part and args.backend and len(args.backend) == 1
                and args.backend[0] != 'evaluator' and bool(args.trace) == bool(args.cut_shard)):
            p.error('an executable requires one native backend, a part and bridge, and a trace for each cut shard')
        cases, counts, sectors = disk_part(args.part)
        traces = json.loads(args.trace.read_text()) if args.trace else None
        if traces is not None and set(traces) != set(cases):
            p.error('trace scenarios do not match the selected part')
        engine, = args.backend
        crashes = replay_crashes(args.executable.resolve(), engine, bridge_env(args.bridge), cases,
                                 count_only=counts, sectors=sectors, receipts=True,
                                 traces=traces, shard=args.cut_shard)
        if args.report:
            args.report.write_text(json.dumps([dict(engine=engine, passed=True, crashes=crashes)], indent=2) + '\n')
        return 0
    if args.trace or args.cut_shard:
        p.error('a cut shard requires a declared executable and trace')
    rows = []
    with tempfile.TemporaryDirectory(prefix='hirsel-store-disk-laws-') as tmp, contextlib.ExitStack() as resources:
        work = Path(tmp)
        corpus = inputs(args.root.resolve(), tests=True)
        crash_manifest = work / 'crash-inputs.json'
        crash_manifest.write_text(json.dumps(corpus))
        manifest = work / 'inputs.json'
        manifest.write_text(json.dumps(inputs(args.root.resolve(), tests=True)))
        evaluator = resources.enter_context(Evaluator(args.evaluator.resolve())) if args.evaluator else None
        defaults = ['cranelift', 'llvm', 'llvm-release'] if args.directory_eio else ['evaluator', 'cranelift', 'llvm', 'llvm-release']
        for engine in args.backend or defaults:
            if engine == 'evaluator':
                if args.directory_eio:
                    p.error('the Directory EIO sweep requires a native backend')
                if args.evaluator is None:
                    p.error('evaluator backend requires --evaluator')
                for name in LAWS:
                    module = 'manifest' if name in MANIFEST_LAWS else 'store'
                    result = evaluator.evaluate(manifest, f'store@1/{module}/disk_law_{name}',
                                                instructions=INSTRUCTION_ALLOWANCES.get(name))
                    try:
                        report = json.loads(result.stdout)
                    except ValueError:
                        report = {'stdout': result.stdout.decode(errors='replace'), 'stderr': result.stderr.decode(errors='replace')}
                    good = result.returncode == 0 and report.get('outcome') == {'kind': 'returned', 'values': [1]}
                    rows.append(dict(engine=engine, law=name, passed=good, result=report))
                    print(f'{engine} {name}: {"PASS" if good else "FAIL"}', flush=True)
            else:
                if args.compiler is None or args.runtime is None or args.bridge is None:
                    p.error('native backends require --compiler, --runtime and --bridge')
                try:
                    tiered = (() if args.directory_eio or args.part in ('a', 'b', 'c')
                              else (args.crash_scenario,) if args.crash_scenario in TIERED_SCENARIOS
                              else () if args.crash_scenario else TIERED_SCENARIOS)
                    if args.crash_scenario in TIERED_SCENARIOS or args.part == 'tiered':
                        cuts = []
                    else:
                        count = args.crash_scenario in LIVE_READ_SCENARIOS + WINDOW_FAILURES
                        if args.part:
                            cases, count_only, sectors = disk_part(args.part)
                        else:
                            cases = () if count else (args.crash_scenario,) if args.crash_scenario else SCENARIOS
                            count_only = (args.crash_scenario,) if count else () if args.crash_scenario else DISK_COUNTS
                            if args.crash_scenario == 'window':
                                count_only = WINDOW_FAILURES
                            sectors = ('window',) if args.crash_scenario in (None, 'window') else ()
                        cuts = run_crashes(args.root.resolve(), args.compiler, args.runtime, args.bridge,
                                           args.cc, crash_manifest, work, engine, scenarios=cases,
                                           count_only=count_only, receipts=True, sectors=sectors,
                                           eio_only=args.directory_eio)
                    if tiered:
                        cuts += run_crashes(args.root.resolve(), args.compiler, args.runtime, args.bridge,
                                            args.cc, crash_manifest, work, engine, scenarios=tiered,
                                            receipts=True, limit=TIERED_CRASH_LIMIT)
                    rows.append(dict(engine=engine, passed=True, crashes=cuts))
                except RuntimeError as error:
                    rows.append(dict(engine=engine, passed=False, crash_failure=str(error)))
    failures = [row for row in rows if not row['passed']]
    for row in failures:
        if known_assembly(row):
            row['known_failure_owner'] = ASSEMBLY_OWNER
    if args.report:
        args.report.write_text(json.dumps(rows, indent=2) + '\n')
    if failures:
        print(json.dumps(failures, indent=2))
    known = sum(known_assembly(row) for row in failures)
    if known:
        print(f'{known} known evaluator assembly failures ride; owner {ASSEMBLY_OWNER}', flush=True)
    return int(any(not known_assembly(row) for row in failures))


if __name__ == '__main__':
    raise SystemExit(main())
