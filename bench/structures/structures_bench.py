#!/usr/bin/env python3
"""Structures benchmarks: native Hirsel against matched safe Rust.

prepare  builds both programs into --out (Hirsel through the pinned release
         compiler and runtime of core/tools/measurement_artifacts.py, Rust with rustc).
check    runs every case at n = 1, 17 and 100000 and compares the Hirsel and Rust
         results (ops, checksum, verify). Radix also checks the upstream oracle.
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

# structure -> (cases, full size). Upstream demodin-eval sizes.
STRUCTURES = {
    'hashmap': (['get_hit', 'get_miss', 'insert', 'mixed', 'churn'], 2_000_000),
    'heap': (['hold', 'replace', 'push_random', 'pop_all', 'merge'], 3_000_000),
    'unionfind': (['find_deep', 'random_unions', 'percolation', 'kruskal_small', 'mixed_small'], 4_000_000),
    'btree': (['get_hit', 'insert_random', 'range_short', 'delete_random', 'mixed'], 4_000_000),
    'radix': (['insert', 'get_hit', 'get_miss', 'longest_prefix', 'prefix_count',
               'autocomplete', 'scan', 'remove', 'mixed', 'churn'], 1_500_000),
}
# READY/DONE regions one run of a case prints, at every n. Most cases time one
# op loop; these rebuild their structure between timed rounds (same round count
# in bench/structures/hirsel and bench/structures/rust).
MULTI_ROUND = {
    ('hashmap', 'insert'): 2,
    ('heap', 'push_random'): 8,
    ('unionfind', 'find_deep'): 7,
    ('unionfind', 'random_unions'): 4,
    ('unionfind', 'percolation'): 6,
    ('unionfind', 'kruskal_small'): 20,
    ('unionfind', 'mixed_small'): 10,
}
GATED_N = 100_000
CHECK_SIZES = (1, 17, GATED_N)
ARMS = {'hirsel': 'structures-hirsel', 'rust': 'structures-rust'}
FILL = 'fill'  # a regular file of gate bytes, for ungated runs

# Independent signatures from the upstream C driver and reference solution at
# ben-chmarks.com (radix driver.c and Gemini 4 Neon High radix.c), pinned by
# megaalive/demodin at 1a34790. Not produced by either benchmark arm.
RADIX_REFERENCE = {
    1: {
        'insert': [1, 1, 76032582398834394],
        'get_hit': [1, 14418851681570568579, 76032582398834394],
        'get_miss': [1, 0, 76032582398834394],
        'longest_prefix': [1, 0, 76032582398834394],
        'prefix_count': [4, 4, 76032582398834394],
        'autocomplete': [2, 10390959289431585542, 76032582398834394],
        'scan': [3208, 9340698020614477872, 76032582398834394],
        'remove': [1, 1, 5985327308338969626],
        'mixed': [1, 14418851681570568579, 76032582398834394],
        'churn': [3, 2, 14910938023029007362],
    },
    17: {
        'insert': [17, 17, 7329346469365642271],
        'get_hit': [17, 4169064871573169187, 7329346469365642271],
        'get_miss': [17, 0, 7329346469365642271],
        'longest_prefix': [17, 9308723461173071965, 7329346469365642271],
        'prefix_count': [68, 180, 7329346469365642271],
        'autocomplete': [34, 16030362235521418692, 7329346469365642271],
        'scan': [3208, 16588773088355410616, 7329346469365642271],
        'remove': [17, 17, 5151250407309810481],
        'mixed': [17, 5156183757712285938, 15513728681147075883],
        'churn': [51, 23, 740845745266609663],
    },
    GATED_N: {
        'insert': [100000, 100000, 12670050483417303683],
        'get_hit': [100000, 4057378937163598591, 12670050483417303683],
        'get_miss': [100000, 0, 12670050483417303683],
        'longest_prefix': [100000, 2929093192721637913, 12670050483417303683],
        'prefix_count': [400000, 4546877336, 12670050483417303683],
        'autocomplete': [200000, 17372063832420835606, 12670050483417303683],
        'scan': [3208, 17396223801755697048, 12670050483417303683],
        'remove': [100000, 100000, 7963116375549884192],
        'mixed': [100000, 15925799273339458440, 3539680469360790853],
        'churn': [300000, 150470, 14144811049347855998],
    },
}


def regions(structure, case):
    return MULTI_ROUND.get((structure, case), 1)


def require_regions(structure, case, counts):
    """Refuse any run in `counts` whose READY/DONE region count is not the case's own."""
    expected = regions(structure, case)
    if any(count != expected for count in counts):
        raise ValueError(f'{structure}/{case} times {expected} READY/DONE region(s) per run, observed {list(counts)}')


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


def check(out, only=None):
    bad = 0
    for structure, (cases, _) in STRUCTURES.items():
        if only and structure not in only:
            continue
        for case in cases:
            for n in CHECK_SIZES:
                stdout = {arm: run(child(out, arm, structure, case, n, FILL), cwd=out,
                                   capture_output=True, text=True).stdout for arm in ARMS}
                got = {arm: last(text, 'RESULT') for arm, text in stdout.items()}
                expected = RADIX_REFERENCE[n][case] if structure == 'radix' else got['rust']
                same = all(result == expected for result in got.values())
                try:
                    require_regions(structure, case, [text.count('READY\n') for text in stdout.values()])
                except ValueError as error:
                    same, got = False, f'{got} ({error})'
                bad += not same
                print(('ok   ' if same else 'DIFF ') + f'{structure} {case} {n}'
                      + ('' if same else f' expected={expected} actual={got}'), flush=True)
    print(f'structures check: {bad} mismatches')
    return 1 if bad else 0


def counter(control, ack, action):
    os.write(control, (action + '\n').encode())
    if not select.select([ack], [], [], 30)[0] or not os.read(ack, 4096).startswith(b'ack'):
        raise RuntimeError('perf control did not acknowledge ' + action)


def gated(out, argv, perf, work, *, counter_times=False, count_cycles=False, launcher=()):
    """Run one child through its READY/DONE regions; counters only inside them."""
    work.mkdir(parents=True, exist_ok=True)
    fifos = [out / 'gate', work / 'control', work / 'ack']
    for path in fifos if perf else fifos[:1]:
        path.unlink(missing_ok=True)
        os.mkfifo(path)
    gate = os.open(out / 'gate', os.O_RDWR)
    controls = [os.open(p, os.O_RDWR | os.O_NONBLOCK) for p in fifos[1:]] if perf else []
    csv = work / 'perf.csv'
    events = 'instructions:u,cycles:u' if count_cycles else 'instructions:u'
    # -v adds each event's raw value, time enabled and time running, which pmu_times_ns reads.
    verbose = ['-v'] if counter_times else []
    prefix = [*shlex.split(perf), 'stat', *verbose, '--no-big-num', '-x,', '-e', events, '-D', '-1',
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
        counts = [line.split(',') for line in perf_lines if line[:1].isdigit()]
        value, _, _, running, active = counts[0][:5]
        row.update(instructions=int(value), counter_runtime_ns=int(running), counter_active_percent=float(active))
        if count_cycles:
            cycles, _, _, cycle_ns, cycle_active = counts[1][:5]
            if int(cycle_ns) <= 0 or float(cycle_active) != 100 or int(running) <= 0 or float(active) != 100:
                raise RuntimeError('Structures PMU counters were not fully active')
            row['cycles'] = int(cycles)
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


def arm_order(case_index, repeat_index):
    arms = tuple(ARMS)
    return arms if (case_index + repeat_index) % 2 == 0 else arms[::-1]


def measure(out, perf, samples, cpu, only, wall=True, *, emit=None, acquire_arm=None, launcher=(),
            count_cycles=False):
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
        record.update(oracle)
        print(json.dumps(record), flush=True)
        if emit is not None:
            emit(record | {"smt_busy_percent": interference}, windows)
        windows.clear()
        interference.clear()
    pin = ['taskset', '-c', str(cpu)] if cpu is not None else []
    report = dict(environment=environment(), rows=[])
    rows = report['rows']
    case_index = 0
    for structure, (cases, full) in STRUCTURES.items():
        if only and structure not in only:
            continue
        for case in cases:
            current_case = case_index
            case_index += 1
            arms = {arm: acquire(arm, lambda: gated(
                out, pin + child(out, arm, structure, case, GATED_N, 'gate'), perf,
                out / 'work' / f'{structure}-{case}-{arm}', counter_times=emit is not None,
                count_cycles=count_cycles, launcher=launcher)) for arm in ARMS}
            expected = RADIX_REFERENCE[GATED_N][case] if structure == 'radix' else arms['rust']['result']
            same = all(sample['result'] == expected for sample in arms.values())
            rows.append(dict(row=f'structures/{structure}/{case}/100k', metric='instructions:u',
                             hirsel=arms['hirsel']['instructions'], rust=arms['rust']['instructions'],
                             ratio=ratio(arms['hirsel']['instructions'], arms['rust']['instructions']),
                             counters={arm: {key: arms[arm][key] for key in ('counter_runtime_ns', 'counter_active_percent')}
                                       for arm in ARMS},
                             checksum_equal=same, gated=True))
            if count_cycles:
                h_cycles, r_cycles = (arms[arm]['cycles'] for arm in ARMS)
                rows[-1]['cycles'] = dict(hirsel=h_cycles, rust=r_cycles, ratio=ratio(h_cycles, r_cycles))
            completed(rows[-1], n=GATED_N, results={arm: [sample['result']] for arm, sample in arms.items()},
                      pmu_times_ns={arm: sample.get('pmu_times_ns') for arm, sample in arms.items()},
                      regions={arm: [sample['regions']] for arm, sample in arms.items()})
            if not wall:
                continue
            walls = {arm: [] for arm in ARMS}
            results = {arm: [] for arm in ARMS}
            regions = {arm: [] for arm in ARMS}
            order = []
            for repeat in range(samples):
                pair = arm_order(current_case, repeat)
                order.append(list(pair))
                for arm in pair:
                    sample = acquire(arm, lambda: gated(
                        out, pin + child(out, arm, structure, case, full, 'gate'), None, out / 'work', launcher=launcher))
                    walls[arm].append(sample['op_ns'])
                    results[arm].append(sample['result'])
                    regions[arm].append(sample['regions'])
            med = {arm: statistics.median(v) for arm, v in walls.items()}
            same = all(value == results['rust'][0] for arm in ARMS for value in results[arm])
            rows.append(dict(row=f'structures/{structure}/{case}/full', metric='op_wall_ns', n=full,
                             hirsel=med['hirsel'], rust=med['rust'], ratio=ratio(med['hirsel'], med['rust']),
                             samples=walls, order=order, checksum_equal=same, gated=False))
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
    parser.add_argument('--cycles', action='store_true', help='also record cycles:u in the gated rows')
    args = parser.parse_args()
    out = args.out.resolve()
    if args.mode == 'prepare':
        prepare(out, args.artifacts)
        return 0
    if args.mode == 'check':
        return check(out, args.only)
    return measure(out, args.perf, args.samples, args.cpu, args.only, wall=not args.no_wall,
                   count_cycles=args.cycles)


if __name__ == '__main__':
    sys.exit(main())
