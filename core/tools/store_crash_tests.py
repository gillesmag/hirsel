#!/usr/bin/env python3
"""Build and run the compiled store's clean and damaged W2 crash cuts."""
import argparse
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import struct
import subprocess
import tempfile
from case_progress import run_case

SCENARIOS = ('checkpoint', 'gap', 'oversize', 'schema', 'refusal', 'genesis', 'branches', 'migrate', 'install', 'read-only', 'window', 'index-build', 'catch-up',
             'publication-retain', 'publication-release')
# A Tiered store's floor (cache, cut pins, dirty and pager task inside
# `resident_limit`) does not fit the 64 MiB process limit, so these scenarios
# run in their own binary.
TIERED_SCENARIOS = ('hot-index-build',)
CRASH_LIMIT = 64 * 1024 * 1024
TIERED_CRASH_LIMIT = 512 * 1024 * 1024
CUT_SHARDS = 4
WINDOW_FAILURES = ('append-write-failure', 'append-completion-failure')
JOURNAL_SCENARIOS = ('journal', 'journal-group', 'journal-rotate', 'journal-place-split',
                     'journal-place-idle', 'journal-fork', 'journal-tail')
# Require torn COMMITs both behind a fresh header and behind earlier frames,
# plus a torn END choosing the previous watermark.
SMOKE_KINDS = ('first-append', 'later-append', 'straddle', 'create', 'rename', 'unlink')
SECTOR_KINDS = {'first-append': 'Partial', 'later-append': 'Partial', 'straddle': 'Old'}
# Seeds 0-4 select none, all, first, last or alternating sectors.
SECTOR_SEEDS = range(5)
NIGHTLY_SEEDS = 4


def run_fixture(command, *, launch=subprocess.run, test=None, **options):
    executable, *operands = command
    operands = [os.fsencode(operand) for operand in operands]
    if len(operands) > 4 or any(not 1 <= len(operand) < 128 or b'\0' in operand for operand in operands):
        raise ValueError(f'invalid fault fixture operands: {operands!r}')
    plan = struct.pack('<4sQBBH', b'HFL1', int.from_bytes(os.urandom(8), 'little') or 1, 14, 15, 1)
    payload = bytes([len(operands)]) + b''.join(bytes([len(operand)]) + operand for operand in operands)
    controller, subject = socket.socketpair()
    with controller, subject:
        controller.sendall(plan + payload)
        controller.shutdown(socket.SHUT_WR)
        fd = subject.fileno()
        if test is None:
            argv = [str(executable), f'--hirsel-fault-fixture={fd}']
        else:
            if test[0] != 'test':
                raise ValueError(f'not a test command: {test!r}')
            uncached = [flag for flag in ('--rerun', '--no-cache-write') if flag not in test]
            argv = [str(executable), f'--hirsel-fault-test={fd}', *test, *uncached]
        result = launch(argv, pass_fds=(fd,), **options)
        subject.close()
        with controller.makefile('rb') as receipts:
            if receipts.read(21) != b'\x00\x01\x07' + plan:
                raise RuntimeError(f'{command!r}: fault fixture did not acknowledge its launch plan'
                                   f' (exit {result.returncode}): {result.stdout!r} {result.stderr!r}')
        return result


def fixture_compiler(install, runtime, *, target=None):
    """Use a private core installation with the ordinary static-PIE link kit."""
    compiler = install / 'hirsel'
    if not compiler.is_file():
        source = Path(os.environ['HIRSEL_FAULT_TEST_COMPILER']).resolve()
        kit = Path(os.environ['HIRSEL_FAULT_LINK_KIT']).resolve()
        command = [source, 'core-product', '--install', install, '--runtime', Path(runtime).resolve(),
                   '--link-kit', kit]
        if target:
            command.extend(['--target', target])
        run_case('install private test compiler', 'native', command, check=True, stdout=subprocess.DEVNULL)
    return compiler


def qualify_fixture_image(output, *, count=1):
    images = [path for path in output.iterdir() if path.is_file() and os.access(path, os.X_OK)]
    if len(images) != count:
        raise RuntimeError(f'{output}: expected {count} law executable(s), found {images}')
    for image in images:
        with image.open('rb') as binary:
            header = binary.read(20)
        if header.startswith(b'\xcf\xfa\xed\xfe'):
            continue  # Darwin uses the ordinary Mach-O kit.
        if not header.startswith(b'\x7fELF\x02\x01') or header[16:18] != b'\x03\0':
            raise RuntimeError(f'{image}: expected an ELF64 position-independent executable')
        facts = subprocess.check_output(['readelf', '--wide', '--program-headers', '--dynamic', image],
                                        text=True, env=os.environ | {'LC_ALL': 'C'})
        if re.search(r'\bINTERP\b|\((NEEDED|TEXTREL)\)', facts):
            raise RuntimeError(f'{image}: law executable is not a self-contained static PIE')


def checked(command, env=None, *, engine, case=None, fixture=False):
    label = case or ' '.join(command[1:])

    def launch(argv, **options):
        return run_case(label, engine, argv, **options)

    options = dict(capture_output=True, text=True, env=env)
    result = run_fixture(command, launch=launch, **options) if fixture else launch(command, **options)
    if result.returncode:
        raise RuntimeError(f'{shlex.join(map(str, command))} exited {result.returncode}\n{result.stdout}\n{result.stderr}')
    return result


def expected_refusal(command, env, engine):
    return run_fixture(command, launch=lambda argv, **opts: run_case(' '.join(command[1:]), engine, argv, **opts),
                       capture_output=True, text=True, env=env)


def cut_range(total, shard):
    if not 1 <= shard <= CUT_SHARDS or total < CUT_SHARDS:
        raise ValueError(f'cannot select cut shard {shard}/{CUT_SHARDS} from {total} cuts')
    return range(total * (shard - 1) // CUT_SHARDS, total * shard // CUT_SHARDS)


def run_cuts(executable, engine, env=None, scenarios=SCENARIOS, receipts=False, *, traces=None, shard=None):
    """Every cut 0..N of each scenario recovers. With receipts (CLOUD #3), the
    cut at k must name the same step k + 1, logical role and completed-prefix
    hash as the uncut run's trace, k = N must name none, and k = N + 1 fails."""
    rows = []
    for scenario in scenarios:
        count, trace = traces[scenario] if traces is not None else count_cuts(
            executable, scenario, engine, dict(env or os.environ, HIRSEL_W2_TRACE_CUTS='1') if receipts else env)
        steps = re.findall(r'^w2-cut ([0-9]+) (.+)$', trace, re.M)
        if receipts and [int(step) for step, _ in steps] != list(range(1, count + 1)):
            raise RuntimeError(f'{scenario}: trace does not name steps 1 through {count} exactly once in order')
        cuts = range(count + 1) if shard is None else cut_range(count + 1, shard)
        for cut in cuts:
            result = checked([str(executable), scenario, str(cut)], env, engine=engine, fixture=True)
            if not receipts:
                continue
            got = re.findall(r'^w2-receipt ([0-9]+) (.+)$', result.stderr, re.M)
            want = [steps[cut]] if cut < count else []
            if got != want:
                raise RuntimeError(f'{scenario} cut {cut}: receipt {got}, uncut trace {want}')
        if receipts and count in cuts:
            beyond = [str(executable), scenario, str(count + 1)]
            ran = expected_refusal(beyond, env, engine)
            if ran.returncode != 120 or f'W2 cut {count + 1} was not reached' not in ran.stderr:
                raise RuntimeError(f'{scenario} cut {count + 1} past the end passed: {ran.returncode}\n{ran.stderr}')
            rows += eio_cases(executable, scenario, trace, engine, env)
        rows.append(dict(scenario=scenario, mutations=count, cuts=len(cuts), passed=True))
        print(f'{engine} crash {scenario}: cuts {cuts.start}–{cuts.stop - 1} of 0–{count} passed', flush=True)
    return rows


EIO_SCENARIOS = ('checkpoint',)


def eio_cases(executable, scenario, trace, engine, env):
    """Fail each Directory call in the write phase, from open through close.
    Init supplies a durable fixture and read checks it after a power loss.
    Also verify V6 at the recovery open of the already-published MANIFEST."""
    if scenario not in EIO_SCENARIOS:
        return []
    calls = re.findall(r'^w2-call (\S+) ([0-9]+) (\S+) (\S+)$', trace, re.M)
    slots = ('MANIFEST.a', 'MANIFEST.b')
    manifests = [next((call for call in calls if call[0] == 'read' and call[2:] == ('open', slot)), None)
                 for slot in slots]
    if not all(manifests):
        raise RuntimeError(f'{scenario}: the read phase did not open both MANIFEST slots')
    write = [call for call in calls if call[0] == 'write']
    if [int(call[1]) for call in write] != list(range(1, len(write) + 1)):
        raise RuntimeError(f'{scenario}: gapped or duplicate write ordinals: {write}')
    renamed = next((i for i, call in enumerate(write) if call[2] == 'rename' and call[3] in
                    ('MANIFEST.tmp>MANIFEST.a', 'MANIFEST.tmp>MANIFEST.b')), None)
    removal = next((call for call in write[renamed:] if call[2] == 'remove'), None) if renamed is not None else None
    if removal is None:
        raise RuntimeError(f'{scenario}: no MANIFEST rename and removal after it in {write}')
    cases = [':'.join(call) for call in write] + [':'.join(('reopen', *m[1:])) for m in manifests]
    failures = []
    for case in cases:
        try:
            injected = checked([str(executable), scenario, 'eio:' + case], env, engine=engine, fixture=True)
            got = re.findall(r'^w2-eio-receipt (.+)$', injected.stderr, re.M)
            if got != [case.replace(':', ' ', 3)]:
                raise RuntimeError(f'{scenario} EIO {case}: receipt {got}')
        except RuntimeError as error:
            failures.append(str(error))
    if failures:
        raise RuntimeError(f'{scenario}: {len(failures)}/{len(cases)} EIO cases failed\n' + '\n'.join(failures))
    beyond = f'write:{len(write) + 1}:open:MANIFEST.a'
    never = [str(executable), scenario, 'eio:' + beyond]
    ran = expected_refusal(never, env, engine)
    if ran.returncode != 120 or f'injected EIO {beyond} was not reached' not in ran.stderr:
        raise RuntimeError(f'{scenario}: an unreached EIO passed: {ran.returncode}\n{ran.stderr}')
    print(f'{engine} crash {scenario}: {len(cases)}/{len(cases)} EIO cases passed', flush=True)
    return [dict(scenario=scenario, eio=case, passed=True) for case in cases]


LATE_SCENARIOS = ('late-group', 'late-group-failed', 'late-follow', 'late-follow-failed', 'late-cut', 'late-genesis')
NO_CUT = 2**64 - 1


def late_writes(executable, engine, env, scenarios=LATE_SCENARIOS):
    """BL12/BL13, BL14 and G1: the dead writer's held group write (a creation
    block for late-cut and late-genesis) becomes readable at
    r and complete (or failed) at c, over the P schedule points of the new
    owner's open and first commit, or of a follower's capture. Sweep r with c just after it or after the run, and
    a power cut at r (before the bytes are readable) and every later point."""
    rows = []
    for scenario in scenarios:
        result = checked([str(executable), scenario, 'count'], env, engine=engine, fixture=True)
        match = re.fullmatch(r'points ([0-9]+)\n', result.stdout)
        if match is None or int(match[1]) < 2:
            raise RuntimeError(f'{scenario}: no schedule points: {result.stdout!r}')
        points = int(match[1])
        schedules = 0
        for readable in range(1, points + 1):
            expected = len({readable + 1, points + 1}) * (points - readable + 3)
            ran = checked([str(executable), scenario, f'sweep:{readable}:{points}'], env, engine=engine, fixture=True)
            count = re.fullmatch(r'schedules ([0-9]+)\n', ran.stdout)
            if count is None or int(count[1]) != expected:
                raise RuntimeError(f'{scenario} sweep:{readable}:{points}: expected {expected} schedules, got {ran.stdout!r}')
            schedules += expected
        rows.append(dict(scenario=scenario, points=points, schedules=schedules, passed=True))
        print(f'{engine} {scenario}: {schedules} schedules over {points} points passed', flush=True)
    return rows


def count_cuts(executable, scenario, engine, env):
    result = checked([str(executable), scenario, 'count'], env, engine=engine, fixture=True)
    match = re.fullmatch(r'cuts ([0-9]+)\n', result.stdout)
    if match is None or int(match[1]) == 0:
        raise RuntimeError(f'{scenario}: no mutation count: {result.stdout!r}')
    return int(match[1]), result.stderr


def entry_grants(manifest, entry, directory):
    """Read the selected crash entry's capability parameters from its input source."""
    from store_tests import split_entry

    name, version, modules, function = split_entry(entry)
    packages = json.loads(manifest.read_text())['packages']
    declaration = re.compile(rf'(?m)^\s*pub fn {re.escape(function)}\s*\(([^)]*)\)')
    texts = ((manifest.parent / source['file']).read_text() for package in packages
             if package['package'] == {'name': name, 'version': version}
             for source in package['sources'] if source['modules'] == modules)
    signature = next(filter(None, map(declaration.search, texts)), None)
    if signature is None:
        raise ValueError(f'crash entry declaration missing: {entry}')
    grants = []
    for parameter in signature[1].split(','):
        if not parameter.strip():
            continue
        _, capability = parameter.split(':', 1)
        capability = capability.strip()
        if capability == 'Dir':
            grants.extend(['--dir', str(directory)])
        elif capability == 'Net':
            grants.extend(['--grant', 'Net=Listen 127.0.0.0/8 0-65535;Connect 127.0.0.0/8 0-65535'])
        elif capability != 'Args':
            grants.extend(['--grant', capability])
    return grants


def build_crash(root, compiler, runtime, cc, manifest, work, engine, entry, environment, adapter,
                limit=CRASH_LIMIT, *, output=None):
    build = work / (engine + '-crash' + ('' if limit == CRASH_LIMIT else f'-{limit}'))
    build.mkdir()
    prefix = Path(os.environ.get('LLVM_SYS_231_PREFIX', root / 'tools/buck2/toolchains/llvm-files')).resolve()
    cc = (cc or (prefix / 'bin/hirsel-clang')).resolve()
    support = build / 'fixture.o'
    headers = root / 'crates/hirsel-core-rt/include'
    checked([str(cc), '-c', '-fPIC', '-ffunction-sections', '-fdata-sections', '-I', str(headers),
             str(root / 'core/tools' / adapter), '-o', str(support)], environment,
            engine=engine, case=f'{entry}:provider', fixture=False)
    (build / 'runtime.a').symlink_to(runtime.resolve())
    link_env = dict(os.environ if environment is None else environment)
    link_env['LD_LIBRARY_PATH'] = f"{prefix / 'lib'}:{link_env.get('LD_LIBRARY_PATH', '')}"
    subprocess.run([prefix / 'bin/llvm-ar', '-M'], cwd=build, env=link_env, text=True, check=True,
                   input='CREATE law.a\nADDLIB runtime.a\nADDMOD fixture.o\nSAVE\nEND\n')
    executable = build / 'store' if output is None else output.resolve()
    package = ['--inputs', str(manifest), '--entry', entry]
    if entry.startswith('hirsel.ai/store_crash@1/runner_crash/'):
        from store_tests import place_fixture

        package = place_fixture(build / 'fixture', json.loads(manifest.read_text()), entry)
    command = [str(compiler.resolve()), 'build', *package, '--source-core', '--source-std',
               '--backend',
               'llvm' if engine == 'llvm-release' else engine, '--runtime', str(build / 'law.a'),
               '--cc', str(cc), '--store', str(build / 'objects'), '--set', f'build.root_limit={limit}',
               *entry_grants(manifest, entry, build), '-o', str(executable), '--json']
    if engine == 'llvm-release' or (engine == 'llvm' and adapter == 'runner_crash.c'):
        command.append('--release')
    result = checked(command, environment, engine=engine, case=f'{entry}:build', fixture=False)
    report = json.loads(result.stdout)['result'] or {}
    if not report.get('accepted') or not report.get('native', {}).get('linked'):
        raise RuntimeError(result.stdout)
    return executable


def run_crashes(root, compiler, runtime, cc, manifest, work, engine,
                entry="store@1/store/disk_crash_main", scenarios=SCENARIOS, environment=None, adapter="store_crash.c",
                count_only=(), sectors=(), receipts=False, eio_only=False, limit=CRASH_LIMIT):
    executable = build_crash(root, compiler, runtime, cc, manifest, work, engine, entry, environment, adapter,
                             limit)
    return replay_crashes(executable, engine, dict(os.environ) if environment is None else environment, scenarios,
                          count_only=count_only, sectors=sectors, receipts=receipts, eio_only=eio_only)


def replay_crashes(executable, engine, env, scenarios, *, count_only=(), sectors=(), receipts=False,
                   eio_only=False, traces=None, shard=None):
    if eio_only:
        rows = []
        for scenario in EIO_SCENARIOS:
            _, trace = count_cuts(executable, scenario, engine, dict(env, HIRSEL_W2_TRACE_CUTS='1'))
            rows += eio_cases(executable, scenario, trace, engine, env)
        return rows
    rows = run_cuts(executable, engine, env, scenarios, receipts, traces=traces, shard=shard)
    for scenario in count_only:
        checked([str(executable), scenario, 'count'], env, engine=engine, fixture=True)
        rows.append(dict(scenario=scenario, passed=True))
    if sectors:
        if sector_images(executable, sectors, engine, env):
            raise RuntimeError(f'{engine}: sector images broke the commit law or were vacuous')
        rows.append(dict(scenario='sector-images', passed=True))
    return rows


def run_damage(executable, scenario, cuts, seeds, env):
    failed = 0
    for seed in seeds:
        for cut in cuts:
            command = [str(executable), scenario, str(cut), '0', str(seed)]
            try:
                ran = run_fixture(command, env=env, capture_output=True, text=True, timeout=300)
            except subprocess.TimeoutExpired:
                print(f'{shlex.join(command)} timed out', flush=True)
                failed += 1
                continue
            if ran.returncode:
                print(f'{shlex.join(command)} exited {ran.returncode}\n{ran.stdout}{ran.stderr}', flush=True)
                failed += 1
    total = len(cuts) * len(seeds)
    print(f'{scenario}: {total - failed}/{total} damaged cuts passed, seeds {seeds[0]}–{seeds[-1]}', flush=True)
    return failed


def sector_images(executable, scenarios, engine, env):
    """Damage every Direct and Durable sector cut of the scenarios under the
    commit law. Across them, each kind must leave an image that is neither its
    clean cut nor its completed write (for the one-sector END, the old bytes)."""
    failed = 0
    seen = {kind: set() for kind in SECTOR_KINDS}
    for scenario in scenarios:
        _, trace = count_cuts(executable, scenario, engine, dict(env, HIRSEL_W2_TRACE_CUTS='1'))
        cuts = [(int(cut), kind) for cut, kind in re.findall(r'^w2-cut ([0-9]+) ([a-z-]+) ', trace, re.M)
                if kind in SECTOR_KINDS]
        for seed in SECTOR_SEEDS:
            for cut, kind in cuts:
                command = [str(executable), scenario, str(cut), '0', str(seed)]
                ran = run_fixture(command, env=env, capture_output=True, text=True, timeout=300)
                if ran.returncode:
                    print(f'{shlex.join(command)} exited {ran.returncode}\n{ran.stdout}{ran.stderr}', flush=True)
                    failed += 1
                seen[kind].update(re.findall(r'^w2-image ([A-Za-z]+)$', ran.stderr, re.M))
        print(f'{engine} {scenario}: {len(cuts) * len(SECTOR_SEEDS)} sector cuts', flush=True)
    for kind, wanted in SECTOR_KINDS.items():
        if wanted not in seen[kind]:
            print(f'{engine} {kind}: no {wanted} image in {sorted(seen[kind])}', flush=True)
            failed += 1
    return failed


# hirsel_rt_crash_model::crash::SECTOR_SUBSET: the seed's low bits name the candidate
# sectors that land.
SECTOR_SUBSET = 1 << 62
TAIL_MAX_SECTORS = 12


def tail_subsets(executable, scenario, engine, env):
    """BL2 case (a): every subset of a group write's sectors over a tail block
    recovers under the commit law. A tail block holds the HEADER (a segment's
    first group, at 72) or acked frames, so a lost sector must not reach them."""
    _, trace = count_cuts(executable, scenario, engine, dict(env, HIRSEL_W2_TRACE_CUTS='1'))
    writes = [(int(cut), int(first)) for cut, _, first in
              re.findall(r'^w2-append ([0-9]+) (\S+) ([0-9]+)$', trace, re.M) if int(first) % 4096]
    failed = 0
    wide = {'fresh': 0, 'acked': 0}
    runs = 0
    for cut, first in writes:
        probe = run_fixture([str(executable), scenario, str(cut), '0', '0'], env=env, capture_output=True,
                               text=True, timeout=300)
        counts = re.findall(r'^w2-candidates ([0-9]+)$', probe.stderr, re.M)
        if probe.returncode or len(counts) != 1 or not 1 <= int(counts[0]) <= TAIL_MAX_SECTORS:
            print(f'{scenario} cut {cut}: candidate sectors {counts} (exit {probe.returncode})\n{probe.stderr}',
                  flush=True)
            failed += 1
            continue
        sectors = int(counts[0])
        if sectors >= 3:
            wide['fresh' if first == 72 else 'acked'] += 1
        for mask in range(1 << sectors):
            command = [str(executable), scenario, str(cut), '0', str(SECTOR_SUBSET | mask)]
            ran = run_fixture(command, env=env, capture_output=True, text=True, timeout=300)
            runs += 1
            if ran.returncode:
                print(f'{shlex.join(command)} exited {ran.returncode}\n{ran.stdout}{ran.stderr}', flush=True)
                failed += 1
    print(f'{engine} {scenario}: {runs} tail-block subsets over {len(writes)} group writes, wide {wide}',
          flush=True)
    if not all(wide.values()):
        print(f'{engine} {scenario}: no wide group over a fresh and an acked tail block {wide}', flush=True)
        failed += 1
    return failed


def smoke(executable, env):
    scenario = 'journal-rotate'
    count, trace = count_cuts(executable, scenario, 'cranelift', dict(env, HIRSEL_W2_TRACE_CUTS='1'))
    cuts = {}
    for cut, kind in re.findall(r'^w2-cut ([0-9]+) ([a-z-]+) ', trace, re.M):
        cuts.setdefault(kind, int(cut))
    selected = [cuts.get(kind) for kind in SMOKE_KINDS]
    if any(cut is None or not 1 <= cut <= count for cut in selected):
        raise RuntimeError(f'{scenario}: missing targeted damage cuts {dict(zip(SMOKE_KINDS, selected))}')
    print(f'{scenario} damage smoke: {dict(zip(SMOKE_KINDS, selected))}', flush=True)
    return run_damage(executable, scenario, selected, (0,), env)


def compile_damage(args, work, kind, engine):
    from store_tests import crash_inputs

    root = Path(__file__).resolve().parents[2]
    work.mkdir()
    manifest = work / 'inputs.json'
    manifest.write_text(json.dumps(crash_inputs(root)))
    return build_crash(root, args.compiler, args.runtime, None, manifest, work, engine,
                       f'store@1/store/{kind}_crash_main', None, 'store_crash.c')


def prepare_sweep(args):
    bundle = args.bundle.resolve()
    bundle.mkdir()
    with tempfile.TemporaryDirectory(prefix='w2-build-') as scratch:
        for kind in ('disk', 'journal'):
            executable = compile_damage(args, Path(scratch) / kind, kind, 'llvm-release')
            shutil.copy2(executable, bundle / kind)
    for name in ('store_crash_tests.py', 'case_progress.py'):
        shutil.copy2(Path(__file__).with_name(name), bundle / name)


def sweep(bundle, first_seed):
    env = dict(os.environ)
    seeds = range(first_seed, first_seed + NIGHTLY_SEEDS)
    failed = 0
    for kind, scenarios in (('disk', SCENARIOS), ('journal', JOURNAL_SCENARIOS)):
        executable = bundle / kind
        for scenario in scenarios:
            try:
                count, _ = count_cuts(executable, scenario, 'llvm-release', env)
            except RuntimeError as error:
                print(error, flush=True)
                failed += 1
                continue
            failed += run_damage(executable, scenario, range(count + 1), seeds, env)
    return failed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    for command in ('smoke', 'prepare'):
        build = commands.add_parser(command)
        build.add_argument('--compiler', type=Path, required=True)
        build.add_argument('--runtime', type=Path, required=True)
        if command == 'prepare':
            build.add_argument('--bundle', type=Path, required=True)
    campaign = commands.add_parser('sweep')
    campaign.add_argument('first_seed', type=int)
    args = parser.parse_args()
    if args.command == 'prepare':
        prepare_sweep(args)
        return 0
    if args.command == 'smoke':
        with tempfile.TemporaryDirectory(prefix='w2-smoke-') as scratch:
            executable = compile_damage(args, Path(scratch) / 'journal', 'journal', 'cranelift')
            return int(smoke(executable, dict(os.environ)) != 0)
    if not 0 <= args.first_seed <= 2**64 - NIGHTLY_SEEDS:
        parser.error('the seed range must fit in u64')
    return int(sweep(Path(__file__).resolve().parent, args.first_seed) != 0)


if __name__ == '__main__':
    raise SystemExit(main())
