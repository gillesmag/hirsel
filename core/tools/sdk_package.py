#!/usr/bin/env python3
"""Verify the generated SDK in standalone browser and Node projects."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile


SELECTOR = 'sdk.client:packed_consumer'
CLIENT = Path('crates/hirsel-sdk/client')
COUNT_CONTRACT = CLIENT / 'tests/packed-counts.json'


def node_environment(env=None):
    env = dict(os.environ if env is None else env)
    env.pop('NODE_PATH', None)
    env.pop('NODE_OPTIONS', None)
    return env


def node_storage_command(node, directory):
    access = ['--permission', f'--allow-fs-read={directory}', f'--allow-fs-write={directory}']
    if sys.platform == 'linux':
        # exec keeps this PID, so the lease check can read its own stat file.
        driver = ('node=$1; shift; exec "$node" "--allow-fs-read=/proc/$$/stat" '
                  '--allow-fs-read=/proc/sys/kernel/random/boot_id "$@"')
        return ['/bin/sh', '-ec', driver, 'sdk-node', node, *access]
    if sys.platform == 'darwin':
        access.append('--allow-child-process')
    return [node, *access]


def stage_typescript(project, archives):
    modules = project / 'node_modules'
    for archive, name in zip(archives, ('typescript', '@types/node', 'undici-types'), strict=True):
        destination = modules / name
        destination.mkdir(parents=True)
        with tarfile.open(archive, 'r:gz') as source:
            for member in source:
                _, separator, relative = member.name.partition('/')
                if separator and relative:
                    source.extract(member.replace(name=relative), destination, filter='data')
    return modules / 'typescript/bin/tsc'


def contents(directory):
    return {p.relative_to(directory): p.read_bytes() for p in directory.rglob('*') if p.is_file()}


def runtime_modules(directory):
    return {p: data for p, data in contents(directory).items() if p.name.endswith(('.js', '.d.ts'))}


def verify_client(root, consumer):
    source = root / CLIENT
    expected = runtime_modules(source / 'dist')
    for base in (Path('.'), Path('protocol')):
        expected.update({base / f.name: f.read_bytes() for f in (source / base).iterdir()
                         if f.is_file() and f.name.endswith(('.js', '.d.ts'))})
    actual = runtime_modules(consumer / 'client')
    changed = sorted(str(p) for p in expected.keys() | actual.keys() if expected.get(p) != actual.get(p))
    if changed:
        raise ValueError(f'Generated client differs from the checked SDK modules: {changed}')


def verify_emit(root, node, archives, work, env):
    source = work / 'runtime'
    shutil.copytree(root / CLIENT, source, ignore=shutil.ignore_patterns('node_modules', 'dist', 'tests'))
    stage_typescript(source, archives)
    subprocess.run([node, source / 'emit-runtime.mjs'], cwd=source, env=env, check=True)
    expected = contents(root / CLIENT / 'dist')
    actual = contents(source / 'dist')
    changed = sorted(str(p) for p in expected.keys() | actual.keys() if expected.get(p) != actual.get(p))
    if changed:
        raise ValueError(f'Checked SDK artifacts are stale. Run node emit-runtime.mjs in {CLIENT}. {changed}')


def stage_place(root, work, fixture):
    libraries = work / 'lib'
    programs = libraries / 'programs'
    app = programs / 'client'
    app.mkdir(parents=True)
    for name in ('core', 'std'):
        (libraries / name).symlink_to(root / 'core' / name, target_is_directory=True)
    for name in ('claim_rule', 'store', 'runner'):
        source = root / 'core/programs' / name
        for directory, subdirs, files in os.walk(source):
            subdirs[:] = [d for d in subdirs if not d.startswith('.')]
            for filename in files:
                if filename.endswith(('.hirsel', '.hcfg')):
                    dest = programs / name / Path(directory).relative_to(source) / filename
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copyfile(Path(directory) / filename, dest)
    (programs / 'hirsel.hcfg').write_text('pkg_v1.Workspace(members: ["claim_rule", "store", "runner", "client"])\n')
    shutil.copyfile(fixture, app / 'main.hirsel')
    shutil.copyfile(fixture.with_suffix('.hcfg'), app / 'hirsel.hcfg')
    return app, libraries


def prepare(root, compiler, runtime, node_dist, tool_tarballs, work, *, env=None, store=None):
    fixture = root / CLIENT / 'tests/packed_consumer.hirsel'
    node = node_dist / 'bin/node'
    node_env = node_environment(env)
    consumer = work / 'consumer'
    consumer.mkdir()
    (consumer / 'package.json').write_text('{"private":true,"type":"module"}\n')

    app, libraries = stage_place(root, work, fixture)
    executable = work / 'fixture'
    subprocess.run([compiler, 'build', app, '--libraries', libraries, '--source-std', '--runtime', runtime,
                    '--entry', 'local/sdk_test@1/packed_consumer/main', '--grant', 'Stdout',
                    '--grant', 'Clock', '--grant', 'Random', '--grant', 'Tasks', '--grant', 'Telemetry',
                    '--store', store or work / 'store', '-o', executable], cwd=work, env=env, check=True)
    subprocess.run([compiler, 'sdk', 'ts', executable, '--output', consumer / 'generated'],
                   cwd=work, env=env, check=True)
    verify_client(root, consumer)
    (consumer / 'payload.bin').write_bytes(subprocess.check_output([executable], cwd=work, env=env))
    shutil.copyfile(fixture.with_suffix('.ts'), consumer / 'consumer.ts')
    shutil.copyfile(fixture.with_name('subscription-cache.ts'), consumer / 'subscription-cache.ts')
    shutil.copyfile(fixture.with_name('local-api.ts'), consumer / 'local-api.ts')

    tsc = stage_typescript(consumer, tool_tarballs)
    isolated_node = [node, '--permission', f'--allow-fs-read={consumer}']
    compiled = consumer / 'compiled'
    subprocess.run([*isolated_node, f'--allow-fs-write={consumer}', tsc,
                    '--strict', '--module', 'NodeNext', '--target', 'ES2022',
                    '--rewriteRelativeImportExtensions', '--outDir', compiled,
                    'consumer.ts', 'local-api.ts', 'generated/place.d.ts'], cwd=consumer, env=node_env, check=True)
    return consumer, executable


def check(root, compiler, runtime, node_dist, tool_tarballs, *, packed_stdout=None, env=None, store=None):
    tmpdir = None if env is None else env.get('TMPDIR')
    with tempfile.TemporaryDirectory(prefix='hirsel-sdk-', dir=tmpdir) as directory:
        work = Path(directory)
        node = node_dist / 'bin/node'
        node_env = node_environment(env)
        verify_emit(root, node, tool_tarballs, work, node_env)
        consumer, executable = prepare(root, compiler, runtime, node_dist, tool_tarballs,
                                       work, env=env, store=store)
        tests = root / CLIENT / 'tests'
        standalone = work / 'standalone'
        standalone.mkdir()
        (standalone / 'package.json').write_bytes((consumer / 'package.json').read_bytes())
        subprocess.run([compiler, 'sdk', 'ts', executable], cwd=standalone, env=env, check=True)
        for default, name in (('sdk/main', 'generated'), ('sdk/client', 'client')):
            emitted = standalone / default
            if contents(consumer / name) != contents(emitted):
                raise ValueError(f'Generated SDK {name} differs between consumers')
            emitted.rename(standalone / name)

        subprocess.run([node, '--input-type=module', '--eval',
                        'await import("./codec.js"); await import("./entries.js");'],
                       cwd=standalone / 'generated', env=node_env, check=True)
        shutil.copyfile(consumer / 'compiled/consumer.js', standalone / 'consumer.js')
        shutil.copyfile(consumer / 'compiled/subscription-cache.js', standalone / 'subscription-cache.js')
        shutil.copyfile(tests / 'open-place.js', standalone / 'open-place.js')
        shutil.copyfile(consumer / 'payload.bin', standalone / 'payload.bin')
        shutil.copyfile(root / COUNT_CONTRACT, standalone / COUNT_CONTRACT.name)
        import client_erasure
        tap = standalone / 'client/tap.js'
        plain = [standalone / 'consumer.js', *sorted((standalone / 'generated').glob('*.js')),
                 *sorted(p for p in (standalone / 'client').glob('*.js') if p != tap)]
        client_erasure.check_graph(plain, [*plain, tap],
                                   what='standalone TypeScript build')

        isolated = [node, '--permission', f'--allow-fs-read={standalone}', f'--allow-fs-write={standalone}']
        subprocess.run([*isolated, 'open-place.js'], cwd=standalone, env=node_env, check=True)
        subprocess.run([*node_storage_command(node, standalone), 'consumer.js'], cwd=standalone, env=node_env,
                       stdout=packed_stdout, check=True)
        (standalone / 'tests').mkdir()
        node_tests = ['tests/node-storage-wal.mjs', 'tests/local-laws.mjs']
        for test in node_tests:
            shutil.copyfile(tests / Path(test).name, standalone / test)
        shutil.copytree(tests / 'board', standalone / 'tests/board')
        board_tsc = stage_typescript(standalone, tool_tarballs)
        subprocess.run([node, board_tsc, '-p', 'tests/board/tsconfig.json'], cwd=standalone, env=node_env, check=True)
        node_tests.append('tests/board/board.test.ts')
        subprocess.run([node, '--test', *node_tests], cwd=standalone, env=node_env, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('compiler', 'runtime', 'node_dist', 'out'):
        parser.add_argument(name, type=lambda value: Path(value).resolve())
    parser.add_argument('tarballs', nargs=3, type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='sdk-inputs-', dir=args.out.parent) as directory:
        prepared, *_ = prepare(Path(__file__).resolve().parents[2], args.compiler, args.runtime,
                               args.node_dist, args.tarballs, Path(directory))
        prepared.rename(args.out)


if __name__ == '__main__':
    main()
