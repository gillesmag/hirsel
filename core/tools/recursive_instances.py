#!/usr/bin/env python3
"""Check recursive growth refusals and compiler memory bounds."""
import argparse
import json
import os
from pathlib import Path
import re
import tempfile

from case_progress import run_case

ROOT = Path(__file__).resolve().parents[2]


def directory_route(compiler, runtime, directory):
    from store_tests import inputs

    corpus = inputs(ROOT, tests=True, package='platform')
    package = corpus['packages'][-1]
    production = inputs(ROOT, package='platform')['packages'][-1]['sources']
    package['sources'] = production + [row for row in package['sources']
                                       if row not in production and row['modules'] == ['local_laws']]
    manifest = directory / 'route.json'
    manifest.write_text(json.dumps(corpus))
    grant = directory / 'place'
    grant.mkdir()
    stats = directory / 'usage.json'
    law = 'platform@1/local_laws/test_local_one_head'
    command = [ROOT / 'tools/capped', '--stats', stats,
               compiler, 'test', '--inputs', manifest, '--runtime', runtime,
               '--set', 'tests.root_limit=134217728', '--dir', grant, '--grant', 'Clock',
               '--grant', 'Random', '--grant', 'Tasks', '--grant', 'Telemetry',
               '--grant', 'Env=HIRSEL_TEST_SIM_SEED',
               '--grant', 'Net=Listen 127.0.0.0/8 0-65535;Connect 127.0.0.0/8 0-65535',
               '--laws', '--exact', law, '--test-timeout', '300', '--rerun', '--json']
    # Keep the Places listener within sockaddr_un's path bound under Buck.
    socket_root = '/dev/shm' if Path('/dev/shm').is_dir() else '/tmp'
    with (tempfile.TemporaryDirectory(dir=os.environ.get('HIRSEL_TEST_CACHE_ROOT', '/tmp'),
                                      prefix='hirsel-route-cache-') as cache,
          tempfile.TemporaryDirectory(dir=socket_root, prefix='hirsel-route-') as sockets):
        command.extend(['--store', Path(cache) / 'checked', '--test-cache', Path(cache) / 'tests'])
        observed = run_case(law, 'cranelift', command, capture_output=True, text=True,
                            env=os.environ | {'HIRSEL_MEMORY_LIMIT': '2G', 'HIRSEL_JOBS': '1',
                                              'TMPDIR': sockets, 'XDG_CACHE_HOME': cache})
    if observed.returncode:
        raise AssertionError(f'{law}: {observed.stdout} {observed.stderr}')
    report = json.loads(observed.stdout)["result"]
    [test] = report['tests']
    if not (report['passed'] and test['definition'] == law and test['passed'] and test['source'] == 'executed'):
        raise AssertionError(report)
    peak = json.loads(stats.read_text())['max_rss_kib']
    if not 0 < peak <= 2 * 1024 * 1024:
        raise AssertionError(f'{law}: peak RSS {peak} KiB')
    print(f'pass {law}: peak RSS {peak} KiB', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--compiler', type=Path, required=True)
    parser.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    parser.add_argument('--record-runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_RECORD_ARCHIVE'))
    parser.add_argument('--installed', type=Path, default=os.environ.get('HIRSEL_RUNNER_TEST_INSTALL'))
    parser.add_argument('--only', choices=['forest', 'function', 'route'])
    parser.add_argument('--test-threads', type=int, choices=[1], default=1)
    args = parser.parse_args()
    if args.only in (None, 'route') and args.installed is None:
        parser.error('the directory route needs a toolchain prefix with places_harness (--installed)')
    core = dict(name='core', version='1')
    core_package = dict(package=core, dependencies=[], sources=[
        dict(file=str(p), modules=[p.stem], signatures=True) for p in sorted((ROOT / 'core/core').glob('*.hirsel'))])
    with tempfile.TemporaryDirectory(prefix='hirsel-recursion-') as tmp:
        directory = Path(tmp)
        def run(name, source, build=False):
            path = directory / (name + '.hirsel')
            path.write_text(source)
            package = dict(name='growth', version='1')
            packages = [core_package, dict(package=package, dependencies=[core], sources=[
                dict(file=str(path), modules=['types'], signatures=False)])]
            if not build:
                use = directory / 'use.hirsel'
                use.write_text('type Forest { nests: List[growth.types.Nest[u64]] }')
                packages.append(dict(package=dict(name='app', version='1'), dependencies=[core, package],
                    sources=[dict(file=str(use), modules=['main'], signatures=False)]))
            inputs = directory / (name + '.json')
            inputs.write_text(json.dumps(dict(core=core, packages=packages)))
            command = [str(ROOT / 'tools/capped'), str(args.compiler), 'build' if build else 'check',
                       '--inputs', str(inputs), '--store', str(directory / (name + '-store')), '--json']
            if build:
                command += ['--entry', 'growth@1/types/main', '--backend', 'cranelift',
                            '--runtime', str(args.runtime), '-o', str(directory / 'unused-program')]
            observed = run_case(name, 'cranelift' if build else 'checker', command, capture_output=True, env=os.environ | {
                'HIRSEL_MEMORY_LIMIT': '256M', 'HIRSEL_JOBS': '1'}, cwd=ROOT)
            stdout, stderr = observed.stdout.decode(), observed.stderr.decode()
            print(name, 'exit', observed.returncode, stderr.strip(), flush=True)
            peak = re.search(r'capped: peak (\d+) MiB of 256M', stderr)
            if peak is None or int(peak[1]) > 256:
                raise AssertionError(f'{name}: no completed, bounded peak observation: {stderr}')
            return observed.returncode, stdout, stderr
        if args.only in (None, 'forest'):
            status, stdout, stderr = run('forest', 'pub type Nest[T] = Leaf(T) | Deeper(List[Nest[(T, T)]])')
            if status != 1:
                raise AssertionError(f'Forest must be refused at its declaration, got {status}: {stdout} {stderr}')
            report = json.loads(stdout)
            diagnoses = report['diagnostics']
            if len(diagnoses) != 1 or diagnoses[0].get('kind') != 'refusal' or diagnoses[0].get('rule') != 'LANG-12':
                raise AssertionError(report)
            refusal = diagnoses[0]
            if refusal['primary']['span']['start'] != len('pub type Nest[T] = Leaf(T) | Deeper('):
                raise AssertionError(refusal)
            if refusal['primary']['module'] != 'forest.hirsel' or 'Nest' not in refusal['message'] or ' -> ' not in refusal['message']:
                raise AssertionError(refusal)
            print('pass Forest: one declaration refusal naming its growing cycle', flush=True)
        if args.only in (None, 'function'):
            status, stdout, stderr = run('function', '''fn f[T](take x: T) { let y = (take x, ()); f(take y) }
pub fn main() -> Result[(), Exit] { f(1u64); Ok(()) }
''', build=True)
            if status != 2:
                raise AssertionError(f'function must stop with a named resource refusal: {status} {stdout} {stderr}')
            report = json.loads(stdout)
            result = report['result']
            if (report['exit'] != status or report['error']['code'] != 'compiler_resource_refused'
                    or report['outcome']['effect'] != 'none' or result['accepted']
                    or result['native'] is not None):
                raise AssertionError(report)
            [resource] = report['diagnostics']
            message = resource['message']
            if (resource.get('kind') != 'resource'
                    or 'instance collection resource refusal: recursive instantiation of `growth@1/types/f`' not in message
                    or report['error']['message'] != message or (directory / 'unused-program').exists()):
                raise AssertionError(report)
            print('pass growing function: named resource refusal within the unchanged 256M cap', flush=True)
        if args.only in (None, 'route'):
            record_runtime = args.record_runtime or args.runtime
            directory_route((args.installed / 'hirsel').resolve(), record_runtime.resolve(), directory)


if __name__ == '__main__':
    main()
