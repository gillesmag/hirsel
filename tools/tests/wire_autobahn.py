#!/usr/bin/env python3
"""Run the Autobahn fuzzingclient (sections 1-7 and 9) against the wsock echo endpoint.

The oracle is the pinned independent suite's own per-case verdicts: every case's
`behavior` and `behaviorClose` must be OK or INFORMATIONAL (no FAILED, NON-STRICT or
UNIMPLEMENTED), and every requested case pattern must produce at least one verdict.
With --compiler, the script builds the LLVM echo from this checkout first (as
//:core-wire-autobahn does); --echo runs an echo built elsewhere.
"""
import argparse
from collections import Counter
from fnmatch import fnmatchcase
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from wire_process import in_docker_loopback, start_listening, stop_process
from wire_wsock import wait_ready

TESTS = Path(__file__).resolve().parent
IMAGE = 'crossbario/autobahn-testsuite@sha256:519915fb568b04c9383f70a1c405ae3ff44ab9e35835b085239c258b6fac3074'
PASSING = ('OK', 'INFORMATIONAL')
# Each invocation stays bounded: the large UTF-8 section is split in two.
FULL = [
    ['1.*', '2.*', '3.*', '4.*', '5.*'],
    [f'6.{i}.*' for i in range(1, 12)],
    [f'6.{i}.*' for i in range(12, 24)],
    ['7.*'], ['9.*'],
]
FIELDS = ['id', 'description', 'behavior', 'behaviorClose', 'result', 'expected', 'received',
          'expectedClose', 'receivedClose', 'remoteCloseCode', 'wasClean', 'duration']


def run_group(port, group, cases, resume, network):
    group.mkdir(exist_ok=True)
    (group/'config.json').write_text(json.dumps({
        'outdir': '/reports/results',
        # The wsock server requires the current wire revision's subprotocol offer.
        'servers': [{'url': f'ws://127.0.0.1:{port}/hirsel', 'agent': 'Hirsel-W2', 'protocols': ['hirsel.12']}],
        'cases': cases, 'exclude-cases': [], 'exclude-agent-cases': {},
    }))
    if resume and (group/'results/index.json').is_file():
        print(f'RETAIN {cases}', flush=True)
    else:
        print(f'START {cases}', flush=True)
        name = f'wire-autobahn-{os.getpid()}-{group.name}'
        try:
            with (group/'suite.log').open('wb') as log:
                done = subprocess.run([
                    'docker', 'run', '--rm', '--name', name, '--network', network,
                    '--cpuset-cpus', '0-1', '--memory', '2g', '--user', f'{os.getuid()}:{os.getgid()}',
                    '-v', f'{group}:/reports', IMAGE,
                    'wstest', '-m', 'fuzzingclient', '-s', '/reports/config.json',
                ], stdout=log, stderr=subprocess.STDOUT)
            assert done.returncode == 0, (cases, done.returncode, (group/'suite.log').read_text()[-4000:])
        finally:
            # Docker clients can leave a container alive after interruption.
            running = subprocess.run(['docker', 'container', 'inspect', name],
                                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            if running.returncode == 0:
                subprocess.run(['docker', 'stop', name], check=True, stdout=subprocess.DEVNULL)
    found = []
    for file in sorted((group/'results').glob('*.json')):
        result = json.loads(file.read_text())
        if isinstance(result, dict) and 'behavior' in result:
            found.append({key: result.get(key) for key in FIELDS} | {'report': f'{group.name}/results/{file.name}'})
    # A pattern that selected nothing is a red run, not a pass.
    empty = [pattern for pattern in cases if not any(fnmatchcase(row['id'], pattern) for row in found)]
    log = group/'suite.log'
    assert not empty, (f'zero suite verdicts for {empty}', log.read_text()[-4000:] if log.is_file() else None)
    # Keep the JSON verdicts; the rendered HTML wire logs add no evidence.
    for file in (group/'results').glob('*.html'):
        file.unlink()
    return found


def run(echo, reports, groups, resume):
    # Inside in_docker_loopback the suite joins the anchor's loopback-only namespace;
    # a manual --echo run without it shares the host's.
    network = os.environ.get('HIRSEL_WIRE_DOCKER_NETWORK', 'host')
    summary = []
    with (reports/'endpoint.stderr').open('wb') as errors:
        endpoint, port = start_listening(echo, stderr=errors)
        try:
            wait_ready(endpoint, port)
            for index, cases in enumerate(groups):
                found = run_group(port, reports/str(index), cases, resume, network)
                summary.extend(found)
                (reports/'summary.json').write_text(json.dumps(summary, indent=2)+'\n')
                print(f'FINISH {cases}: {len(found)} cases, {dict(Counter(r["behavior"] for r in found))}', flush=True)
        finally:
            stop_process(endpoint)
    failing = [r for r in summary if r['behavior'] not in PASSING or r['behaviorClose'] not in PASSING]
    for row in failing:
        print('FAILING', json.dumps({key: row[key] for key in [
            'id', 'behavior', 'behaviorClose', 'result', 'expected', 'received',
            'expectedClose', 'receivedClose', 'remoteCloseCode', 'report']}), flush=True)
    print(f'TOTAL {len(summary)} cases, behavior {dict(Counter(r["behavior"] for r in summary))}, '
          f'close {dict(Counter(r["behaviorClose"] for r in summary))}', flush=True)
    return int(bool(failing))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument('--echo', type=Path, help='a built echo/main executable')
    source.add_argument('--compiler', type=Path, help='build the LLVM echo with this hirsel first')
    parser.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    parser.add_argument('--reports', type=Path, help='keep reports here (default: a removed temporary directory)')
    parser.add_argument('--cases', action='append', help='suite case patterns; default sections 1-7 and 9')
    parser.add_argument('--resume', action='store_true', help='retain completed groups in --reports')
    args = parser.parse_args()
    if args.compiler and args.runtime is None:
        parser.error('pass --runtime or set HIRSEL_CORE_RT_ARCHIVE')
    if args.resume and not args.reports:
        parser.error('--resume needs --reports')
    groups = [args.cases] if args.cases else FULL
    with tempfile.TemporaryDirectory(prefix='wire-autobahn-') as tmp:
        reports = (args.reports or Path(tmp)/'reports').resolve()
        reports.mkdir(parents=True, exist_ok=True)
        echo = args.echo
        if args.compiler:
            built = subprocess.run([sys.executable, str(TESTS/'wire_build.py'), '--compiler', str(args.compiler),
                                    '--runtime', str(args.runtime), '--backend', 'llvm', '--output', tmp])
            if built.returncode:
                print('WIRE AUTOBAHN build: FAILED', flush=True)
                return 1
            echo = Path(tmp)/'main-llvm'
            # The gate owns its network namespace (HIRSEL_TEST_OWNS_NETNS): run the echo and
            # the suite in a private loopback namespace, never beside host loopback probes.
            cases = [arg for pattern in args.cases or [] for arg in ('--cases', pattern)]
            return in_docker_loopback(IMAGE, [str(TESTS/'wire_autobahn.py'),'--echo', str(echo), '--reports', str(reports), *cases])
        return run(echo.resolve(), reports, groups, args.resume)


if __name__ == '__main__':
    raise SystemExit(main())
