"""Run the pinned QNS HTTP/3 case and record its independent wire and file evidence."""

import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile

RUNNER_REV = '6eefc1cd8ee7bf00a31ea902ffbfd420a6b83c2a'
SIMULATOR = (
    'martenseemann/quic-network-simulator'
    '@sha256:6f2ff16e82be32204b789eff2459ebfc23347979fe01713304a39270a889c678'
)
PEER_IMAGES = {
    'quiche': 'cloudflare/quiche-qns@sha256:8e89617262cb43fe2244ed02fe76c00f29fecb4fe0d287e3d41381b29dc9dfec',
    'quinn': 'stammw/quinn-interop@sha256:66fb3e1abbf45208592860c57011099067f9b6f2c3187671967617a127624667',
}
PEER_URLS = {'quiche': 'https://github.com/cloudflare/quiche', 'quinn': 'https://github.com/quinn-rs/quinn'}
ALPN_FIELD = 'tls.handshake.extensions_alpn_str'
FILE_SIZES = [5 * 1024, 10 * 1024, 500 * 1024]


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2) + '\n')


def read_json(path):
    return json.loads(path.read_text()) if path.is_file() else None


def stage_runner(source, dest):
    head = subprocess.check_output(['git', '-C', source, 'rev-parse', 'HEAD'], text=True).strip()
    if head != RUNNER_REV:
        raise ValueError(f'QNS runner is at {head}, expected {RUNNER_REV}')
    archive = subprocess.check_output(['git', '-C', source, 'archive', RUNNER_REV])
    with tarfile.open(fileobj=io.BytesIO(archive)) as files:
        files.extractall(dest, filter='data')
    compose = dest / 'docker-compose.yml'
    text = compose.read_text()
    original = 'image: martenseemann/quic-network-simulator\n'
    if text.count(original) != 1:
        raise ValueError('QNS simulator service changed')
    compose.write_text(text.replace(original, f'image: {SIMULATOR}\n'))


def cell_verdict(peer, case, raw, evidence):
    if not isinstance(raw, dict) or raw.get('servers') != ['hirsel'] or raw.get('clients') != [peer]:
        return 'incomplete', None, 'missing or incorrect QNS server/client identity'
    rows = raw.get('results')
    if not isinstance(rows, list) or len(rows) != 1 or not isinstance(rows[0], list):
        return 'incomplete', None, 'missing or invalid QNS result row'
    cells = [cell for cell in rows[0] if isinstance(cell, dict) and cell.get('name') == case]
    if len(cells) != 1:
        return 'incomplete', None, 'missing or duplicate QNS case'
    result = cells[0].get('result')
    if result == 'failed':
        return 'failed', result, 'QNS reported a failed case'
    if result != 'succeeded':
        return 'incomplete', result, f'QNS case result was {result!r}'
    if not evidence or not evidence['alpn']:
        return 'incomplete', result, 'missing server TLS EncryptedExtensions ALPN'
    if evidence['alpn'] != ['h3']:
        return 'failed', result, f'unexpected server ALPN {evidence["alpn"]!r}'
    transfers = evidence['transfers']
    if sorted(file['sent']['bytes'] for file in transfers) != FILE_SIZES:
        return 'incomplete', result, 'missing QNS transfer receipts'
    if any(file['sent'] != file['received'] for file in transfers):
        return 'failed', result, 'download size or SHA-256 differs from the fixture'
    return 'succeeded', result, None


def qualify(args, peers, scratch, build_image):
    summary = {'mode': 'interop', 'runner': RUNNER_REV, 'simulator': SIMULATOR, 'cells': []}
    for peer in peers:
        summary['cells'].append({
            'server': 'hirsel', 'peer': peer, 'image': PEER_IMAGES[peer], 'case': args.cases,
            'verdict': 'incomplete', 'runner_result': None, 'runner_json': None, 'evidence': None,
        })

    runner = scratch / 'runner'
    try:
        engine = subprocess.check_output(['docker', 'version', '--format', '{{.Server.Version}}'],
                                         text=True).strip()
        summary['docker_engine'] = engine
        match = re.match(r'(\d+)\.(\d+)\.', engine)
        if not match or tuple(map(int, match.groups())) < (28, 1):
            raise ValueError(f'QNS simulator interface_name requires Docker Engine >= 28.1, found {engine}')
        version = subprocess.check_output(['tshark', '--version'], text=True).splitlines()[0]
        match = re.search(r'\b(\d+)\.(\d+)\.\d+\b', version)
        if not match or tuple(map(int, match.groups())) < (4, 5):
            raise ValueError(f'QNS requires tshark >= 4.5, found {version}')
        summary['tshark'] = version
        subprocess.run(['editcap', '--version'], check=True, stdout=subprocess.DEVNULL)
        stage_runner(args.qns_runner.resolve(), runner)
        subprocess.run(['docker', 'pull', SIMULATOR], check=True)
        build_image(args, scratch)
    except (OSError, ValueError, subprocess.SubprocessError, SystemExit) as exc:
        for cell in summary['cells']:
            cell['reason'] = f'QNS setup: {exc}'
    else:
        for cell in summary['cells']:
            try:
                run_cell(cell, args.image_tag, runner, scratch)
            except (OSError, ValueError, subprocess.SubprocessError) as exc:
                cell['reason'] = str(exc)

    args.json_out.parent.mkdir(parents=True, exist_ok=True)
    write_json(args.json_out, summary)
    for cell in summary['cells']:
        print(f'QNS external hirsel/{cell["peer"]}/{cell["case"]}: {cell["verdict"]}'
              + (f' ({cell["reason"]})' if cell['reason'] else ''), flush=True)
    return int(any(cell['verdict'] != 'succeeded' for cell in summary['cells']))


def run_cell(cell, tag, runner, scratch):
    peer = cell['peer']
    try:
        subprocess.run(['docker', 'pull', cell['image']], check=True)
    except subprocess.CalledProcessError:
        cell['reason'] = f'could not pull the pinned {peer} HTTP/3 client image {cell["image"]}'
        return

    cell_dir = scratch / peer
    cell_dir.mkdir()
    # The upstream runner names its containers explicitly. Refuse an occupied
    # name before running so its docker cp cannot read another job's logs.
    names = subprocess.check_output(['docker', 'ps', '-a', '--format', '{{.Names}}'], text=True)
    occupied = sorted({'sim', 'server', 'client'}.intersection(names.splitlines()))
    if occupied:
        raise ValueError(f'QNS container names already in use: {", ".join(occupied)}')
    env = os.environ | {
        'COMPOSE_PROJECT_NAME': f'{scratch.name}-{peer}',
        'COMPOSE_ANSI': 'never',
        'COMPOSE_PROGRESS': 'plain',
    }
    try:
        run = subprocess.run(
            [sys.executable, Path(__file__).resolve(), peer, tag, cell_dir],
            cwd=runner, env=env, timeout=300,
        )
        cell['runner_exit'] = run.returncode
    finally:
        # Compose needs nonempty volumes and images even for project teardown.
        cleanup_env = env | {'CLIENT': cell['image'], 'SERVER': tag} | {
            name: str(cell_dir)
            for name in ('CERTS', 'CLIENT_WWW', 'CLIENT_DOWNLOADS', 'SERVER_WWW', 'SERVER_DOWNLOADS')
        }
        subprocess.run(['docker', 'compose', '--env-file', 'empty.env', 'down'],
                       cwd=runner, env=cleanup_env, check=True, timeout=60)

    cell['runner_json'] = read_json(cell_dir / 'runner.json')
    cell['evidence'] = read_json(cell_dir / 'evidence.json')
    cell['verdict'], cell['runner_result'], cell['reason'] = cell_verdict(
        peer, cell['case'], cell['runner_json'], cell['evidence'],
    )


def file_receipt(path):
    if not path.is_file():
        return None
    with path.open('rb') as file:
        return {'bytes': path.stat().st_size, 'sha256': hashlib.file_digest(file, 'sha256').hexdigest()}


def run_pinned_case(peer, server_image, out):
    # This subprocess runs from the exact exported QNS tree.
    sys.path.insert(0, os.getcwd())
    from interop import InteropRunner
    from testcases_quic import TestCaseHTTP3
    from trace import Direction

    class RecordedHTTP3(TestCaseHTTP3):
        def check(self):
            result = super().check()
            frames = self._client_trace().get_fields(
                fields=[ALPN_FIELD], direction=Direction.FROM_SERVER,
                display_filter=f'tls.handshake.type == 8 && {ALPN_FIELD}',
            )
            write_json(out / 'evidence.json', {
                'alpn': sorted({value for frame in frames for value in frame.get_all(ALPN_FIELD)}),
                'transfers': [
                    {
                        'name': name,
                        'sent': file_receipt(Path(self.server_www_dir()) / name),
                        'received': file_receipt(Path(self.client_download_dir()) / name),
                    }
                    for name in self._files
                ],
            })
            return result

    return InteropRunner(
        implementations={
            'hirsel': {'image': server_image, 'url': 'https://github.com/hirsel-lang/hirsel'},
            peer: {'image': PEER_IMAGES[peer], 'url': PEER_URLS[peer]},
        },
        client_server_pairs=[(peer, 'hirsel')],
        tests=[RecordedHTTP3],
        measurements=[],
        output=str(out / 'runner.json'),
        markdown=False,
        debug=True,
        log_dir=str(out / 'logs'),
    ).run()


if __name__ == '__main__':
    raise SystemExit(run_pinned_case(sys.argv[1], sys.argv[2], Path(sys.argv[3])))
