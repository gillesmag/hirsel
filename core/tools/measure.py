#!/usr/bin/env python3
"""One serial Rust sample per workload/layout/profile/operation/cache configuration."""
import argparse
import csv
import contextlib
import fcntl
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parent
TOOLCHAIN = '1.99.0'
TARGET = 'x86_64-unknown-linux-gnu'


def counted_events(events, cpus=None):
    """The perf event list to count on these CPUs, reported under the names given.

    A hybrid Intel kernel reports one event per PMU under different names.
    When the CPUs share a PMU, open the event there under the requested name."""
    cpus = os.sched_getaffinity(0) if cpus is None else set(cpus)
    for pmu in ('cpu_core', 'cpu_atom'):
        mask = Path(f'/sys/bus/event_source/devices/{pmu}/cpus')
        if not mask.is_file():
            continue
        available = set()
        for part in mask.read_text().strip().split(','):
            first, _, last = part.partition('-')
            available.update(range(int(first), int(last or first) + 1))
        if cpus <= available:
            def named(match):
                event, _, modifier = match[0].partition(':')
                return f'{pmu}/{event},name={match[0]}/{modifier}'

            return re.sub(r'(?<![\w/=-])(?:instructions|cycles|cache-misses|dTLB-load-misses)(?::[uk])?(?![\w/-])',
                          named, events)
    return events


def parse_json(data, source):
    try:
        return json.loads(data)
    except (json.JSONDecodeError, UnicodeDecodeError) as error:
        raise ValueError(f'{source}: {error} (first bytes: {data[:160]!r})') from error


def read_json(path):
    return parse_json(path.read_bytes(), path)


def source_lines(path):
    """Rust physical lines with code, excluding blank and comment-only lines.

    Strings, raw strings and character literals remain code. Block comments nest.
    Lifetimes are ordinary tokens. No macro expansion or generated code is counted.
    """
    s = path.read_text()
    code, block, quote, raw, escape = [], 0, None, None, False
    line_has_code, i = False, 0
    while i < len(s):
        c = s[i]
        if c == '\n':
            code.append(line_has_code)
            line_has_code = quote is not None or raw is not None
            i += 1
            continue
        if block:
            if s.startswith('/*', i):
                block += 1
                i += 2
            elif s.startswith('*/', i):
                block -= 1
                i += 2
            else:
                i += 1
            continue
        if raw is not None:
            if s.startswith('"' + raw, i):
                i += 1 + len(raw)
                raw = None
            else:
                i += 1
            continue
        if quote:
            if escape:
                escape = False
            elif c == '\\':
                escape = True
            elif c == quote:
                quote = None
            i += 1
            continue
        if s.startswith('//', i):
            end = s.find('\n', i)
            i = len(s) if end < 0 else end
        elif s.startswith('/*', i):
            block = 1
            i += 2
        else:
            if not c.isspace():
                line_has_code = True
            match = re.match(r'(?:br|cr|r)(#*)"', s[i:])
            if match:
                raw = match[1]
                i += len(match[0])
                continue
            if c == '"':
                quote = c
            elif c == "'" and re.match(r"'(?:\\(?:u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|.)|[^'\\\n])'", s[i:]):
                quote = c
            i += 1
    if line_has_code:
        code.append(True)
    return sum(code)


def sources(name, layout):
    base = ROOT/'twins'
    if layout == 'matched':
        modules = {'json': ['matched_json.rs', 'matched_float.rs', 'matched_sort.rs'],
                   'pipeline': ['matched_sort.rs']}
        return [base/name/'matched.rs', base/'matched_support.rs', base/'matched_storage.rs',
                *([base/'matched_map.rs'] if name in ['lru', 'request-scratch'] else []),
                *(base/name/module for module in modules.get(name, []))]
    return [base/name/(layout+'.rs'), base/name/'program.rs', base/'support.rs']


def sample(command, directory, compiler_only=False, env=None, *, cycles=False, cwd=None, pmu_times=False,
           smt_siblings=None, stdin=None, unshielded=False):
    directory.mkdir()
    perf = directory/'perf.csv'
    stats = directory/'time.txt'
    # Compiler-cost mode pins ASLR before perf starts the compiler. perf's FIFO
    # acknowledgment stops counting before diagnostic time-metrics formatting.
    env = os.environ | (env or {})
    control = directory / 'perf-control'
    instructions_event, cycles_event = ('instructions:u', 'cycles:u') if smt_siblings is None else ('instructions', 'cycles')
    activity = directory / 'smt.json'
    if compiler_only:
        os.mkfifo(control)
        os.mkfifo(control.with_suffix('.ack'))
        env['PERF_CTL_FIFO'] = str(control)
        pin = [] if unshielded else ['taskset', '-c', '16', 'setarch', os.uname().machine, '-R']
        verbose = ['-vv'] if pmu_times else []
        launch = [str(REPO/'tools/capped'), '--stats', str(stats), *pin,
                  'perf', 'stat', *verbose, '-x', ';',
                  '-e', counted_events('instructions:u,duration_time', None if unshielded else {16}),
                  '-o', str(perf),
                  '--control', f'fifo:{control},{control.with_suffix(".ack")}',
                  '--', *map(str, command)]
    else:
        # Other benchmarks retain their existing measurement contract.
        events = f'{{{instructions_event},{cycles_event}}}' if cycles else instructions_event
        verbose = ['-vv'] if pmu_times else []
        launch = [str(REPO/'tools/capped')]
        if smt_siblings is not None:
            launch.extend([sys.executable, str(ROOT/'tools/bench_cpus.py'), str(activity), ','.join(map(str, smt_siblings))])
        launch.extend(['perf', 'stat', *verbose, '-x', ';', '-e', counted_events(events + ',duration_time'),
                       '-o', str(perf), '--', '/usr/bin/time', '-f', '%e\t%M',
                       '-o', str(stats), *map(str, command)])
    started = time.monotonic()
    with contextlib.ExitStack() as stack:
        input_file = stack.enter_context(Path(stdin).open('rb')) if stdin is not None else None
        if compiler_only and not unshielded:
            lock = stack.enter_context(open('/tmp/hirsel-langarena-measure.lock', 'a'))
            fcntl.flock(lock, fcntl.LOCK_EX)
        with (directory/'stdout').open('wb') as out, (directory/'stderr').open('wb') as err:
            result = subprocess.run(launch, stdin=input_file, stdout=out, stderr=err, env=env, cwd=cwd)
    if compiler_only:
        control.unlink()
        control.with_suffix('.ack').unlink()
    elapsed = time.monotonic()-started
    instructions, seconds, rss = '', '', ''
    status = 'ok' if result.returncode == 0 else f'exit:{result.returncode}'
    if compiler_only and stats.exists():
        usage = read_json(stats)
        seconds, rss = str(usage['seconds']), usage['max_rss_kib']
    elif stats.exists():
        fields = stats.read_text().strip().splitlines()[-1].split('\t')
        if len(fields) == 2:
            seconds, rss = fields
    cycle_count = None
    active_percent = {}
    counter_times = {}
    if perf.exists():
        for line in perf.read_text().splitlines():
            # Verbose perf emits the raw value, time enabled and time running.
            # The CSV percentage is rounded and can display 100 for a multiplexed event.
            if pmu_times and (raw := re.fullmatch(
                rf'({instructions_event}|{cycles_event}): (?:-?\d+: )?\d+ (\d+) (\d+)', line
            )):
                event, enabled, running = raw.groups()
                counter_times.setdefault(event, []).append([int(enabled), int(running)])
            fields = line.split(';')
            if not compiler_only and len(fields) > 2 and fields[2] == 'duration_time' and fields[0].strip().isdigit():
                seconds = f'{int(fields[0])/1e9:.9f}'
            if len(fields) > 4 and fields[2] in (instructions_event, cycles_event):
                try:
                    active_percent[fields[2]] = float(fields[4])
                except ValueError:
                    pass
            if len(fields) > 2 and fields[2] == instructions_event:
                if fields[0].strip().isdigit():
                    instructions = int(fields[0])
                else:
                    status = 'missing-counter' if status == 'ok' else status
            if len(fields) > 2 and fields[2] == cycles_event and fields[0].strip().isdigit():
                cycle_count = int(fields[0])
    if not instructions or (cycles and not cycle_count):
        status = 'missing-counter' if status == 'ok' else status
    stderr = (directory/'stderr').read_text()
    if compiler_only and status == 'ok' and 'Events disabled' not in stderr:
        status = 'missing-counter-stop'
    if 'kernel killed' in stderr or result.returncode in (137, -9):
        status = 'memory-censored'
    peak = re.search(r'capped: peak (\d+) MiB of', stderr)
    counters = {'cycles': cycle_count} if cycles else {}
    if smt_siblings is not None and activity.is_file():
        counters['smt_busy_percent'] = {int(cpu): busy for cpu, busy in read_json(activity).items()}
    if pmu_times:
        counters['pmu_times_ns'] = counter_times
    return dict(status=status, instructions=instructions, pmu_active_percent=active_percent, seconds=seconds, max_rss_kib=rss, tree_peak_mib=peak[1] if peak else '', wrapper_seconds=f'{elapsed:.6f}', directory=str(directory), **counters)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True, help='new evidence directory outside the repo')
    parser.add_argument('--table', type=Path, default=ROOT/'BASELINE.tsv')
    parser.add_argument('--only', nargs='+')
    args = parser.parse_args()
    out = args.out.resolve()
    if out.exists():
        parser.error('--out must be new; never overwrite an earlier sample')
    if out.is_relative_to(REPO):
        parser.error('evidence goes outside the repository')
    # The serial instruction baseline uses one permitted CPU. Rust worker/link children inherit it.
    if 16 not in os.sched_getaffinity(0):
        parser.error('this baseline requires host CPU 16')
    os.sched_setaffinity(0, {16})
    os.environ['HIRSEL_MEMORY_LIMIT'] = '2G'
    os.environ['HIRSEL_JOBS'] = '1'
    out.mkdir(parents=True)
    rustc = subprocess.check_output(['rustup', 'which', '--toolchain', TOOLCHAIN, 'rustc'], text=True).strip()
    identity = subprocess.check_output([rustc, '-vV'], text=True)
    metadata = dict(toolchain=identity, target=TARGET, cpu=16, uname=dict(system=os.uname().sysname, release=os.uname().release, machine=os.uname().machine), measured_base=subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=REPO, text=True).strip(), source_state='working tree; final source committed with table', flags=['edition=2024', 'target-cpu=x86-64', 'overflow-checks=on', 'codegen-units=1', 'incremental=off'], sample_policy='one per configuration; no timeout; no system page-cache flush', cpu_model=subprocess.check_output(['lscpu'], text=True))
    (out/'environment.json').write_text(json.dumps(metadata, indent=2)+'\n')
    rows = []
    for name in sorted(p.name for p in (ROOT/'twins').iterdir() if (p/'Cargo.toml').exists()):
        if args.only and name not in args.only:
            continue
        for layout in ('idiomatic', 'matched'):
            line_count = sum(source_lines(p) for p in sources(name, layout))
            for profile, opt in [('dev', '0'), ('release', '3')]:
                binaries = {}
                for operation in ('check', 'build', 'run'):
                    for cache in ('cold', 'warm'):
                        tag = f'{name}-{layout}-{profile}-{operation}-{cache}'
                        directory = out/tag
                        if operation == 'run':
                            fixture = ROOT/'corpus/m1'/name
                            command = [binaries.get('warm', binaries.get('cold', '')), fixture/'inputs/normal.txt', 'normal']
                        else:
                            artifact = out/(tag+'.artifact')
                            command = [rustc, str(sources(name, layout)[0]), '--crate-name', 'm1_'+name.replace('-', '_'), '--edition=2024', '--target', TARGET, '-C', 'target-cpu=x86-64', '-C', 'overflow-checks=on', '-C', 'codegen-units=1', '-C', f'opt-level={opt}', '-C', 'debug-assertions='+('yes' if profile == 'dev' else 'no'), '-C', 'debuginfo=0', '--emit='+('metadata' if operation == 'check' else 'link'), '-o', str(artifact)]
                        if operation == 'run' and not command[0]:
                            record = dict(status='missing-build', instructions='', seconds='', max_rss_kib='', tree_peak_mib='', wrapper_seconds='')
                        else:
                            record = sample(command, directory)
                        if operation == 'build' and record['status'] == 'ok':
                            binaries[cache] = artifact
                        if operation == 'run' and record['status'] == 'ok':
                            if (directory/'stdout').read_bytes() != (fixture/'EXPECTED/normal.stdout').read_bytes():
                                record['status'] = 'wrong-output'
                        row = dict(workload=name, layout=layout, profile=profile, operation=operation, cache=cache, lines=line_count, input_bytes=(ROOT/'corpus/m1'/name/'inputs/normal.txt').stat().st_size, **{k:v for k,v in record.items() if k != 'directory'})
                        row['instructions_per_line'] = f'{row["instructions"]/line_count:.3f}' if row['instructions'] and operation != 'run' else ''
                        rows.append(row)
                        print(f'{tag}: {row["status"]}, {row["instructions"]} instructions, {row["seconds"]} s', flush=True)
                        with args.table.open('w') as stream:
                            writer = csv.DictWriter(stream, fieldnames=[k for k in rows[0] if k != 'wrapper_seconds']+['wrapper_seconds'], delimiter='\t', lineterminator='\n')
                            writer.writeheader()
                            writer.writerows(rows)
                for artifact in out.glob(f'{name}-{layout}-{profile}-*.artifact'):
                    artifact.unlink()
    (ROOT/'BASELINE-ENVIRONMENT.json').write_text(json.dumps(metadata, indent=2)+'\n')
    print(f'{len(rows)} configurations, {sum(r["status"] == "ok" for r in rows)} complete')
    return int(any(r['status'] != 'ok' for r in rows))


if __name__ == '__main__':
    sys.exit(main())
