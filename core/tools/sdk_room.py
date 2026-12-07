"""Run the native Room publisher against two generated TypeScript memberships."""
import argparse
import json
import os
import re
import shutil
from pathlib import Path
import subprocess
import tarfile
import tempfile

from store_tests import ROOT, inputs, place_fixture


def check_kinds(compiler, package, node, tests, work):
    interface = subprocess.check_output([compiler, 'inspect', *package, '--module', 'room_client',
                                         '--interface', '--json', '--store', work / 'store'], cwd=work)
    declarations = json.loads(interface)['result']['modules'][0]['items']
    kinds = []
    for name in ('RoomIn', 'RoomOut'):
        signature = next(row['signature'] for row in declarations if row['name'] == name)
        variants = signature.split('=', 1)[1].split('|')
        names = [re.match(r'\s*(\w+)', variant)[1] for variant in variants]
        kinds.append(f'export type {name} = ' + ' | '.join(map(json.dumps, names)) + ';')
    (work / 'package.json').write_text('{"type":"module"}\n')
    (work / 'room-kinds.d.ts').write_text('\n'.join(kinds) + '\n')
    shutil.copyfile(tests / 'client_room.ts', work / 'client_room.ts')
    with tarfile.open(os.environ['HIRSEL_SDK_TYPESCRIPT']) as archive:
        archive.extractall(work / 'typescript', filter='data')
    subprocess.run([node, work / 'typescript/package/bin/tsc', '--noEmit', '--strict',
                    '--target', 'ES2022', '--module', 'NodeNext', 'client_room.ts'], cwd=work, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--compiler', type=Path, required=True)
    parser.add_argument('--node', type=Path, required=True)
    args = parser.parse_args()
    compiler = args.compiler.resolve()
    runtime = Path(os.environ['HIRSEL_CORE_RT_ARCHIVE']).resolve()
    tests = ROOT / 'core/programs/runner/tests'
    with tempfile.TemporaryDirectory(prefix='hirsel-sdk-room-') as directory:
        work = Path(directory)
        manifest = inputs(ROOT, tests=True, package='runner')
        manifest['packages'][-1]['sources'].append({
            'file': str(tests / 'client_room.hirsel'), 'modules': ['runner'], 'signatures': False})
        package = place_fixture(work / 'fixture', manifest, 'runner@1/runner/room_sdk_main', [])
        executable = work / 'publisher'
        command = [compiler, 'build', *package, '--source-core', '--source-std',
                   '--runtime', runtime, '--store', work / 'store',
                   '--set', 'build.root_limit=1342177280', '-o', executable]
        for capability in ('Tasks', 'Stdout', 'Stdin', 'Clock', 'Random', 'Telemetry',
                           'Net=Listen 127.0.0.0/8 0-65535;Connect 127.0.0.0/8 1-65535'):
            command.extend(['--grant', capability])
        subprocess.run(command, cwd=work, check=True)
        sdk = work / 'sdk'
        subprocess.run([compiler, 'sdk', 'ts', executable, '--set', 'place.n_place=1048576',
                        '--output', sdk], cwd=work, check=True)
        check_kinds(compiler, package, args.node.resolve(), tests, work)
        subprocess.run([args.node.resolve(), tests / 'client_room.mjs', executable, sdk],
                       cwd=work, check=True)


if __name__ == '__main__':
    main()
