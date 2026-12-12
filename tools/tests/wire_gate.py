#!/usr/bin/env python3
"""Build the wire fixtures (echo, finish, session, migration) and run their loopback
checks: echo, client, idle, session Close, half-close and the migration dry-run
conflict. The first failing step ends the gate."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
TESTS = ROOT / 'tools/tests'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    install = os.environ.get('HIRSEL_PLACE_TEST_INSTALL')
    parser.add_argument('--compiler', type=Path, required=not install, default=Path(install) / 'hirsel' if install else None,
                        help='hirsel executable (installed toolchain for cli_dev_restores_subscription)')
    parser.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    parser.add_argument('--backend', choices=['cranelift', 'llvm'], default='cranelift')
    parser.add_argument('--fault-install', type=Path, default=os.environ.get('HIRSEL_WIRE_FAULT_INSTALL'))
    parser.add_argument('--case', choices=['resend_same_p', 'cli_mcp_lost_reply', 'cli_dev_restores_subscription'])
    args = parser.parse_args()
    if args.runtime is None and args.case != 'cli_dev_restores_subscription':
        parser.error('pass --runtime or set HIRSEL_CORE_RT_ARCHIVE')
    if args.fault_install is None and args.case != 'cli_dev_restores_subscription':
        parser.error('pass --fault-install or set HIRSEL_WIRE_FAULT_INSTALL')
    compiler = args.compiler.resolve()
    runtime = str(args.runtime.resolve()) if args.runtime else None
    with tempfile.TemporaryDirectory(prefix='wire-gate-') as tmp:
        out = Path(tmp)

        def fixture(name):
            return str(out / f'{name}-{args.backend}')

        build = [sys.executable, str(TESTS / 'wire_build.py'), '--compiler', str(compiler),
                 '--runtime', runtime, '--backend', args.backend, '--output', str(out)]
        admission = [sys.executable, str(TESTS / 'wire_admission.py'), '--compiler', str(compiler)]
        if runtime is not None:
            admission += ['--runtime', runtime]
        if args.fault_install:
            build += ['--fault-install', str(args.fault_install.resolve())]
        if args.case:
            report = out / 'case.json'
            command = admission + ['--case', args.case, '--report', str(report)]
            receipt = dict(case=args.case, verdict='fail', checkpoint='build the selected fixture',
                           backend=args.backend)
            try:
                if args.case in ('resend_same_p', 'cli_mcp_lost_reply'):
                    subprocess.run(build + ['--admission-only'], cwd=ROOT, check=True)
                    command += ['--server', fixture('admission')]
                receipt['checkpoint'] = 'admission assertions'
                result = subprocess.run(command, cwd=ROOT)
                rows = json.loads(report.read_text()) if report.exists() else None
                receipt['expected'] = [{'law': args.case, 'passed': True}]
                receipt['observed'] = rows
                if result.returncode:
                    return result.returncode
                if rows != receipt['expected']:
                    raise ValueError(f'expected exactly one executed {args.case} case: {rows}')
                receipt.update(verdict='pass', checkpoint='assertions complete')
                return 0
            finally:
                print('HIRSEL_SCENARIO ' + json.dumps(receipt), flush=True)
        steps = [
            ('build echo/finish', build),
            ('build session', build + ['--session-only']),
            ('build migration', build + ['--migration-only']),
            ('wsock echo', [sys.executable, str(TESTS / 'wire_wsock.py'), '--echo', fixture('main'),
                            '--client', fixture('client_probe'), '--idle-echo', fixture('idle_probe')]),
            ('wsock session', [sys.executable, str(TESTS / 'wire_wsock.py'), '--session', fixture('session'),
                               '--idle-session', fixture('session-idle')]),
            ('finish', [sys.executable, str(TESTS / 'wire_finish.py'), '--probe', fixture('finish')]),
            ('migration dry-run', admission + ['--case', 'cli_dry_run_conflict', '--server', fixture('migration')]),
        ]
        for name, command in steps:
            print(f'WIRE GATE {name}', flush=True)
            if subprocess.run(command, cwd=ROOT).returncode:
                print(f'WIRE GATE {name}: FAILED', flush=True)
                return 1
    print('WIRE GATE: PASS', flush=True)
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
