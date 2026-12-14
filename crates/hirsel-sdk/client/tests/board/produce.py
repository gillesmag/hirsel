#!/usr/bin/env python3
"""Serve `board.hirsel` with a kit's `hirsel`, run the board laws against it and write `BOARD_OBSERVED`.

Everything lives in one temporary directory; the dev session is stopped and its process group checked gone
before the directory is removed.
"""
import argparse
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

BOARD = Path(__file__).resolve().parent
CLIENT = BOARD.parents[1]
LISTEN = re.compile(r'hirsel dev listen service=public address=(\S+) place=board')
KEY = '''const {generateKeyPairSync} = require('node:crypto');
const jwk = generateKeyPairSync('ed25519').privateKey.export({format: 'jwk'});
process.stdout.write(JSON.stringify(jwk));'''


def issuer(node, package):
    jwk = json.loads(subprocess.check_output([node, '-e', KEY]))
    path = package / '.dev-issuer.jwk'
    path.write_text(json.dumps({'kty': 'OKP', 'crv': 'Ed25519', 'x': jwk['x'], 'd': jwk['d']}))
    path.chmod(0o600)
    return json.dumps({'keys': [{'kty': 'OKP', 'crv': 'Ed25519', 'kid': 'local', 'alg': 'EdDSA', 'x': jwk['x']}]})


def stage(hirsel, package, work, node_modules):
    root = work / 'stage'
    root.mkdir()
    subprocess.run([hirsel, 'sdk', 'ts', package], cwd=root, check=True, timeout=600)
    sdk = root / 'sdk'
    shutil.move(sdk / 'client', root / 'client')
    # The laws run this tree's client runtime (the local feed included) under the kit's compiler and Runner.
    shutil.copytree(CLIENT / 'dist', root / 'client', dirs_exist_ok=True)
    shutil.move(sdk / 'main', root / 'generated')
    shutil.copytree(BOARD, root / 'tests/board', ignore=shutil.ignore_patterns('*.hirsel', '*.hcfg', '*.py'))
    (root / 'package.json').write_text('{"private":true,"type":"module"}')
    (root / 'node_modules').symlink_to(node_modules)
    return root


def serve(hirsel, platform, package, jwks, log):
    out = log.open('w')
    dev = subprocess.Popen([hirsel, 'dev', '.', '--fresh', '--no-reload', '--platform-host', platform, '--', '--jwks',
                            jwks], cwd=package, stdout=out, stderr=subprocess.STDOUT, start_new_session=True)
    limit = time.monotonic() + 600
    while time.monotonic() < limit:
        found = LISTEN.search(log.read_text())
        if found:
            return dev, f'ws://{found.group(1)}/hirsel'
        if dev.poll() is not None:
            break
        time.sleep(0.2)
    raise SystemExit(f'DevNotListening\n{log.read_text()}')


def group_alive(pgid):
    try:
        os.killpg(pgid, 0)
        return True
    except ProcessLookupError:
        return False


def shut(hirsel, package, dev):
    subprocess.run([hirsel, 'dev', 'stop', package], stdout=subprocess.DEVNULL, timeout=120)
    try:
        dev.wait(timeout=30)
    except subprocess.TimeoutExpired:
        pass
    limit = time.monotonic() + 10
    while group_alive(dev.pid) and time.monotonic() < limit:
        time.sleep(0.2)
    if group_alive(dev.pid):
        os.killpg(dev.pid, signal.SIGKILL)
        time.sleep(0.5)
    if group_alive(dev.pid):
        raise SystemExit(f'StrayProcesses pgid={dev.pid}')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--hirsel', required=True, type=Path, help="the kit's hirsel binary")
    p.add_argument('--platform-host', required=True, type=Path, help="the kit's platform_main binary")
    p.add_argument('--node-modules', required=True, type=Path, help='a node_modules holding typescript and @types/node')
    p.add_argument('--observed', required=True, type=Path, help='where to write the BOARD_OBSERVED JSONL records')
    p.add_argument('--node', default='node')
    a = p.parse_args()
    hirsel, platform = a.hirsel.resolve(), a.platform_host.resolve()
    observed = a.observed.resolve()
    with tempfile.TemporaryDirectory(prefix='local-board-') as tmp:
        work = Path(tmp)
        package = work / 'board'
        package.mkdir()
        shutil.copy(BOARD / 'board.hirsel', package / 'main.hirsel')
        shutil.copy(BOARD / 'board.hcfg', package / 'hirsel.hcfg')
        jwks = issuer(a.node, package)
        root = stage(hirsel, package, work, a.node_modules.resolve())
        subprocess.run([a.node, root / 'node_modules/typescript/bin/tsc', '-p', 'tests/board/tsconfig.json'],
                       cwd=root, check=True, timeout=300)
        dev, url = serve(hirsel, platform, package, jwks, work / 'dev.log')
        try:
            subprocess.run([hirsel, 'dev', 'checkpoint', 'empty', package], stdout=subprocess.DEVNULL, check=True,
                           timeout=120)
            state = work / 'installs'
            state.mkdir()
            place = {'hirsel': str(hirsel), 'board': str(package), 'url': url, 'sdk': str(root / 'generated'),
                     'state': str(state)}
            env = {**os.environ, 'BOARD_PLACE': json.dumps(place), 'BOARD_OBSERVED': str(observed)}
            laws = subprocess.run([a.node, '--test', '--test-concurrency=1', 'tests/board/board.test.ts'], cwd=root,
                                  env=env, timeout=1800)
        finally:
            shut(hirsel, package, dev)
    records = observed.read_text().splitlines() if observed.exists() else []
    print(f'BOARD_OBSERVED={observed} records={len(records)}')
    return laws.returncode


if __name__ == '__main__':
    sys.exit(main())
