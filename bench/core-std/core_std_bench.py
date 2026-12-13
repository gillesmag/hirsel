#!/usr/bin/env python3
"""Core & stdlib versus SOTA Rust crates: build, parity-check and measure the 45 core-std cases.

Each case runs as one child per arm (`core-std-hirsel`, `core-std-sota`) from the kit directory.
A child prints READY, waits on the gate, runs `iters` iterations, prints `DONE <ns>`, and ends with
`RESULT <iters> <bytes> <checksum> <extra>`. The nightly board times both arms of every case in the
same pair and reports the Hirsel/SOTA wall ratio; `scorecard` prints the same table for a local run.

Before a pair is scored or parity-checked, each arm must have timed exactly one positive region, printed
all four RESULT fields, and run the configured iterations, and both arms must have done equal work
(the same RESULT bytes). A pair that fails any of these invalidates its own row only.
"""
import argparse
import gzip
import hashlib
import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
sys.path[:0] = [str(HERE), str(ROOT / 'bench/structures'), str(ROOT / 'tools'), str(ROOT / 'core/tools'),
                str(ROOT / 'tools/tests')]

import corpora  # noqa: E402
import structures_bench  # noqa: E402

CASES = json.loads((HERE / 'cases.json').read_text())
ROWS = tuple(f"core-std/{case['id']}" for case in CASES)
ARMS = {'hirsel': 'core-std-hirsel', 'sota': 'core-std-sota'}
FILL = structures_bench.FILL
METHOD = 'core-std/1: gated op_ns per arm, Hirsel/SOTA wall ratio, parity checked at kit build'
CHECK_ITERS = 1


def run(argv, **kw):
    return structures_bench.run(argv, **kw)


def build_hirsel(compiler, runtime, cc, out, output):
    """Build the Hirsel arm with `compiler` and `runtime` into `output`; `out` holds its inputs and store."""
    from std_native import library_sources
    out.mkdir(parents=True, exist_ok=True)
    core, std, app = [dict(name=n, version='1') for n in ('core', 'std', 'corestd')]

    def library(package, signatures):
        return dict(package=package, dependencies=[] if package == core else [core],
                    sources=library_sources(ROOT / 'core' / package['name'], signatures))
    sources = [dict(file=str(f), modules=[f.stem], signatures=False)
               for f in sorted((HERE / 'hirsel').glob('*.hirsel'))]
    manifest = out / 'inputs.json'
    manifest.write_text(json.dumps(dict(core=core, packages=[
        library(core, True), library(std, False),
        dict(package=app, dependencies=[core, std], sources=sources)])))
    run([compiler, 'build', '--inputs', manifest, '--entry', 'corestd@1/main/main',
         '--backend', 'llvm', '--release', '--runtime', runtime, '--cc', cc,
         '--grant', 'Stdout', '--grant', 'Clock', '--grant', 'Random', '--dir', '.',
         '--set', f'build.root_limit={2 << 30}', '--store', out / 'store', '--json',
         '-o', output], cwd=ROOT, capture_output=True, text=True)


def child(kit, arm, case, iters, gate, dump=False):
    gate_arg = gate if arm == 'hirsel' else str(kit / gate)
    return [kit / ARMS[arm], case, iters, gate_arg, *(['dump'] if dump else [])]


def selected(only):
    """The cases `--only` names, in cases.json order; refuse an empty, unknown or partly unknown list."""
    if only is None:
        return CASES
    ids = [case['id'] for case in CASES]
    unknown = [name for name in only if name not in ids]
    if not only or unknown:
        raise ValueError('--only needs one or more known case ids'
                         + (f"; unknown: {', '.join(repr(name) for name in unknown)}" if unknown else '; got none'))
    return [case for case in CASES if case['id'] in only]


def require_pair(case, iters, results, regions, ns):
    """Refuse a timed pair before scoring. `results`, `regions` and `ns` map each arm to its RESULT
    fields, timed READY/DONE region count and summed region ns."""
    for arm in ARMS:
        if regions[arm] != 1:
            raise ValueError(f"{case['id']} {arm} timed {regions[arm]} regions, expected exactly one")
        if ns[arm] <= 0:
            raise ValueError(f"{case['id']} {arm} timed region is not positive ({ns[arm]} ns)")
        if len(results[arm]) != 4 or min(results[arm]) < 0:
            raise ValueError(f"{case['id']} {arm} RESULT {results[arm]} is not <iters> <bytes> <checksum> <extra>")
        if results[arm][0] != iters:
            raise ValueError(f"{case['id']} {arm} ran {results[arm][0]} iterations, configured {iters}")
    if results['hirsel'][1] != results['sota'][1]:
        raise ValueError(f"{case['id']} arms did unequal work: bytes {results['hirsel'][1]} vs {results['sota'][1]}")


def done_regions(stdout):
    """(region count, summed ns) of the DONE lines in an ungated child's `stdout`."""
    ns = [int(line.split()[1]) for line in stdout.splitlines() if line.startswith('DONE ')]
    return len(ns), sum(ns)


def dump_of(stdout):
    rows = [line.split()[1] if len(line.split()) > 1 else '' for line in stdout.splitlines()
            if line.startswith('DUMP')]
    if not rows:
        raise RuntimeError('no DUMP line')
    return bytes.fromhex(rows[-1])


def parity(kit, case, outputs):
    """Return None when both arms agree on `case`, else the reason they do not."""
    kind, results = case['parity'], {arm: structures_bench.last(out, 'RESULT') for arm, out in outputs.items()}
    timed = {arm: done_regions(out) for arm, out in outputs.items()}
    try:
        require_pair(case, CHECK_ITERS, results, {arm: t[0] for arm, t in timed.items()},
                     {arm: t[1] for arm, t in timed.items()})
    except ValueError as error:
        return str(error)
    if kind == 'checksum':
        return None if results['hirsel'][2] == results['sota'][2] else f'checksum differs {results}'
    dumps = {arm: dump_of(out) for arm, out in outputs.items()}
    text = (kit / 'text.bin').read_bytes()
    if kind == 'zstd-roundtrip':
        with tempfile.TemporaryDirectory() as scratch:
            for arm, frame in dumps.items():
                frame_path, plain = Path(scratch, f'{arm}.zst'), Path(scratch, arm)
                frame_path.write_bytes(frame)
                run([kit / ARMS['sota'], 'unzstd', frame_path, plain], capture_output=True, text=True)
                if plain.read_bytes() != text:
                    return f'{arm} zstd frame does not decode to text.bin'
        return None
    if kind == 'gzip-roundtrip':
        for arm, member in dumps.items():
            if gzip.decompress(member) != text:
                return f'{arm} gzip member does not inflate to text.bin'
        return None
    if kind == 'json-equal':
        loaded = {arm: json.loads(d) for arm, d in dumps.items()}
        return None if loaded['hirsel'] == loaded['sota'] else 'json documents differ'
    if kind == 'frame-equal':
        return None if dumps['hirsel'] == dumps['sota'] else 'websocket frames differ'
    if kind == 'float-roundtrip':
        want = [float(v) for v in (kit / 'floats.txt').read_text().split()]
        for arm, d in dumps.items():
            got = [float(v) for v in d.decode().split()]
            if got != want:
                return f'{arm} float text does not round-trip floats.txt'
        return None
    raise ValueError(f'unknown parity kind {kind}')


def check(kit, cases=CASES):
    """Parity-check each of `cases` at CHECK_ITERS; return the list of (case, reason) mismatches."""
    bad = []
    for case in cases:
        dump = case['parity'] != 'checksum'
        try:
            outputs = {arm: run(child(kit, arm, case['id'], CHECK_ITERS, FILL, dump), cwd=kit,
                                capture_output=True, text=True).stdout for arm in ARMS}
            reason = parity(kit, case, outputs)
        except (RuntimeError, OSError, ValueError, IndexError) as error:
            reason = ' '.join(str(error).split())[-400:] or 'failed'
        print(('ok   ' if reason is None else 'DIFF ') + case['id'] + ('' if reason is None else f' {reason}'),
              flush=True)
        if reason is not None:
            bad.append((case['id'], reason))
    print(f'core-std check: executed {len(cases)} case(s), {len(bad)} invalid', flush=True)
    return bad


def time_case(kit, case, perf, work, iters=None):
    """Time both arms of `case` once; return {arm: gated row}."""
    n = iters or case['iters']
    return {arm: structures_bench.gated(kit, child(kit, arm, case['id'], n, 'gate'), perf, work / arm,
                                        count_cycles=bool(perf))
            for arm in ARMS}


def ratio(h, s):
    return round(h / s, 3) if s else None


def finish_kit(kit, sota, hirsel):
    """Lay out a kit directory from built arm binaries: corpora, gate fill, parity check."""
    kit.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(sota, kit / ARMS['sota'])
    shutil.copyfile(hirsel, kit / ARMS['hirsel'])
    for arm in ARMS.values():
        os.chmod(kit / arm, 0o755)
    corpora.write(kit)
    run([kit / ARMS['sota'], 'zstd-frame', 'text.bin', 'text.zst'], cwd=kit, capture_output=True, text=True)
    (kit / FILL).write_bytes(bytes(4096))
    bad = check(kit)
    if bad:
        raise RuntimeError(f'core-std parity failed: {bad}')


def kit_files(kit):
    return {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(kit.iterdir())
            if p.is_file() and p.name != 'kit.json'}


def prepare_kit(source, identity, kit, work, cargo_build, cc):
    """Board kit: build the SOTA arm with `cargo_build(rust_dir, target_dir)`, the Hirsel arm with the
    pinned compiler, then corpora, parity and kit.json."""
    from perf_board import wire
    rust_dir = work / 'core-std-rust'
    shutil.copytree(source / 'bench/core-std/rust', rust_dir)
    sota = cargo_build(rust_dir, work / 'core-std-target')
    hirsel = work / 'core-std-hirsel' / ARMS['hirsel']
    build_hirsel(identity['compiler'], identity['runtime'], cc, hirsel.parent, hirsel)
    finish_kit(kit, sota, hirsel)
    (kit / 'kit.json').write_bytes(wire.canonical(dict(suite='core-std', peers={}, files=kit_files(kit),
                                                       identities=METHOD)))


def inputs(kit, locked):
    """Validate a locked core-std kit before the nightly lease starts; {row: (contract, None)}."""
    from perf_board import wire
    from perf_producer import digest
    wire.object_fields(locked, {"suite", "peers", "files", "identities"})
    wire.require(locked["suite"] == "core-std" and locked["peers"] == {} and locked["identities"] == METHOD,
                 "foreign core-std method")
    for image in ARMS.values():
        wire.require(os.access(kit / image, os.X_OK) and image in locked["files"], f"missing {image}")
    return {row: (digest((row, METHOD)), None) for row in ROWS}


def observe(kit, output, samples=1, perf=None, cases=CASES):
    """Time each of `cases` in `kit`, both arms per sample; {row: board sample}. A failed case fails its row only."""
    run_kit = output / 'kit'
    shutil.copytree(kit, run_kit, symlinks=True, ignore=shutil.ignore_patterns('gate'))
    run_kit.chmod(0o755)  # a stored kit is read-only; the gate FIFO is made in the copy
    rows = {}
    for case in cases:
        row = f"core-std/{case['id']}"
        try:
            readings = [time_case(run_kit, case, perf, output / 'work' / case['id']) for _ in range(samples)]
            for r in readings:
                require_pair(case, case['iters'], {arm: r[arm]['result'] for arm in ARMS},
                             {arm: r[arm]['regions'] for arm in ARMS}, {arm: r[arm]['op_ns'] for arm in ARMS})
            if any(r[arm]['result'] != readings[0][arm]['result'] for r in readings for arm in ARMS):
                raise RuntimeError('result changed between samples')
            if readings[0]['hirsel']['result'][2] != readings[0]['sota']['result'][2] and case['parity'] == 'checksum':
                raise RuntimeError(f"checksums differ {readings[0]['hirsel']['result']} {readings[0]['sota']['result']}")
            wall = {arm: int(statistics.median(r[arm]['op_ns'] for r in readings)) for arm in ARMS}
            rows[row] = dict(outcome='ok', metrics=dict(wall=wall['hirsel'] / wall['sota'], hirsel_ns=wall['hirsel'],
                                                        sota_ns=wall['sota']))
        except (RuntimeError, OSError, ValueError, IndexError) as error:
            rows[row] = dict(outcome='invalid-oracle', reason=' '.join(str(error).split())[-400:] or 'failed')
    return rows


def scorecard(rows, cases=CASES):
    """Markdown table of `cases` in `rows` ({row: board row}), the ranked > 1.25x shortlist, and the
    executed count with every incomplete or invalid row."""
    lines = ['| # | Case | Domain | Hirsel | SOTA | Hirsel ns | SOTA ns | Ratio | Target | Tag |',
             '|---|---|---|---|---|---:|---:|---:|---:|---|']
    short = []
    for i, case in enumerate(cases, 1):
        row = rows.get(f"core-std/{case['id']}", {})
        m = row.get('metrics', {})
        r = m.get('wall')
        r = round(r, 3) if r is not None else None
        cell = f'{r:.3f}x' if r is not None else f"failed: {row.get('reason', 'missing')}"
        lines.append(f"| {i} | `{case['id']}` | {case['domain']} | {case['hirsel']} | {case['sota']} | "
                     f"{m.get('hirsel_ns', '')} | {m.get('sota_ns', '')} | {cell} | "
                     f"{case['target']} | {case['tag']} |")
        if r is not None and r > 1.25:
            short.append((r, case))
    short.sort(key=lambda x: -x[0])
    lines += ['', '## Shortfalls above 1.25x, worst first', '']
    lines += [f"{n}. `{c['id']}` {r:.3f}x vs {c['sota']} (target {c['target']}, {c['tag']})"
              for n, (r, c) in enumerate(short, 1)] or ['None.']
    failed = incomplete(rows, cases)
    executed = sum(1 for case in cases if f"core-std/{case['id']}" in rows)
    lines += ['', f'Executed {executed} of {len(cases)} case(s); {len(failed)} incomplete or invalid:', '']
    lines += [f'- `{row}`: {reason}' for row, reason in failed] or ['None.']
    return '\n'.join(lines) + '\n'


def incomplete(rows, cases=CASES):
    """[(row, reason)] for each of `cases` without an ok reading in `rows`."""
    return [(row, rows[row].get('reason', rows[row]['outcome']) if row in rows else 'not executed')
            for row in (f"core-std/{case['id']}" for case in cases) if rows.get(row, {}).get('outcome') != 'ok']


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    p = sub.add_parser('hirsel', help='build the Hirsel arm with the pinned artifacts')
    p.add_argument('--artifacts', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    p = sub.add_parser('kit', help='lay out a kit from built arms and parity-check it')
    p.add_argument('kit', type=Path)
    p.add_argument('--sota', type=Path, required=True)
    p.add_argument('--hirsel', type=Path, required=True)
    p = sub.add_parser('check', help='parity-check a kit')
    p.add_argument('kit', type=Path)
    p.add_argument('--only', nargs='*', help='case ids to check (default: all)')
    p = sub.add_parser('measure', help='time a kit and write the scorecard')
    p.add_argument('kit', type=Path)
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--samples', type=int, default=5)
    p.add_argument('--perf')
    p.add_argument('--json', type=Path)
    p.add_argument('--only', nargs='*', help='case ids to time (default: all)')
    p = sub.add_parser('calibrate', help='print SOTA-arm wall per case at its configured iters')
    p.add_argument('kit', type=Path)
    p.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    try:
        cases = selected(getattr(args, 'only', None))
    except ValueError as error:
        parser.error(str(error))
    if args.command == 'hirsel':
        a = json.loads(args.artifacts.read_text())
        build_hirsel(a['compiler'], a['runtime'], ROOT / 'tools/buck2/toolchains/llvm-files/bin/hirsel-clang',
                     args.out, args.out / ARMS['hirsel'])
    elif args.command == 'kit':
        finish_kit(args.kit, args.sota, args.hirsel)
    elif args.command == 'check':
        return 1 if check(args.kit, cases) else 0
    elif args.command == 'measure':
        rows = observe(args.kit, args.out, samples=args.samples, perf=args.perf, cases=cases)
        if args.json:
            args.json.write_text(json.dumps(rows, indent=1))
        print(scorecard(rows, cases))
        return 1 if incomplete(rows, cases) else 0
    elif args.command == 'calibrate':
        for case in CASES:
            got = time_case(args.kit, case, None, args.out / case['id'])
            print(f"{case['id']:22} iters={case['iters']:7} sota={got['sota']['op_ns'] / 1e6:8.2f}ms "
                  f"hirsel={got['hirsel']['op_ns'] / 1e6:8.2f}ms", flush=True)
    return 0


if __name__ == '__main__':
    sys.exit(main())
