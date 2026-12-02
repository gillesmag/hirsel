#!/usr/bin/env python3
"""Run h2spec in strict mode against the Edge Front's HTTP/2 path and require every case.

The fixture is core/programs/wire/h2spec.hirsel: the TLS edge (ALPN h2, http/1.1) for
`localhost` on 127.0.0.1, handing connections to a Front group whose Place serves `GET /`
and `POST /`. h2spec (summerwind/h2spec 2.6.0, pinned by sha256 as //tools/buck2:h2spec) is the
oracle: the gate passes only when its strict run reports every case passed, none failed or skipped.
"""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ElementTree

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools/tests'))
from wire_process import start_listening, stop_process

# h2spec 2.6.0 in strict mode (pinned as //tools/buck2:h2spec): RFC 9113 generic and section
# cases plus RFC 7541.
STRICT_CASES = 147


def build(compiler, runtime, cc, output):
    command = [str(compiler), 'build', str(ROOT / 'core/programs/wire'), '--libraries', str(ROOT / 'core'),
               '--source-core', '--store', str(output / 'store'), '--entry', 'hirsel.ai/wire@1/h2spec/serve',
               '--backend', 'cranelift', '--runtime', str(runtime), '--set', 'build.root_limit=268435456',
               '--grant', 'Stdout', '--grant', 'Stderr', '--grant', 'Clock', '--grant', 'Random',
               '--grant', 'Tasks', '--grant', 'Net=Listen 127.0.0.0/8 0-65535', '-o', str(output / 'h2spec-serve')]
    if cc:
        command += ['--cc', str(cc)]
    result = subprocess.run(command, cwd=ROOT, capture_output=True, text=True)
    if result.returncode or not (output / 'h2spec-serve').is_file():
        print(result.stdout + result.stderr)
        raise SystemExit('H2SPEC GATE build: FAILED')
    return output / 'h2spec-serve'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--compiler', type=Path, required=True)
    parser.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    parser.add_argument('--cc', type=Path, default=ROOT / 'tools/buck2/toolchains/llvm-files/bin/hirsel-clang')
    parser.add_argument('--h2spec', type=Path, default=os.environ.get('HIRSEL_H2SPEC'))
    args = parser.parse_args()
    if args.runtime is None:
        parser.error('pass --runtime or set HIRSEL_CORE_RT_ARCHIVE')
    if args.h2spec is None:
        parser.error('pass --h2spec or set HIRSEL_H2SPEC (//tools/buck2:h2spec[h2spec])')
    with tempfile.TemporaryDirectory(prefix='h2spec-gate-') as tmp:
        out = Path(tmp)
        h2spec = args.h2spec.resolve()
        server = build(args.compiler.resolve(), args.runtime.resolve(),
                       args.cc.resolve() if args.cc.exists() else None, out)
        process, port = start_listening(server, stderr=subprocess.DEVNULL)
        try:
            report = out / 'junit.xml'
            # The 2.6.0 release binary is Go 1.12, which offers TLS 1.3 only on request.
            env = dict(os.environ, GODEBUG='tls13=1')
            run = subprocess.run([str(h2spec), '--strict', '-t', '-k', '-h', 'localhost', '-p', str(port),
                                  '-o', '5', '-j', str(report)], env=env, capture_output=True, text=True)
        finally:
            stop_process(process)
        print(run.stdout[-4000:])
        if not report.is_file():
            print(run.stderr)
            print('H2SPEC GATE: FAILED (no report)')
            return 1
        suites = ElementTree.parse(report).getroot()
        total = failed = skipped = 0
        for suite in suites.iter('testsuite'):
            total += int(suite.get('tests', 0))
            failed += int(suite.get('failures', 0)) + int(suite.get('errors', 0))
            skipped += int(suite.get('skipped', 0))
        passed = total - failed - skipped
        print(f'H2SPEC GATE: {passed}/{STRICT_CASES} strict passed, {failed} failed, {skipped} skipped')
        if total != STRICT_CASES or failed or skipped:
            print('H2SPEC GATE: FAILED')
            return 1
    print('H2SPEC GATE: PASS')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
