#!/usr/bin/env python3
"""Structures: hash map, binary heap, union-find and B-tree, Hirsel against safe Rust.

prepare  builds both programs into --out (Hirsel through the pinned release
         compiler and runtime of core/tools/measurement_artifacts.py, Rust with rustc).
check    runs every case at n = 1, 17 and 100000 and requires the Hirsel and Rust
         RESULT lines (ops, checksum, verify) to be equal. That checksum, computed
         independently by both programs, is the only correctness oracle.
measure  runs from the --out directory alone (it is what goes to a Boat VM):
         instructions:u at 100k with counters only around the op loops (gated),
         op-loop wall time at full size (interleaved samples, median, not gated),
         and bytes per entry. Prints per-row Hirsel/Rust ratios; no geomean.
"""
import argparse
import json
import os
import re
from pathlib import Path
import select
import shlex
import statistics
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent

# structure -> (cases, full size). Upstream demodin-eval sizes, five cases each.
STRUCTURES = {
    'hashmap': (['get_hit', 'get_miss', 'insert', 'mixed', 'churn'], 2_000_000),
    'heap': (['hold', 'replace', 'push_random', 'pop_all', 'merge'], 3_000_000),
    'unionfind': (['find_deep', 'random_unions', 'percolation', 'kruskal_small', 'mixed_small'], 4_000_000),
    'btree': (['get_hit', 'insert_random', 'range_short', 'delete_random', 'mixed'], 4_000_000),
}
GATED_N = 100_000
CHECK_SIZES = (1, 17, GATED_N)
ARMS = {'hirsel': 'structures-hirsel', 'rust': 'structures-rust'}
FILL = 'fill'  # a regular file of gate bytes, for ungated runs


def run(argv, **kw):
    result = subprocess.run([str(a) for a in argv], **kw)
    if result.returncode:
        raise RuntimeError(f'exit {result.returncode}: {shlex.join(map(str, argv))}\n'
                           + (result.stdout or '')[-4000:] + (result.stderr or '')[-4000:])
    return result


def build_hirsel(compiler, runtime, cc, out, output):
    """Build the Hirsel arm with `compiler` and `runtime` into `output`; `out` holds its inputs and store."""
    sys.path.insert(0, str(ROOT / 'core/tools'))
    from std_native import library_sources
    out.mkdir(parents=True, exist_ok=True)
    core, std, app = [dict(name=n, version='1') for n in ('core', 'std', 'structures')]

    def library(package, signatures):
        return dict(package=package, dependencies=[] if package == core else [core],
                    sources=library_sources(ROOT / 'core' / package['name'], signatures))
    sources = [dict(file=str(f), modules=[f.stem], signatures=False)
               for f in sorted((HERE / 'hirsel').glob('*.hirsel'))]
    manifest = out / 'inputs.json'
    manifest.write_text(json.dumps(dict(core=core, packages=[
        library(core, True), library(std, False),
        dict(package=app, dependencies=[core, std], sources=sources)])))
    # --dir . grants the launch directory: the gate FIFO and the fill file live there.
    run([compiler, 'build', '--inputs', manifest, '--entry', 'structures@1/main/main',
         '--backend', 'llvm', '--release', '--runtime', runtime, '--cc', cc,
         '--grant', 'Stdout', '--grant', 'Clock', '--dir', '.',
         '--set', f'build.root_limit={2 << 30}', '--store', out / 'store', '--json',
         '-o', output], cwd=ROOT, capture_output=True, text=True)


def prepare(out, artifacts):
    out.mkdir(parents=True, exist_ok=True)
    if artifacts is None:
        artifacts = json.loads(run([sys.executable, ROOT / 'core/tools/measurement_artifacts.py'],
                                   cwd=ROOT, capture_output=True, text=True).stdout)
    else:
        artifacts = json.loads(artifacts.read_text())
    build_hirsel(artifacts['compiler'], artifacts['runtime'],
                 ROOT / 'tools/buck2/toolchains/llvm-files/bin/hirsel-clang', out, out / ARMS['hirsel'])
    run(['rustc', '--edition=2021', '-Copt-level=3', '-Coverflow-checks=yes', '-Ccodegen-units=1',
         HERE / 'rust/structures.rs', '-o', out / ARMS['rust']], capture_output=True, text=True)
    (out / FILL).write_bytes(bytes(4096))
    (out / 'structures_bench.py').write_bytes(Path(__file__).read_bytes())
    print(f'prepared {out}')


def child(out, arm, structure, case, n, gate):
    gate_arg = gate if arm == 'hirsel' else str(out / gate)
    return [out / ARMS[arm], structure, case, n, gate_arg]


def last(stdout, tag):
    rows = [line.split()[1:] for line in stdout.splitlines() if line.startswith(tag + ' ')]
    if not rows:
        raise RuntimeError(f'no {tag} line in:\n{stdout[-2000:]}')
    return [int(v) for v in rows[-1]]


def check(out):
    bad = 0
    for structure, (cases, _) in STRUCTURES.items():
        for case in cases:
            for n in CHECK_SIZES:
                got = {arm: last(run(child(out, arm, structure, case, n, FILL), cwd=out,
                                     capture_output=True, text=True).stdout, 'RESULT') for arm in ARMS}
                same = got['hirsel'] == got['rust']
                bad += not same
                print(('ok   ' if same else 'DIFF ') + f'{structure} {case} {n}'
                      + ('' if same else f" hirsel={got['hirsel']} rust={got['rust']}"), flush=True)
    print(f'structures check: {bad} mismatches')
    return 1 if bad else 0


def counter(control, ack, action):
    os.write(control, (action + '\n').encode())
    if not select.select([ack], [], [], 30)[0] or not os.read(ack, 4096).startswith(b'ack'):
        raise RuntimeError('perf control did not acknowledge ' + action)


def gated(out, argv, perf, work, *, counter_times=False, launcher=()):
    """Run one child through its READY/DONE regions; counters only inside them."""
    work.mkdir(parents=True, exist_ok=True)
    fifos = [out / 'gate', work / 'control', work / 'ack']
    for path in fifos if perf else fifos[:1]:
        path.unlink(missing_ok=True)
        os.mkfifo(path)
    gate = os.open(out / 'gate', os.O_RDWR)
    controls = [os.open(p, os.O_RDWR | os.O_NONBLOCK) for p in fifos[1:]] if perf else []
    csv = work / 'perf.csv'
    prefix = [*shlex.split(perf), 'stat', '--no-big-num', '-x,', '-e', 'instructions:u', '-D', '-1',
              f'--control=fifo:{fifos[1]},{fifos[2]}', '-o', csv, '--'] if perf else []
    process = subprocess.Popen([str(a) for a in (*launcher, *prefix, *argv)], cwd=out, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, text=True)
    lines, regions, ns = [], 0, 0
    try:
        for line in process.stdout:
            lines.append(line)
            if line == 'READY\n':
                if perf:
                    counter(*controls, 'enable')
                os.write(gate, b's')
            elif line.startswith('DONE '):
                if perf:
                    counter(*controls, 'disable')
                regions += 1
                ns += int(line.split()[1])
                os.write(gate, b'f')
        code = process.wait()
    finally:
        if process.poll() is None:
            process.kill()
        os.close(gate)
        for fd in controls:
            os.close(fd)
    if code:
        raise RuntimeError(f'exit {code}: {argv}\n{process.stderr.read()[-2000:]}')
    stdout = ''.join(lines)
    row = dict(result=last(stdout, 'RESULT'), regions=regions, op_ns=ns)
    if perf:
        # value,unit,event,running ns,active percent: the board requires a fully active counter.
        perf_lines = csv.read_text().splitlines()
        if counter_times:
            row['pmu_times_ns'] = [
                [int(enabled), int(running)] for line in perf_lines
                if (fields := re.fullmatch(r'instructions:u: (?:-?\d+: )?\d+ (\d+) (\d+)', line))
                for enabled, running in [fields.groups()]
            ]
        value, _, _, running, active = [line.split(',') for line in perf_lines if line[:1].isdigit()][0][:5]
        row.update(instructions=int(value), counter_runtime_ns=int(running), counter_active_percent=float(active))
    return row


def layout(out, arm, structure, n, *, launcher=()):
    stdout = run([*launcher, *child(out, arm, structure, 'layout', n, FILL)], cwd=out,
                 capture_output=True, text=True).stdout
    held, entries = last(stdout, 'LAYOUT')
    return dict(bytes=held, entries=entries, bytes_per_entry=held / entries)


def environment():
    def read(path):
        try:
            return Path(path).read_text().strip()
        except OSError:
            return None
    cpu = next((line.split(':', 1)[1].strip() for line in (read('/proc/cpuinfo') or '').splitlines()
                if line.startswith('model name')), None)
    return dict(cpu=cpu, thp=read('/sys/kernel/mm/transparent_hugepage/enabled'),
                kernel=os.uname().release, host=os.uname().nodename)


def ratio(h, r):
    return round(h / r, 3) if r else None


def measure(out, perf, samples, cpu, only, wall=True, *, emit=None, acquire_arm=None, launcher=()):
    windows, interference = {}, {}

    def acquire(arm, repeat):
        start = time.time()
        result = repeat() if acquire_arm is None else acquire_arm(repeat)
        end = time.time()
        windows[arm] = (windows.get(arm, (start, end))[0], end)
        if acquire_arm is not None:
            result, busy = result
            interference.setdefault(arm, []).append(busy)
        return result

    def completed(record, **oracle):
        print(json.dumps(record), flush=True)
        if emit is not None:
            emit(record | oracle | {"smt_busy_percent": interference}, windows)
        windows.clear()
        interference.clear()
    pin = ['taskset', '-c', str(cpu)] if cpu is not None else []
    report = dict(environment=environment(), rows=[])
    rows = report['rows']
    for structure, (cases, full) in STRUCTURES.items():
        if only and structure not in only:
            continue
        for case in cases:
            arms = {arm: acquire(arm, lambda: gated(
                out, pin + child(out, arm, structure, case, GATED_N, 'gate'), perf,
                out / 'work' / f'{structure}-{case}-{arm}', counter_times=emit is not None, launcher=launcher)) for arm in ARMS}
            same = arms['hirsel']['result'] == arms['rust']['result']
            rows.append(dict(row=f'structures/{structure}/{case}/100k', metric='instructions:u',
                             hirsel=arms['hirsel']['instructions'], rust=arms['rust']['instructions'],
                             ratio=ratio(arms['hirsel']['instructions'], arms['rust']['instructions']),
                             counters={arm: {key: arms[arm][key] for key in ('counter_runtime_ns', 'counter_active_percent')}
                                       for arm in ARMS},
                             checksum_equal=same, gated=True))
            completed(rows[-1], n=GATED_N, results={arm: [sample['result']] for arm, sample in arms.items()},
                      pmu_times_ns={arm: sample.get('pmu_times_ns') for arm, sample in arms.items()},
                      regions={arm: [sample['regions']] for arm, sample in arms.items()})
            if not wall:
                continue
            walls = {arm: [] for arm in ARMS}
            results = {arm: [] for arm in ARMS}
            regions = {arm: [] for arm in ARMS}
            for _ in range(samples):
                for arm in ARMS:
                    sample = acquire(arm, lambda: gated(
                        out, pin + child(out, arm, structure, case, full, 'gate'), None, out / 'work', launcher=launcher))
                    walls[arm].append(sample['op_ns'])
                    results[arm].append(sample['result'])
                    regions[arm].append(sample['regions'])
            med = {arm: statistics.median(v) for arm, v in walls.items()}
            rows.append(dict(row=f'structures/{structure}/{case}/full', metric='op_wall_ns', n=full,
                             hirsel=med['hirsel'], rust=med['rust'], ratio=ratio(med['hirsel'], med['rust']),
                             samples=walls, checksum_equal=results['hirsel'][-1] == results['rust'][-1], gated=False))
            completed(rows[-1], results=results, regions=regions)
        lay = {arm: acquire(arm, lambda: layout(out, arm, structure, full, launcher=launcher)) for arm in ARMS}
        rows.append(dict(row=f'structures/{structure}/layout', metric='bytes_per_entry', n=full,
                         hirsel=round(lay['hirsel']['bytes_per_entry'], 3),
                         rust=round(lay['rust']['bytes_per_entry'], 3),
                         ratio=ratio(lay['hirsel']['bytes_per_entry'], lay['rust']['bytes_per_entry']),
                         detail=lay, gated=False))
        completed(rows[-1])
    (out / 'structures.json').write_text(json.dumps(report, indent=1) + '\n')
    print(f"\n{report['environment']}\n\n| row | metric | Hirsel | Rust | Hirsel/Rust |\n|---|---|---|---|---|")
    for r in rows:
        print(f"| {r['row']} | {r['metric']} | {r['hirsel']} | {r['rust']} | {r['ratio']} |")
    return 0 if all(r.get('checksum_equal', True) for r in rows) else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('mode', choices=['prepare', 'check', 'measure'])
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--artifacts', type=Path, help='measurement_artifacts.py JSON; built when absent')
    parser.add_argument('--perf', default='perf', help="perf command, e.g. 'sudo -n perf'")
    parser.add_argument('--samples', type=int, default=5)
    parser.add_argument('--cpu', type=int)
    parser.add_argument('--only', nargs='*', choices=list(STRUCTURES))
    parser.add_argument('--no-wall', action='store_true', help='instruction and layout rows only')
    args = parser.parse_args()
    out = args.out.resolve()
    if args.mode == 'prepare':
        prepare(out, args.artifacts)
        return 0
    if args.mode == 'check':
        return check(out)
    return measure(out, args.perf, args.samples, args.cpu, args.only, wall=not args.no_wall)


if __name__ == '__main__':
    sys.exit(main())
