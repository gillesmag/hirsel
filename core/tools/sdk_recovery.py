#!/usr/bin/env python3
"""Run disk-backed SDK recovery laws over loopback."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from std_native import ROOT, source_manifest
from store_tests import place_fixture


def dev_reload(compiler, node, tests, browser=None, platform_host=None):
    sys.path.insert(0, str(ROOT / 'tools/tests'))
    from wire_process import stop_process

    with tempfile.TemporaryDirectory(prefix='hirsel-sdk-reload-') as tmp:
        work = Path(tmp)
        place = work / 'board'
        place.mkdir()
        (work / 'hirsel.hcfg').write_text('''pkg_v1.Workspace(
    members: ["board"],
    dev: Some([("board", DevPlace(sdk: Some([Ts("sdk/board")])))]),
)
''')
        (place / 'hirsel.hcfg').write_text('''pkg_v1.Package(
    name: "local/board",
    version: "1.0.0",
    min_hirsel: "0.5.0",
    charge: ChargeV1,
    sources: [("main.hirsel", "main"), ("ingress_fixture.hirsel", "ingress_fixture")],
    dependencies: [
        ("std", Toolchain(package: "std", major: 1, authority: [])),
        ("store", Toolchain(package: "store", major: 1, authority: [])),
        ("runner", Toolchain(package: "runner", major: 1, authority: [])),
    ],
    program: Some(Program(exports: Some([("replay", Export(role: Replay, function: "replay"))]))),
)
''')
        source = place / 'main.hirsel'
        shutil.copyfile(tests / 'client_reload_place.hirsel', source)
        shutil.copyfile(tests.parent / 'fixtures/ingress.hirsel', place / 'ingress_fixture.hirsel')
        command = [compiler, 'dev', '.', '--member', 'board', '--backend', 'cranelift',
                   '--set', 'place.n_place=1048576', '--json']
        if platform_host is not None:
            command.extend(['--platform-host', platform_host.resolve()])
        command.extend(['--', '--origin', '{origin}'])
        dev = subprocess.Popen(command, cwd=work, stdout=subprocess.PIPE, text=True)
        try:
            for line in dev.stdout:
                print(line, end='', flush=True)
                data = json.loads(line).get('payload', {})
                if data.get('state') in ('Failed', 'SdkFailed', 'RestartFailed'):
                    raise AssertionError(data)
                if data.get('service') == 'public':
                    port = data['address'].rsplit(':', 1)[1]
                    break
            else:
                raise AssertionError(f'dev exited before listening: {dev.wait()}')
            script = 'client_browser_reload.mjs' if browser else 'client_reload.mjs'
            subprocess.run([node, tests / script, port, work / 'sdk/board', source, *(browser or ())],
                           cwd=work, check=True)
        finally:
            stop_process(dev)
            print(dev.stdout.read(), end='')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--compiler', type=Path, required=True)
    parser.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    parser.add_argument('--node', type=Path, required=True)
    parser.add_argument('--backend', choices=['cranelift', 'llvm'], default='cranelift')
    parser.add_argument('--exact', help='run one named client recovery law')
    parser.add_argument('--case', choices=['dev_reload', 'chromium_reload'],
                        help='run a dev reload law with an installed --compiler')
    parser.add_argument('--platform-host', type=Path, help='platform host for a test installation without an embedded host')
    parser.add_argument('--playwright', type=Path, help='path to the Playwright node package for chromium_reload')
    parser.add_argument('--chrome', type=Path,
                        default=Path.home() / '.local/share/hirsel-browser/current/chrome')
    args = parser.parse_args()
    compiler = args.compiler.resolve()
    tests = ROOT / 'core/programs/runner/tests'
    if args.case:
        browser = None
        if args.case == 'chromium_reload':
            if not args.playwright or not (args.playwright / 'package.json').is_file():
                parser.error('chromium_reload requires --playwright pointing to the Playwright node package')
            if not args.chrome.is_file():
                parser.error('chromium_reload requires the Chrome for Testing binary')
            browser = (args.playwright.resolve(), args.chrome.absolute())
        dev_reload(compiler, args.node.resolve(), tests, browser, args.platform_host)
        return
    if args.runtime is None:
        parser.error('pass --runtime or set HIRSEL_CORE_RT_ARCHIVE')
    with tempfile.TemporaryDirectory(prefix='hirsel-sdk-recovery-') as tmp:
        work = Path(tmp)
        corpus = source_manifest(ROOT, 'runner', ['runner'], tests / 'client_recovery_place.hirsel')
        corpus['packages'][-1]['sources'].append(
            {'file': str(tests.parent / 'fixtures/ingress.hirsel'),
             'modules': ['ingress_fixture'], 'signatures': False})
        package = place_fixture(work / 'fixture', corpus, 'runner@1/runner/recovery_main',
                                [('replay', 'runner', 'recovery_replay')])
        executable = work / 'place'
        command = [compiler, 'build', *package, '--source-core', '--source-std',
                   '--backend', args.backend, '--runtime', args.runtime.resolve(),
                   '--set', 'build.root_limit=268435456', '--dir', work, '-o', executable]
        if args.exact is None:
            command.extend(['--store', work / 'compiler'])
        for capability in ('Clock', 'Random', 'Tasks', 'Stdin', 'Stdout', 'Telemetry',
                           'Net=Listen 127.0.0.0/8 0-65535'):
            command.extend(['--grant', capability])
        subprocess.run(command, cwd=work, check=True)
        sdk = work / 'sdk'
        subprocess.run([compiler, 'sdk', 'ts', executable, '--set', 'place.n_place=1048576', '--output', sdk],
                       cwd=work, check=True)
        partner = tests / 'client.mjs'
        program = f'import {{recoveryLaws}} from {json.dumps(partner.as_uri())}; await recoveryLaws(...process.argv.slice(1));'
        invocation = [args.node.resolve(), '--input-type=module', '--eval', program, compiler, executable, sdk]
        if args.exact is not None:
            invocation.append(args.exact)
        subprocess.run(invocation, cwd=work, check=True)


if __name__ == '__main__':
    main()
