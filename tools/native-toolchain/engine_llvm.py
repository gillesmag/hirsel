#!/usr/bin/env python3
"""Optimised builds through a given libLLVM.so.23.1: the engine library's training run and its guard.

    engine_llvm.py train LIBDIR OUT --artifacts JSON
        one optimised build of each training program through LIBDIR's library, so an
        IR-instrumented library writes its profile (build-libllvm's train stage)
    engine_llvm.py guard STOCK CANDIDATE OUT --artifacts JSON [--previous-warm RATIO] [--resident-limit]
        every training and held-out program through both libraries; passes only if each
        program's .text is byte-identical across them and the candidate's warm build cost
        geomean stays within or below the measured noise bands around stock (1.0) and,
        if supplied, RATIO (the previous pin's llvm-23.lock engine_llvm_guard record)

JSON is a core/tools/measurement_artifacts.py identity: the compiler and runtime archive
every build uses. Training programs: the LangArena suite, every M1 program and the
documents layout family. Held-out programs, which the profile never sees: the graph and
json layout families and the M2b table and dispatch_cross_package workloads.

Each guard program has its own XDG cache and four builds 3 s apart, each with a fresh
store. Cold is build 1, which also compiles core and std into the cache. Warm is build 3:
core and std cached, which is an installed compiler's ordinary build. Build 4 repeats
that measurement to estimate noise. Each sample counts process-tree instructions:u on
one CPU. Set HIRSEL_MEASURE_CPU to a CPU in the process's affinity mask before running
this tool.
With --resident-limit, run in a 2 GiB cgroup v2 with swap disabled and GNU time installed.
The cgroup bounds resident memory while Hirsel's data limit leaves room for untouched
virtual reservations. Each counted build records its peak RSS in KiB.

Each library is loaded through a shadow build tree. The compiler is six directories
deep, beside an llvm-files view whose engine/ holds the given library and whose lib/
is the pinned tree's. This diagnostic run supplies the engine's expected build ID.
"""
import argparse
import hashlib
import importlib.util
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / 'core/tools'), str(ROOT / 'core/langarena/layout'), str(ROOT / 'tools/toolchain-dist')]
import langarena  # noqa: E402
import m1  # noqa: E402
import m2b  # noqa: E402
import product  # noqa: E402
import service_build  # noqa: E402

# core/langarena/run.py by path: service_build imports the layout directory's own run module.
_spec = importlib.util.spec_from_file_location('arena_run', ROOT / 'core/langarena/run.py')
arena_run = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(arena_run)

HOSTS = product.load()['hosts']
TARGET = product.host_target(HOSTS)
ENGINE = product.llvm_engine(HOSTS[TARGET])
TREE = Path('tools/buck2/toolchains/llvm-files')
PIN = ROOT / 'tools/buck2/toolchains/llvm-files/lib'
CC = ROOT / 'tools/buck2/toolchains/llvm-files/bin/hirsel-clang'


def arena(out):
    """Write LangArena's suite inputs and return its build arguments."""
    host = out / 'arena-host'
    host.mkdir()
    shutil.copyfile(ROOT / 'core/langarena/rust/run.js', host / 'config.json')
    spec = langarena.inputs(ROOT, 'suite')
    suite = out / 'suite.hirsel'
    suite.write_text(arena_run.suite_source())
    spec['packages'][-1]['sources'] = [s for s in spec['packages'][-1]['sources'] if len(s['modules']) == 1]
    spec['packages'][-1]['sources'].append({'file': str(suite), 'modules': ['suite'], 'signatures': False})
    (out / 'arena.json').write_text(json.dumps(spec))
    return ['--inputs', str(out / 'arena.json'), '--entry', 'langarena@1/suite/main', '--dir', str(host),
            '--grant', 'Stdout', '--grant', 'Tasks', '--set', 'build.root_limit=1073741824']


def training(out):
    """(tag, build arguments) for each training program; inputs are written under OUT."""
    return [('arena', arena(out)), *m1_programs(out), layout(out, 'documents')]


def m1_programs(out):
    """(tag, build arguments) for every M1 program; inputs are written under OUT."""
    jobs = []
    manifest = m1.load_manifest(ROOT / 'core/programs/m1/manifest.json')
    for e in manifest['entries']:
        tag = f"{e['workload']}-{e['variant']}"
        file = out / f'{tag}.json'
        file.write_text(json.dumps(m1.inputs_for(manifest, e, ROOT)))
        # Match the former 64 MiB default, now explicit in m1.py as well.
        jobs.append((tag, ['--inputs', str(file), '--entry', f"{e['package']['name']}@1/{e['module']}/{e['function']}",
                           '--set', f'build.root_limit={64 << 20}', *m1.grant_args(e)]))
    return jobs


def layout(out, group):
    """A layout family as service_build.py builds it, against the core image."""
    folder = out / f'layout-{group}'
    folder.mkdir()
    _, _, file, _, _, _ = service_build.source_sets(argparse.Namespace(out=folder), group)
    extra = ['--dir', str(ROOT / 'core/langarena/layout/inputs')] if group == 'json' else []
    # Match service_build.py's former 64 MiB default.
    return (f'layout-{group}', ['--inputs', str(file), '--entry', f'layout@1/{group}/build_family',
                               '--set', f'build.root_limit={64 << 20}', '--grant', 'Stdout', *extra])


def held_out(out):
    jobs = [layout(out, 'graph'), layout(out, 'json')]
    manifest = json.loads((ROOT / 'core/programs/m2b/manifest.json').read_text())
    for workload in ['table', 'dispatch_cross_package']:
        folder = out / f'm2b-{workload}'
        folder.mkdir()
        entry, selected = m2b.inputs(ROOT, manifest, workload)
        main = next(Path(s['file']) for p in selected['packages'] if p['package'] == entry['package']
                    for s in p['sources'] if entry['module'] in s['modules'])
        cases = ROOT / 'core/corpus/m2b' / workload / 'cases.json'
        names = [c['name'] for c in json.loads(cases.read_text())] if cases.exists() else []
        probe = folder / 'probe.hirsel'
        probe.write_text(m2b.probe_source(main.read_text(), entry['package']['name'], names))
        selected['packages'].append({'package': {'name': m2b.PROBE, 'version': '1'},
                                     'dependencies': [{'name': 'core', 'version': '1'}, {'name': 'std', 'version': '1'}, entry['package']],
                                     'sources': [{'file': str(probe), 'modules': ['main'], 'signatures': False}]})
        file = folder / 'inputs.json'
        file.write_text(json.dumps(selected))
        grants = [x for g in entry.get('grants', []) for x in ('--grant', g)]
        # Match the former 64 MiB default, now explicit in m2b.py as well.
        jobs.append((f'm2b-{workload}', ['--inputs', str(file), '--entry', f'{m2b.PROBE}@1/main/main',
                                        '--set', f'build.root_limit={64 << 20}', '--grant', 'Stdout', *grants]))
    return jobs


def compiler_tree(compiler):
    # A Kiln cross build and a native release use different build-tree RPATHs.
    dynamic = subprocess.check_output(['readelf', '-dW', compiler], text=True)
    for tree in (TREE, TREE.with_name('llvm-files-' + TARGET)):
        if f'$ORIGIN/../../../../../../{tree}/{ENGINE.parent}:' in dynamic:
            return tree
    raise ValueError(f'{compiler} has no build-tree LLVM RPATH for {TARGET}')


def shadow(library, compiler, out):
    """A compiler copy whose build-tree engine is LIBRARY's libLLVM.so.23.1."""
    tree = out / compiler_tree(compiler)
    (tree / ENGINE.parent).mkdir(parents=True)
    shutil.copyfile(library / ENGINE.name, tree / ENGINE)
    (tree / 'lib').symlink_to(PIN.resolve())
    copy = out / 'a/b/c/d/e/f/hirsel'
    copy.parent.mkdir(parents=True)
    shutil.copy2(compiler, copy)
    return copy


def shadow_engine(compiler):
    return compiler.parents[6] / compiler_tree(compiler) / ENGINE


def shadow_environment(compiler):
    notes = subprocess.check_output(['readelf', '-n', shadow_engine(compiler)], text=True)
    [build_id] = [line.split()[-1] for line in notes.splitlines() if 'Build ID:' in line]
    return dict(os.environ, LD_LIBRARY_PATH=str(PIN), HIRSEL_LLVM_EXPERIMENT_BUILD_ID=build_id)


def build(compiler, runtime, args, out, xdg, *, cpu=None, memory_limit='2G', capture_rss=False):
    out.mkdir(parents=True)
    env = shadow_environment(compiler) | dict(HIRSEL_MEMORY_LIMIT=memory_limit, HIRSEL_JOBS='1',
                            XDG_CACHE_HOME=str(xdg / 'cache'), XDG_STATE_HOME=str(xdg / 'state'),
                            XDG_DATA_HOME=str(xdg / 'data'))
    pre = ['taskset', '-c', str(cpu), 'perf', 'stat', '-x', ';', '-e', 'instructions:u',
           '-o', str(out / 'perf'), '--'] if cpu is not None else []
    executable = out / 'exe'
    command = pre + [str(compiler), 'build', *args, '--backend', 'llvm', '--release', '--runtime', str(runtime),
                     '--cc', str(CC), '--store', str(out / 'store'), '--json', '-o', str(executable)]
    rss = out / 'rss-kib'
    if capture_rss:
        command = ['/usr/bin/time', '-q', '-f', '%M', '-o', str(rss), '--', *command]
    result = subprocess.run(command, capture_output=True, env=env, cwd=ROOT)
    if result.returncode or not executable.is_file():
        peak = f' (peak RSS {rss.read_text().strip()} KiB)' if rss.is_file() else ''
        raise SystemExit(f'engine_llvm: {out.name} failed to build{peak}:\n{result.stdout[-1500:]!r}\n{result.stderr[-1500:]!r}')
    if cpu is None:
        return None
    subprocess.run(['objcopy', '--dump-section', f".text={out / 'text'}", str(executable)], check=True)
    instructions = next(int(line.split(';')[0]) for line in (out / 'perf').read_text().splitlines() if 'instructions:u' in line)
    measured = dict(build=instructions, text=hashlib.sha256((out / 'text').read_bytes()).hexdigest())
    if capture_rss:
        measured['rss_kib'] = int(rss.read_text())
    return measured


def measure(compiler, runtime, jobs, out, resident_limit, cpu):
    results = {}
    memory_limit = '8G' if resident_limit else '2G'
    for tag, args in jobs:
        xdg = out / 'xdg' / tag
        cold = build(compiler, runtime, args, out / f'{tag}.1', xdg,
                     cpu=cpu, memory_limit=memory_limit, capture_rss=resident_limit)
        time.sleep(3)
        build(compiler, runtime, args, out / f'{tag}.2', xdg, memory_limit=memory_limit)
        time.sleep(3)
        warm = build(compiler, runtime, args, out / f'{tag}.3', xdg,
                     cpu=cpu, memory_limit=memory_limit, capture_rss=resident_limit)
        time.sleep(3)
        repeat = build(compiler, runtime, args, out / f'{tag}.4', xdg,
                       cpu=cpu, memory_limit=memory_limit, capture_rss=resident_limit)
        results[tag] = dict(warm=warm['build'], cold=cold['build'], text=warm['text'], warm_repeat=repeat['build'])
        if resident_limit:
            results[tag].update(cold_rss_kib=cold['rss_kib'], warm_rss_kib=warm['rss_kib'],
                                warm_repeat_rss_kib=repeat['rss_kib'])
        print(tag, results[tag], flush=True)
    return results


def geomean(xs):
    return math.exp(sum(map(math.log, xs)) / len(xs))


def warm_spread(programs):
    pairs = [(p['warm'], p['warm_repeat']) for p in programs.values()]
    return geomean([max(pair) / min(pair) for pair in pairs])


def warm_comparison(ratio, baseline, spread):
    lower, upper = baseline / spread, baseline * spread
    verdict = 'inconclusive'
    if ratio < lower:
        verdict = 'better'
    elif ratio > upper:
        verdict = 'worse'
    return dict(baseline=baseline, lower=lower, upper=upper, verdict=verdict)


def report_guard(sides, out, previous_warm):
    stock, candidate = sides['stock'], sides['candidate']
    report = dict(programs=sides, differing=[t for t in stock if stock[t]['text'] != candidate[t]['text']],
                  warm=geomean([candidate[t]['warm'] / stock[t]['warm'] for t in stock]),
                  cold=geomean([candidate[t]['cold'] / stock[t]['cold'] for t in stock]))
    failures = [f'.text differs on {t}' for t in report['differing']]
    # The warm ratio can move by both spreads if the two libraries vary in opposite directions.
    spread = warm_spread(stock) * warm_spread(candidate)
    comparisons = {'stock': warm_comparison(report['warm'], 1.0, spread)}
    if previous_warm is not None:
        comparisons['previous pin'] = warm_comparison(report['warm'], previous_warm, spread)
    report['warm_comparisons'] = comparisons
    (out / 'guard.json').write_text(json.dumps(report, indent=1))
    print(f"engine_llvm guard: warm {report['warm']:.10f}, cold {report['cold']:.3f}, "
          f"{len(stock) - len(report['differing'])}/{len(stock)} .text identical")
    for name, comparison in comparisons.items():
        verdict = comparison['verdict']
        band = f"[{comparison['lower']:.10f}, {comparison['upper']:.10f}]"
        print(f'engine_llvm guard: warm vs {name}: {verdict} (band {band})', flush=True)
        if verdict == 'worse':
            failures.append(f"warm build cost geomean {report['warm']:.10f} exceeds the {name} band {band}")
    for failure in failures:
        print('engine_llvm guard: FAIL', failure, file=sys.stderr)
    return 1 if failures else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest='command', required=True)
    t = sub.add_parser('train')
    t.add_argument('library', type=Path)
    t.add_argument('out', type=Path)
    g = sub.add_parser('guard')
    g.add_argument('stock', type=Path)
    g.add_argument('candidate', type=Path)
    g.add_argument('out', type=Path)
    g.add_argument('--previous-warm', type=float)
    g.add_argument('--resident-limit', action='store_true', help='require a 2 GiB memory cgroup with no swap')
    for p in (t, g):
        p.add_argument('--artifacts', type=Path, required=True)
    args = parser.parse_args()
    value = os.environ.get('HIRSEL_MEASURE_CPU', '')
    try:
        cpu = int(value, 10)
    except ValueError:
        parser.error('set HIRSEL_MEASURE_CPU to a CPU in the process affinity mask')
    if cpu not in os.sched_getaffinity(0):
        parser.error(f'HIRSEL_MEASURE_CPU={value!r} is outside the process affinity mask')
    if args.command == 'guard' and args.resident_limit:
        (group,) = (line[3:] for line in Path('/proc/self/cgroup').read_text().splitlines() if line.startswith('0::'))
        cgroup = Path('/sys/fs/cgroup') / group.lstrip('/')
        if ((cgroup / 'memory.max').read_text().strip(), (cgroup / 'memory.swap.max').read_text().strip()) != ('2147483648', '0'):
            parser.error('--resident-limit requires a 2 GiB memory cgroup with no swap')
    identity = json.loads(args.artifacts.read_text())
    compiler, runtime = Path(identity['compiler']), Path(identity['runtime'])
    shutil.rmtree(args.out, ignore_errors=True)
    args.out.mkdir(parents=True)
    inputs = args.out / 'inputs'
    inputs.mkdir()
    if args.command == 'train':
        exe = shadow(args.library, compiler, args.out / 'shadow')
        memory_limit = os.environ.get('HIRSEL_MEMORY_LIMIT', '8G')
        for tag, build_args in training(inputs):
            build(exe, runtime, build_args, args.out / tag, args.out / 'xdg', memory_limit=memory_limit)
        return 0
    jobs = training(inputs) + held_out(inputs)
    sides = {}
    for side, library in (('stock', args.stock), ('candidate', args.candidate)):
        exe = shadow(library, compiler, args.out / side / 'shadow')
        sides[side] = measure(exe, runtime, jobs, args.out / side, args.resident_limit, cpu)
    return report_guard(sides, args.out, args.previous_warm)


if __name__ == '__main__':
    sys.exit(main())
