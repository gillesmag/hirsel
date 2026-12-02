"""Check the packed client and the standalone generated SDK in isolated projects."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


SELECTOR = 'sdk.client:packed_consumer'


def install_client(root, node, tool_tarballs, work, consumer, *, env=None, stdout=None,
                   test_publisher=False):
    sdk = root / 'sdk/client'
    node_env = dict(os.environ if env is None else env)
    node_env.pop('NODE_PATH', None)
    node_env.pop('NODE_OPTIONS', None)
    node_env['PATH'] = str(node.parent) + os.pathsep + node_env.get('PATH', os.defpath)

    npm_home = work / 'npm-home'
    npm_home.mkdir()
    npm_env = dict(node_env, HOME=str(npm_home))
    npm = [node, node.parent.parent / 'lib/node_modules/npm/bin/npm-cli.js', '--offline',
           '--no-update-notifier', '--cache', work / 'npm-cache']
    publisher = work / 'publisher'
    shutil.copytree(sdk, publisher, ignore=shutil.ignore_patterns('dist', 'node_modules'))

    # The Buck toolchain supplies pre-fetched archives. Both npm installs
    # use only local tarballs, including the compiler and ambient types.
    install = [*npm, 'install', '--ignore-scripts', '--no-audit', '--no-fund', '--no-package-lock', '--no-save']
    subprocess.run([*install, *tool_tarballs], cwd=publisher, env=npm_env, stdout=stdout, check=True)
    publisher_command = ['test'] if test_publisher else ['run', 'build']
    subprocess.run([*npm, *publisher_command], cwd=publisher, env=npm_env, stdout=stdout, check=True)
    packed = subprocess.check_output([*npm, 'pack', '--ignore-scripts', '--json', '--pack-destination', work],
                                     cwd=publisher, env=npm_env, text=True)
    package = work / json.loads(packed)[0]['filename']
    subprocess.run([*install, package, *tool_tarballs], cwd=consumer, env=npm_env, stdout=stdout, check=True)
    return node_env, install, npm_env


def stage_place(root, work, fixture):
    # A source package under this library root has the same launch metadata
    # access as the installed runner when the CLI asks the Place to describe itself.
    libraries = work / 'lib'
    programs = libraries / 'programs'
    app = programs / 'client'
    app.mkdir(parents=True)
    for name in ('core', 'std'):
        (libraries / name).symlink_to(root / 'core' / name, target_is_directory=True)
    for name in ('store', 'runner'):
        source = root / 'core/programs' / name
        for directory, subdirs, files in os.walk(source):
            subdirs[:] = [d for d in subdirs if not d.startswith('.')]
            for filename in files:
                if filename.endswith(('.hirsel', '.hcfg')):
                    dest = programs / name / Path(directory).relative_to(source) / filename
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copyfile(Path(directory) / filename, dest)
    (programs / 'hirsel.hcfg').write_text('pkg_v1.Workspace(members: ["store", "runner", "client"])\n')
    shutil.copyfile(fixture, app / 'main.hirsel')
    shutil.copyfile(fixture.with_suffix('.hcfg'), app / 'hirsel.hcfg')
    return app, libraries


def verify_client(consumer):
    dist = consumer / 'node_modules/@hirsel/client' / 'dist'
    expected = {p.relative_to(dist): p.read_bytes() for p in dist.rglob('*')
                if p.is_file() and p.name.endswith(('.js', '.d.ts'))
                and p.name not in ('node.js', 'node.d.ts', 'tap.js', 'tap.d.ts')}
    emitted = consumer / 'client'
    actual = {p.relative_to(emitted): p.read_bytes() for p in emitted.rglob('*') if p.is_file() and p.name.endswith(('.js', '.d.ts'))}
    if expected != actual:
        changed = sorted(str(p) for p in expected.keys() | actual.keys()
                         if expected.get(p) != actual.get(p))
        raise ValueError(f'Emitted browser client is stale. Run npm run build:browser in sdk/client. {changed}')


def prepare(root, compiler, runtime, node_dist, tool_tarballs, work, *, env=None, store=None,
            test_publisher=False):
    fixture = root / 'sdk/client/tests/packed_consumer.hirsel'
    node = node_dist / 'bin/node'
    consumer = work / 'consumer'
    consumer.mkdir()
    (consumer / 'package.json').write_text('{"private":true,"type":"module"}\n')
    node_env, install, npm_env = install_client(root, node, tool_tarballs, work, consumer, env=env,
                                               test_publisher=test_publisher)

    installed = consumer / 'node_modules/@hirsel/client'
    exports = json.loads((installed / 'package.json').read_text())['exports']
    # TypeScript can fall back to a declaration beside the JavaScript when
    # the explicit `types` target is missing. Check that advertised path too.
    for subpath in ('.', './live', './memory', './signals', './frame', './step', './durable/node', './durable/browser', './tap', './testing'):
        declaration = exports[subpath]['types']
        if not declaration.startswith('./') or not (installed / declaration).is_file():
            raise ValueError(f'@hirsel/client export {subpath!r} has a missing types target: {declaration}')

    app, libraries = stage_place(root, work, fixture)
    executable = work / 'fixture'
    subprocess.run([compiler, 'build', app, '--libraries', libraries, '--source-std', '--runtime', runtime,
                    '--entry', 'local/sdk_test@1/packed_consumer/main', '--grant', 'Stdout',
                    '--grant', 'Clock', '--grant', 'Random', '--grant', 'Tasks', '--grant', 'Telemetry',
                    '--store', store or work / 'store', '-o', executable], cwd=work, env=env, check=True)
    subprocess.run([compiler, 'sdk', 'ts', executable, '--output', consumer / 'generated'],
                   cwd=work, env=env, check=True)
    verify_client(consumer)
    (consumer / 'payload.bin').write_bytes(subprocess.check_output([executable], cwd=work, env=env))
    shutil.copyfile(fixture.with_suffix('.ts'), consumer / 'consumer.ts')
    example = 'subscription-cache.ts'
    shutil.copyfile(fixture.with_name(example), consumer / example)

    isolated_node = [node, '--permission', f'--allow-fs-read={consumer}']
    subprocess.run([*isolated_node, consumer / 'node_modules/typescript/bin/tsc', '--noEmit',
                    '--strict', '--module', 'NodeNext', '--target', 'ES2022',
                    '--allowImportingTsExtensions', 'consumer.ts'],
                   cwd=consumer, env=node_env, check=True)
    return consumer, executable, isolated_node, node_env, install, npm_env


def check(root, compiler, runtime, node_dist, tool_tarballs, *, packed_stdout=None, env=None, store=None):
    tmpdir = None if env is None else env.get('TMPDIR')
    with tempfile.TemporaryDirectory(prefix='hirsel-sdk-package-', dir=tmpdir) as directory:
        work = Path(directory)
        consumer, executable, isolated_node, node_env, install, npm_env = prepare(
            root, compiler, runtime, node_dist, tool_tarballs, work, env=env, store=store,
            test_publisher=True)
        node = node_dist / 'bin/node'
        fixture = root / 'sdk/client/tests/packed_consumer.hirsel'
        example = 'subscription-cache.ts'
        subprocess.run([*isolated_node, f'--allow-fs-write={consumer}', 'consumer.ts'],
                       cwd=consumer, env=node_env, stdout=packed_stdout, check=True)

        l0 = work / 'l0'
        shutil.copytree(consumer / 'generated', l0)
        subprocess.run([node, '--input-type=module', '--eval',
                        'await import("./codec.js"); await import("./entries.js");',
                        ], cwd=l0, env=node_env, check=True)

        standalone = work / 'standalone'
        standalone.mkdir()
        shutil.copyfile(consumer / 'package.json', standalone / 'package.json')
        shutil.copyfile(consumer / example, standalone / example)
        subprocess.run([compiler, 'sdk', 'ts', executable, '--output', standalone / 'generated'],
                       cwd=work, env=env, check=True)
        def contents(directory):
            return {p.relative_to(directory): p.read_bytes() for p in directory.rglob("*") if p.is_file()}
        if contents(consumer / 'generated') != contents(standalone / 'generated'):
            raise ValueError('generated SDK differs between consumers')
        # An app can vendor the same complete package instead of installing from a registry.
        vendored = standalone / 'node_modules/@hirsel/client'
        installed = consumer / 'node_modules/@hirsel/client'
        shutil.copytree(installed, vendored)
        if contents(installed) != contents(vendored):
            raise ValueError('vendored SDK differs from the installed package')
        subprocess.run([*install, *tool_tarballs], cwd=standalone, env=npm_env, check=True)
        vendored.parent.mkdir(parents=True, exist_ok=True)
        if not vendored.exists():
            shutil.copytree(installed, vendored)
        shutil.copyfile(consumer / 'consumer.ts', standalone / 'consumer.ts')
        compiled = standalone / 'compiled'
        standalone_node = [node, '--permission', f'--allow-fs-read={standalone}',
                           f'--allow-fs-write={standalone}']
        subprocess.run([*standalone_node, standalone / 'node_modules/typescript/bin/tsc',
                        '--strict', '--module', 'NodeNext', '--target', 'ES2022',
                        '--rewriteRelativeImportExtensions', '--outDir', compiled,
                        'consumer.ts', 'generated/place.d.ts'],
                       cwd=standalone, env=node_env, check=True)
        shutil.copytree(standalone / 'generated', compiled / 'generated', dirs_exist_ok=True)
        shutil.copytree(standalone / 'client', compiled / 'client', dirs_exist_ok=True)
        # CAP-9: this build used tsc alone, with no bundler to shake anything out. Nothing the
        # compiled consumer, the generated SDK or its vendored client reaches is Tap machinery,
        # and the package's Tap entry, the positive control, holds all of it.
        import client_erasure
        packages = {'@hirsel/client': vendored}
        plain = [compiled / 'consumer.js', *sorted((compiled / 'generated').glob('*.js')),
                 *sorted((compiled / 'client').glob('*.js'))]
        client_erasure.check_graph(plain, [*plain, vendored / 'dist/tap.js'], packages,
                                   what='plain TypeScript build')
        shutil.copyfile(fixture.with_name('open-place.js'), compiled / 'open-place.js')
        subprocess.run([*standalone_node, 'open-place.js'], cwd=compiled, env=node_env, check=True)
        shutil.copyfile(consumer / 'payload.bin', compiled / 'payload.bin')
        subprocess.run([*standalone_node, 'consumer.js'],
                       cwd=compiled, env=node_env, check=True)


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
