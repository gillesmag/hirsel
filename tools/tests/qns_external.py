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
# Each cell runs the runner's `http3` case; `goaway` serves one 1 MiB file from a server that
# starts its GOAWAY drain when it accepts the request (run_endpoint.sh's SERVER_PARAMS=goaway).
FILE_SIZES = {'http3': [5 * 1024, 10 * 1024, 500 * 1024], 'goaway': [1024 * 1024]}
RUNNER_CASE = 'http3'
H3_GOAWAY = 0x07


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
    cells = [cell for cell in rows[0] if isinstance(cell, dict) and cell.get('name') == RUNNER_CASE]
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
    if sorted(file['sent']['bytes'] for file in transfers) != FILE_SIZES[case]:
        return 'incomplete', result, 'missing QNS transfer receipts'
    if any(file['sent'] != file['received'] for file in transfers):
        return 'failed', result, 'download size or SHA-256 differs from the fixture'
    if case == 'goaway':
        return goaway_verdict(result, evidence['goaway'], evidence['requests'])
    return 'succeeded', result, None


def goaway_verdict(result, goaways, requests):
    """RFC 9114 §5.2: the server's GOAWAY IDs never increase, and the last one is the first
    request stream it did not accept: the one after every request the client sent, since the
    drain starts only once a request is accepted and every file arrived."""
    if not requests:
        return 'incomplete', result, 'no client request stream in the trace'
    if not goaways:
        return 'failed', result, 'the server sent no GOAWAY'
    if any(later > earlier for earlier, later in zip(goaways, goaways[1:])):
        return 'failed', result, f'GOAWAY IDs increased: {goaways}'
    expected = max(requests) + 4
    if goaways[-1] != expected:
        return 'failed', result, f'last GOAWAY({goaways[-1]}), expected GOAWAY({expected}) after requests {requests}'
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
            [sys.executable, Path(__file__).resolve(), peer, tag, cell_dir, cell['case']],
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


def number(text):
    """An integer tshark printed in decimal or as 0x-prefixed hex."""
    return int(text, 16) if text.startswith('0x') else int(text)


def varint(data):
    """A QUIC variable-length integer (RFC 9000 §16) at the start of `data`."""
    value = data[0] & 0x3F
    for byte in data[1:1 << (data[0] >> 6)]:
        value = (value << 8) | byte
    return value


def field_values(node, name):
    """Every value of tshark JSON field `name` under `node`, in document order."""
    if isinstance(node, dict):
        for key, value in node.items():
            if key == name:
                yield from value if isinstance(value, list) else [value]
            else:
                yield from field_values(value, name)
    elif isinstance(node, list):
        for value in node:
            yield from field_values(value, name)


def h3_frames(node):
    """Each HTTP/3 frame (type, payload bytes) under `node`, in document order."""
    if isinstance(node, dict):
        if 'http3.frame_type' in node:
            payload = node.get('http3.frame_payload', '')
            yield number(node['http3.frame_type']), bytes.fromhex(payload.replace(':', ''))
        for value in node.values():
            yield from h3_frames(value)
    elif isinstance(node, list):
        for value in node:
            yield from h3_frames(value)


def decoded_packets(pcap, keylog, display_filter):
    """The decrypted packets of `pcap` matching `display_filter`, HTTP/3 dissection on."""
    cmd = ['tshark', '-n', '-r', pcap]
    if keylog:
        cmd += ['-o', f'tls.keylog_file:{keylog}']
    cmd += ['-d', 'udp.port==443,quic', '-Y', display_filter, '-T', 'json']
    return json.loads(subprocess.run(cmd, stdout=subprocess.PIPE, check=True).stdout or '[]')


def goaway_evidence(pcap, keylog):
    """The server's GOAWAY IDs and the client's request stream IDs, from the client-side trace."""
    server = 'ip.src==193.167.100.100 || ipv6.src==fd00:cafe:cafe:100::100'
    goaways = [
        varint(payload)
        for packet in decoded_packets(pcap, keylog, f'({server}) && http3.frame_type == {H3_GOAWAY}')
        for frame_type, payload in h3_frames(packet)
        if frame_type == H3_GOAWAY
    ]
    client = 'ip.src==193.167.0.100 || ipv6.src==fd00:cafe:cafe:0::100'
    requests = sorted({
        number(stream)
        for packet in decoded_packets(pcap, keylog, f'({client}) && quic.stream.stream_id')
        for stream in field_values(packet, 'quic.stream.stream_id')
        if number(stream) % 4 == 0
    })
    return goaways, requests


def run_pinned_case(peer, server_image, out, case):
    # This subprocess runs from the exact exported QNS tree.
    sys.path.insert(0, os.getcwd())
    from interop import InteropRunner
    from testcases_quic import TestCaseHTTP3
    from trace import Direction

    class RecordedHTTP3(TestCaseHTTP3):
        def get_paths_raw(self):
            if case == 'http3':
                return super().get_paths_raw()
            self._files = [self._generate_random_file(FILE_SIZES[case][0])]
            return self._files

        @staticmethod
        def additional_envs():
            return ['SERVER_PARAMS=goaway'] if case == 'goaway' else []

        def check(self):
            result = super().check()
            trace = self._client_trace()
            frames = trace.get_fields(
                fields=[ALPN_FIELD], direction=Direction.FROM_SERVER,
                display_filter=f'tls.handshake.type == 8 && {ALPN_FIELD}',
            )
            goaways, requests = (goaway_evidence(trace._filename, self._keylog_file())
                                 if case == 'goaway' else (None, None))
            write_json(out / 'evidence.json', {
                'goaway': goaways,
                'requests': requests,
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
    raise SystemExit(run_pinned_case(sys.argv[1], sys.argv[2], Path(sys.argv[3]), sys.argv[4]))
