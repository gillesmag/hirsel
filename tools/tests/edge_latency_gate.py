#!/usr/bin/env python3
"""Edge Front 168-ESM-module cold/warm latency gate (E-latency).

Builds the neutral 168-ES-module fixture (tools/tests/edge_latency_fixture.py), prepares
it with A1 `core/tools/http_assets.py --gzip`, serves it through Hirsel's Edge Front
(`core/programs/wire/edge_latency.hirsel`), and measures real Chromium cold and warm load
latencies over an isolated Linux `ip netns` + `tc netem` 40 ms RTT link with independent
pcap round-trip flight counting.

Targets (40 ms RTT, 0% loss):
  - Cold load: Hirsel p50 <= same-protocol nginx p50 over interleaved pairs
  - Warm load (40 ms RTT, 0% loss): <= 110 ms

Modes:
  - `prep`: offline/CI-safe check (verifies 168-module A1 fixture, pcap flight counter,
    builds `edge_latency` server, starts it on loopback, and verifies TLS 1.3 + asset
    serving with ETag / gzip / immutable headers).
  - `measure`: runs the real Chromium + `netem` 40 ms RTT cold/warm benchmark and prints
    the full JSON + summary report without failing on target thresholds (baseline capture).
  - `gate`: exits 1 for a measured budget miss and 2 for an invalid or unsupported arm.

Timed modes require the pinned `--nginx` peer and `--backend llvm`. Use `--nginx-help`
for the source pins and build command. Use `--json-out` to retain samples and failures.

The `--protocol h3` arm exercises live `runner.serve_edge_h3` (1189b64c) on the same
IP:port as `runner.serve_edge_https` over UDP with `Alt-Svc: h3=":<port>"`.
"""

from __future__ import annotations

import argparse
import base64
from contextlib import ExitStack
from dataclasses import asdict, dataclass
import hashlib
import json
import math
import os
from pathlib import Path
from queue import Empty
import shutil
import socket
import ssl
import statistics
import struct
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools/tests'))
from edge_latency_fixture import MODULE_COUNT, build_fixture  # noqa: E402
from wire_process import read_port, stop_process  # noqa: E402

TARGET_WARM_MS = 110.0
DEFAULT_RTT_MS = 40.0
SERVER_DATA_LIMIT = 2 * 1024**3
SERVER_IP = '10.209.0.1'
CLIENT_IP = '10.209.0.2'
DEFAULT_CHROME = Path.home() / '.local/share/hirsel-browser/current/chrome'
DEFAULT_CHROMEDRIVER = Path.home() / '.local/share/hirsel-browser/current/chromedriver'


@dataclass(frozen=True)
class FlightMetrics:
    total_packets: int
    client_packets: int
    server_packets: int
    client_bytes: int
    server_bytes: int
    round_trip_flights: int
    duration_ms: float


def count_pcap_flights(
    pcap_path: Path,
    *,
    client_ip: str,
    server_ip: str,
    rtt_ms: float,
) -> FlightMetrics:
    """Count distinct client->server->client wire flights directly from a libpcap capture.

    Uses pure Python stdlib parsing (no tshark dependency). Handles both Ethernet (DLT 1)
    and Linux cooked SLL/SLL2 (DLT 113 / 276) captures. A new round-trip flight starts
    whenever client->server traffic resumes after server->client packets with a gap >=
    0.45 * rtt_ms from the previous flight's client departure.
    """
    data = pcap_path.read_bytes()
    if len(data) < 24:
        return FlightMetrics(0, 0, 0, 0, 0, 0, 0.0)
    magic = struct.unpack('<I', data[:4])[0]
    if magic == 0xA1B2C3D4:
        endian, ts_scale = '<', 1e-6
    elif magic == 0xD4C3B2A1:
        endian, ts_scale = '>', 1e-6
    elif magic == 0xA1B23C4D:
        endian, ts_scale = '<', 1e-9
    elif magic == 0x4D3CB2A1:
        endian, ts_scale = '>', 1e-9
    else:
        raise ValueError(f'unsupported pcap magic: {magic:#x}')

    linktype = struct.unpack(endian + 'I', data[20:24])[0]
    client_raw = socket.inet_aton(client_ip)
    server_raw = socket.inet_aton(server_ip)

    events: list[tuple[float, str, int]] = []
    pos = 24
    while pos + 16 <= len(data):
        ts_sec, ts_sub, incl_len, orig_len = struct.unpack(endian + 'IIII', data[pos:pos + 16])
        pos += 16
        pkt = data[pos:pos + incl_len]
        pos += incl_len
        if len(pkt) < incl_len:
            break
        if linktype == 1:  # LINKTYPE_ETHERNET
            if len(pkt) < 14 + 20 or struct.unpack('!H', pkt[12:14])[0] != 0x0800:
                continue
            ip_off = 14
        elif linktype == 113:  # LINKTYPE_LINUX_SLL
            if len(pkt) < 16 + 20 or struct.unpack('!H', pkt[14:16])[0] != 0x0800:
                continue
            ip_off = 16
        elif linktype == 276:  # LINKTYPE_LINUX_SLL2
            if len(pkt) < 20 + 20 or struct.unpack('!H', pkt[0:2])[0] != 0x0800:
                continue
            ip_off = 20
        else:
            continue
        if (pkt[ip_off] >> 4) != 4:
            continue
        src = pkt[ip_off + 12:ip_off + 16]
        dst = pkt[ip_off + 16:ip_off + 20]
        ts = ts_sec + ts_sub * ts_scale
        if src == client_raw and dst == server_raw:
            events.append((ts, 'c2s', orig_len))
        elif src == server_raw and dst == client_raw:
            events.append((ts, 's2c', orig_len))

    if not events:
        return FlightMetrics(0, 0, 0, 0, 0, 0, 0.0)

    c_pkts = sum(1 for _, d, _ in events if d == 'c2s')
    s_pkts = sum(1 for _, d, _ in events if d == 's2c')
    c_bytes = sum(n for _, d, n in events if d == 'c2s')
    s_bytes = sum(n for _, d, n in events if d == 's2c')
    duration_ms = (events[-1][0] - events[0][0]) * 1000.0

    # Cluster wire bursts into round-trip flights: each flight begins on a client->server
    # burst after at least one server->client packet (or at start) once at least 0.45 * RTT
    # has elapsed since the previous flight started.
    min_gap_s = max(0.005, (rtt_ms * 0.45) / 1000.0)
    flights = 0
    last_flight_start = -1e9
    saw_server_since_flight = True
    for ts, direction, _ in events:
        if direction == 'c2s':
            if saw_server_since_flight and (ts - last_flight_start) >= min_gap_s:
                flights += 1
                last_flight_start = ts
                saw_server_since_flight = False
        else:
            saw_server_since_flight = True

    return FlightMetrics(
        total_packets=len(events),
        client_packets=c_pkts,
        server_packets=s_pkts,
        client_bytes=c_bytes,
        server_bytes=s_bytes,
        round_trip_flights=flights,
        duration_ms=round(duration_ms, 2),
    )


def _spki_sha256_base64(leaf_der: Path) -> str:
    pub_der = subprocess.check_output(
        ['openssl', 'x509', '-inform', 'DER', '-in', str(leaf_der), '-pubkey', '-noout'],
    )
    spki_der = subprocess.check_output(
        ['openssl', 'pkey', '-pubin', '-outform', 'DER'],
        input=pub_der,
    )
    return base64.b64encode(hashlib.sha256(spki_der).digest()).decode('ascii')


def build_server(
    compiler: Path,
    runtime: Path,
    cc: Path | None,
    assets_dir: Path,
    meta_dir: Path,
    out_dir: Path,
    *,
    backend: str,
    net_cidr: str,
) -> Path:
    out_dir.mkdir()
    binary = out_dir / 'edge-latency-serve'
    cmd = [
        str(compiler), 'build', str(ROOT / 'core/programs/wire'),
        '--libraries', str(ROOT / 'core'),
        '--source-core',
        '--entry', 'hirsel.ai/wire@1/edge_latency/serve',
        '--backend', backend,
        *(('--release',) if backend == 'llvm' else ()),
        '--runtime', str(runtime),
        '--set', 'build.root_limit=536870912',
        '--grant', 'Stdout', '--grant', 'Stderr', '--grant', 'Clock', '--grant', 'Random',
        '--grant', 'Tasks',
        '--grant', f'Net=Listen {net_cidr} 0-65535;UdpBind {net_cidr} 0-65535;UdpSend {net_cidr} 0-65535',
        '--dir', str(assets_dir), '--dir', str(meta_dir),
        '-o', str(binary),
    ]
    if cc is not None:
        cmd += ['--cc', str(cc)]
    res = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    if res.returncode or not binary.is_file():
        print(res.stdout[-12000:] + res.stderr[-12000:])
        raise SystemExit('EDGE LATENCY GATE build: FAILED')
    return binary


def _http_get_tls_check(port: int, path: str, *, accept_encoding: str = 'gzip') -> tuple[int, dict[str, str], bytes]:
    """Minimal TLS 1.3 HTTP/1.1 probe used in sandboxed prep mode (no Chrome/netns needed)."""
    ctx = ssl.create_default_context()
    ctx.check_hostname = False
    ctx.verify_mode = ssl.CERT_NONE
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    with socket.create_connection(('127.0.0.1', port), timeout=10) as raw:
        with ctx.wrap_socket(raw, server_hostname='localhost') as sock:
            req = (
                f'GET {path} HTTP/1.1\r\nHost: localhost\r\n'
                f'Accept-Encoding: {accept_encoding}\r\nConnection: close\r\n\r\n'
            ).encode('ascii')
            sock.sendall(req)
            chunks = []
            while True:
                part = sock.recv(65536)
                if not part:
                    break
                chunks.append(part)
    blob = b''.join(chunks)
    head, _, body = blob.partition(b'\r\n\r\n')
    lines = head.decode('latin1').split('\r\n')
    status = int(lines[0].split()[1])
    headers = {}
    for line in lines[1:]:
        if ':' in line:
            k, v = line.split(':', 1)
            headers[k.strip().lower()] = v.strip()
    return status, headers, body


def _verify_flight_counter_unit() -> None:
    """Self-test the pure-Python pcap flight counter against a synthetic 3-flight pcap."""
    with tempfile.TemporaryDirectory(prefix='pcap-unit-') as tmp:
        pcap = Path(tmp) / 'sample.pcap'
        out = bytearray(struct.pack('<IHHiIII', 0xA1B2C3D4, 2, 4, 0, 0, 65535, 1))
        eth = b'\x00' * 12 + struct.pack('!H', 0x0800)

        def ipv4_pkt(src: str, dst: str) -> bytes:
            return eth + bytes([0x45, 0, 0, 20, 0, 0, 0, 0, 64, 6, 0, 0]) + socket.inet_aton(src) + socket.inet_aton(dst)

        # Three synthetic flights at 40 ms RTT: t=0/20ms, t=42ms/62ms, t=84ms/104ms.
        seq = [
            (0.000, CLIENT_IP, SERVER_IP),
            (0.020, SERVER_IP, CLIENT_IP),
            (0.042, CLIENT_IP, SERVER_IP),
            (0.043, CLIENT_IP, SERVER_IP),
            (0.062, SERVER_IP, CLIENT_IP),
            (0.084, CLIENT_IP, SERVER_IP),
            (0.104, SERVER_IP, CLIENT_IP),
        ]
        for ts, src, dst in seq:
            frame = ipv4_pkt(src, dst)
            sec = int(ts)
            usec = int(round((ts - sec) * 1_000_000))
            out.extend(struct.pack('<IIII', sec, usec, len(frame), len(frame)))
            out.extend(frame)
        pcap.write_bytes(bytes(out))
        m = count_pcap_flights(pcap, client_ip=CLIENT_IP, server_ip=SERVER_IP, rtt_ms=40.0)
        assert m.round_trip_flights == 3, m
        assert m.client_packets == 4 and m.server_packets == 3, m


class _NetemPair:
    """Isolated Linux netns + veth + tc netem 40 ms RTT link (zero host loopback touch)."""

    def __init__(self, rtt_ms: float):
        tag = f'h5209-{os.getpid()}'
        self.ns_srv = f'{tag}-s'
        self.ns_cli = f'{tag}-c'
        self.veth_srv = f'vs{os.getpid() % 100000}'
        self.veth_cli = f'vc{os.getpid() % 100000}'
        self.one_way_ms = rtt_ms / 2.0

    def _sh(self, *args: str, check: bool = True) -> subprocess.CompletedProcess:
        return subprocess.run(['sudo', '-n', *args], check=check, capture_output=True, text=True)

    def __enter__(self) -> '_NetemPair':
        self._sh('ip', 'netns', 'add', self.ns_srv)
        self._sh('ip', 'netns', 'add', self.ns_cli)
        self._sh('ip', 'link', 'add', self.veth_srv, 'type', 'veth', 'peer', 'name', self.veth_cli)
        self._sh('ip', 'link', 'set', self.veth_srv, 'netns', self.ns_srv)
        self._sh('ip', 'link', 'set', self.veth_cli, 'netns', self.ns_cli)
        for ns, dev, cidr in (
            (self.ns_srv, self.veth_srv, f'{SERVER_IP}/30'),
            (self.ns_cli, self.veth_cli, f'{CLIENT_IP}/30'),
        ):
            self._sh('ip', 'netns', 'exec', ns, 'ip', 'link', 'set', 'lo', 'up')
            self._sh('ip', 'netns', 'exec', ns, 'ip', 'addr', 'add', cidr, 'dev', dev)
            self._sh('ip', 'netns', 'exec', ns, 'ip', 'link', 'set', dev, 'up')
            if self.one_way_ms > 0:
                self._sh(
                    'ip', 'netns', 'exec', ns, 'tc', 'qdisc', 'add', 'dev', dev,
                    'root', 'netem', 'delay', f'{self.one_way_ms:.3f}ms',
                )
        return self

    def __exit__(self, *_exc) -> None:
        self._sh('ip', 'netns', 'del', self.ns_srv, check=False)
        self._sh('ip', 'netns', 'del', self.ns_cli, check=False)


def _run_as_user_in_ns(ns: str, cmd: list[str]) -> list[str]:
    home = os.environ.get('HOME', str(Path.home()))
    return [
        'sudo', '-n', 'ip', 'netns', 'exec', ns,
        'setpriv', f'--reuid={os.getuid()}', f'--regid={os.getgid()}', '--init-groups',
        '--', 'env', f'HOME={home}', f'USER={os.environ.get("USER", "sam")}',
        *cmd,
    ]


def _stop_capture(proc, pid):
    if proc.poll() is not None:
        return
    observed = subprocess.run(['ps', '-o', 'comm=', '-p', pid], capture_output=True, text=True)
    if observed.stdout.strip() == 'tcpdump':
        subprocess.run(['sudo', '-n', 'kill', '-INT', pid], check=True)
    proc.wait(timeout=5)


def _measure_single_run(
    net: _NetemPair,
    *,
    server_port: int,
    spki: str,
    chrome: Path,
    chromedriver: Path,
    protocol: str,
    rtt_ms: float,
    work_dir: Path,
    run_idx: int,
    sample: dict,
) -> None:
    user_data = work_dir / f'profile-{run_idx}'
    user_data.mkdir(parents=True, exist_ok=True)

    cold_pcap = work_dir / f'cold-{run_idx}.pcap'
    warm_pcap = work_dir / f'warm-{run_idx}.pcap'
    warm_fresh_pcap = work_dir / f'warm-fresh-{run_idx}.pcap'
    url = f'https://localhost:{server_port}/index.html'

    chrome_args = [
        '--headless=new',
        '--disable-gpu',
        '--disable-background-networking',
        '--disable-component-update',
        '--no-first-run',
        f'--user-data-dir={user_data}',
        f'--host-resolver-rules=MAP localhost {SERVER_IP}',
        f'--ignore-certificate-errors-spki-list={spki}',
    ]
    if protocol == 'h3':
        chrome_args += [
            '--enable-quic',
            f'--origin-to-force-quic-on=localhost:{server_port}',
        ]

    phase_json = work_dir / f'run-{run_idx}.json'
    driver_script = Path(__file__).with_name('edge_latency_browser.py')

    cfg_path = work_dir / f'wd-cfg-{run_idx}.json'
    cfg_path.write_text(json.dumps({
        'chrome': str(chrome),
        'chromedriver': str(chromedriver),
        'chrome_args': chrome_args,
        'url': url,
        'out': str(phase_json),
    }))

    pcaps = {'cold': cold_pcap, 'warm': warm_pcap, 'warm_fresh': warm_fresh_pcap}
    driver = subprocess.Popen(
        _run_as_user_in_ns(net.ns_cli, [sys.executable, str(driver_script), str(cfg_path)]),
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    tcpdump_proc = None
    tcpdump_pid: str | None = None
    try:
        assert driver.stdout is not None and driver.stdin is not None
        for line in driver.stdout:
            line = line.strip()
            if line.startswith('PHASE_START '):
                phase = line.split()[1]
                pcap_file = pcaps[phase]
                tcpdump_proc = subprocess.Popen(
                    [
                        'sudo', '-n', 'ip', 'netns', 'exec', net.ns_cli,
                        'sh', '-c',
                        'echo $$; exec tcpdump -Z root --immediate-mode -U -i "$1" -s 96 -w "$2" host "$3"',
                        '_', net.veth_cli, str(pcap_file), SERVER_IP,
                    ],
                    stdout=subprocess.PIPE,
                    stderr=subprocess.DEVNULL,
                    text=True,
                )
                assert tcpdump_proc.stdout is not None
                tcpdump_pid = tcpdump_proc.stdout.readline().strip()
                if not tcpdump_pid.isdecimal():
                    raise RuntimeError(f'{phase}: could not start tcpdump')
                time.sleep(0.2)
                driver.stdin.write(f'GO {phase}\n')
                driver.stdin.flush()
            elif line.startswith('PHASE_END '):
                phase = line.split()[1]
                time.sleep(0.1)
                if tcpdump_proc is not None and tcpdump_pid:
                    _stop_capture(tcpdump_proc, tcpdump_pid)
                    tcpdump_proc = None
                    tcpdump_pid = None
                driver.stdin.write(f'STOPPED {phase}\n')
                driver.stdin.flush()
        rc = driver.wait(timeout=30)
        if rc != 0:
            err = driver.stderr.read() if driver.stderr else ''
            raise RuntimeError(f'browser driver exited {rc}: {err}')
    finally:
        if phase_json.is_file():
            sample.update(json.loads(phase_json.read_text()))
        if tcpdump_proc is not None and tcpdump_pid:
            _stop_capture(tcpdump_proc, tcpdump_pid)
        _stop_child(driver)
        for phase in pcaps:
            if phase in sample and pcaps[phase].is_file():
                sample[phase]['flights'] = asdict(count_pcap_flights(
                    pcaps[phase], client_ip=CLIENT_IP, server_ip=SERVER_IP, rtt_ms=rtt_ms,
                ))


def run_prep_mode(
    compiler: Path,
    runtime: Path,
    cc: Path | None,
    *,
    backend: str,
) -> int:
    _verify_flight_counter_unit()
    with tempfile.TemporaryDirectory(prefix='edge-latency-prep-') as tmp:
        out = Path(tmp)
        summary = build_fixture(out / 'fixture', prepare=True)
        assert summary.prepared_dir is not None
        assert summary.module_count == MODULE_COUNT
        assert summary.preload_count == MODULE_COUNT
        meta_dir = out / 'meta'
        meta_dir.mkdir()
        server_bin = build_server(
            compiler, runtime, cc, summary.prepared_dir, meta_dir, out / 'build',
            backend=backend, net_cidr='127.0.0.0/8',
        )
        proc = subprocess.Popen(
            [str(server_bin), '127.0.0.1', 'h2'], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        )
        try:
            port = read_port(proc)
            assert (meta_dir / 'leaf.der').is_file(), 'server did not write leaf.der'
            spki = _spki_sha256_base64(meta_dir / 'leaf.der')
            assert len(spki) == 44, spki
            status, headers, body = _http_get_tls_check(port, '/index.html')
            assert status == 200, (status, headers)
            assert headers.get('content-encoding') == 'gzip', headers
            assert 'no-cache' in headers.get('cache-control', ''), headers
            assert 'accept-encoding' in headers.get('vary', '').lower(), headers
            assert 'alt-svc' not in headers, headers
            import gzip
            html = gzip.decompress(body).decode('utf-8')
            assert html.count('rel="modulepreload"') == MODULE_COUNT, html.count('rel="modulepreload"')
            # Verify one fingerprinted module serves immutable + gzip.
            first_alias = next(p for p in summary.prepared_dir.rglob('*.js') if p.name == 'entry.js')
            digest = hashlib.sha256(first_alias.read_bytes()).hexdigest()[:8]
            m_status, m_headers, _ = _http_get_tls_check(port, f'/modules/entry-{digest}.js')
            assert m_status == 200, (m_status, m_headers)
            assert 'immutable' in m_headers.get('cache-control', ''), m_headers
            assert m_headers.get('content-encoding') == 'gzip', m_headers
        finally:
            stop_process(proc)
        # Also verify the live H3 arm publishes Alt-Svc: h3=":<port>" on the same fixture binary.
        proc_h3 = subprocess.Popen(
            [str(server_bin), '127.0.0.1', 'h3'], stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        try:
            try:
                h3_port = read_port(proc_h3)
            except BaseException:
                err_out = proc_h3.stderr.read().decode(errors='replace') if proc_h3.stderr else ''
                print(f'EDGE LATENCY PREP h3 stderr: {err_out}', flush=True)
                raise
            h3_status, h3_headers, _ = _http_get_tls_check(h3_port, '/index.html')
            assert h3_status == 200, (h3_status, h3_headers)
            assert f'h3=":{h3_port}"' in h3_headers.get('alt-svc', ''), h3_headers
        finally:
            stop_process(proc_h3)
    print(
        f'EDGE LATENCY PREP: PASS ({MODULE_COUNT} ESM modules, {summary.preload_count} modulepreload, '
        f'gzip {summary.prepared_gzip_bytes} B / raw {summary.raw_total_bytes} B, h2+h3 verified)',
        flush=True,
    )
    return 0


def _validate_sample(sample, protocol, sizes):
    from edge_latency_peer import CHECKSUM, HTML, IMMUTABLE

    for phase in ('cold', 'warm', 'warm_fresh'):
        data = sample[phase]
        ready = data['ready']
        if (not ready or ready['checksum'] != CHECKSUM or ready['moduleCount'] != MODULE_COUNT
                or not math.isfinite(ready['readyMs']) or ready['readyMs'] <= 0):
            raise ValueError(f'{phase}: incorrect or missing page readiness: {ready}')
        perf = data['perf']
        if not data.get('flights', {}).get('round_trip_flights'):
            raise ValueError(f'{phase}: missing packet capture')
        if (perf['navProtocol'] != protocol or perf['resourceCount'] != MODULE_COUNT
                or perf['resources'] != {url: size for url, size in sizes.items() if url != HTML}):
            raise ValueError(f'{phase}: unexpected navigation protocol or module URLs/body sizes')
        nav = data['responses'][HTML]
        if phase == 'cold':
            if (perf['protocols'] != {protocol: MODULE_COUNT}
                    or perf['networkResources'] != MODULE_COUNT or perf['cachedResources'] != 0
                    or perf['navTransferSize'] <= 0
                    or [perf['navEncodedBytes'], perf['navDecodedBytes']] != sizes[HTML]
                    or data['responses'].keys() != sizes.keys()):
                raise ValueError('cold: missing network responses for the full fixture')
            for url, res in data['responses'].items():
                cache = 'no-cache' if url == HTML else IMMUTABLE
                if (res['status'] != 200 or res['protocol'] != protocol or res['encoding'] != 'gzip'
                        or res['cache_control'] != cache or (res['vary'] or '').lower() != 'accept-encoding'
                        or not res['etag']):
                    raise ValueError(f'cold: unmatched response for {url}: {res}')
        elif (perf['networkResources'] != 0 or perf['cachedResources'] != MODULE_COUNT
              or nav['wire_status'] != 304):
            raise ValueError(f'{phase}: expected HTML revalidation and 168 cached modules: {nav}')


def _median_samples(samples):
    medians = {}
    for phase in ('cold', 'warm', 'warm_fresh'):
        rows = [sample[phase] for sample in samples]
        medians[phase] = {
            'ready_ms': statistics.median(row['ready']['readyMs'] for row in rows),
            'load_ms': statistics.median(row['perf']['loadEventEndMs'] for row in rows),
            'flights': statistics.median(row['flights']['round_trip_flights'] for row in rows),
            'network_resources': statistics.median(row['perf']['networkResources'] for row in rows),
            'cached_resources': statistics.median(row['perf']['cachedResources'] for row in rows),
            'transfer_bytes': statistics.median(row['perf']['transferBytes'] for row in rows),
        }
    return medians


def _write_report(path, report):
    if path:
        path.parent.mkdir(parents=True, exist_ok=True)
        staging = path.with_suffix(path.suffix + '.tmp')
        staging.write_text(json.dumps(report, indent=2) + '\n')
        staging.replace(path)


def _stop_child(proc):
    if proc.poll() is not None:
        return
    observed = subprocess.run(['ps', '-o', 'comm=', '-p', str(proc.pid)], capture_output=True, text=True)
    if proc.poll() is None:
        if observed.stdout.strip() != Path(proc.args[0]).name[:15]:
            raise RuntimeError(f'could not verify child identity for {proc.pid}: {observed.stdout!r}')
        proc.terminate()
        proc.wait(timeout=10)


def _measure_pairs(args, out, report):
    from edge_latency_peer import CHECKSUM, HTML, PEER_PORT, asset_paths, nginx_config, peer_version

    protocol = args.protocol
    nginx = args.nginx.resolve()
    version = peer_version(nginx)
    report['peer'] = version.splitlines()
    if f'--with-http_v{protocol[-1]}_module' not in version.split():
        return 'unsupported'
    report['browser'] = subprocess.check_output([args.chrome, '--version'], text=True).strip()
    report['chromedriver'] = subprocess.check_output([args.chromedriver, '--version'], text=True).strip()
    summary = build_fixture(out / 'fixture')
    assets = summary.prepared_dir
    if summary.expected_checksum != CHECKSUM or summary.preload_count != MODULE_COUNT:
        raise ValueError('prepared fixture changed checksum or modulepreload count')
    report['fixture'] = {
        'modules': summary.module_count,
        'checksum': summary.expected_checksum,
        'preloads': summary.preload_count,
        'raw_bytes': summary.raw_total_bytes,
        'decoded_bytes': summary.prepared_total_bytes,
        'gzip_bytes': summary.prepared_gzip_bytes,
    }
    meta = out / 'meta'
    meta.mkdir()
    peer = out / 'peer'
    config = nginx_config(peer, SERVER_IP, PEER_PORT, protocol, asset_paths(assets))
    cc = args.cc.resolve() if args.cc.exists() else None
    server_bin = build_server(args.compiler.resolve(), Path(args.runtime).resolve(), cc,
                              assets, meta, out / 'build', backend=args.backend, net_cidr='10.209.0.0/24')
    report['affinity'] = sorted(os.sched_getaffinity(0))
    with _NetemPair(args.rtt_ms) as net, ExitStack() as children:
        logs = {}
        def capture_logs():
            report['server_logs'] = {name: log.read_text(errors='replace') for name, log in logs.items()}
        children.callback(capture_logs)
        for endpoint, command in (
            ('hirsel', [str(server_bin), SERVER_IP, protocol]),
            ('nginx', [str(nginx), '-p', f'{peer}/', '-c', str(config)]),
        ):
            logs[endpoint] = out / f'{endpoint}.log'
            with logs[endpoint].open('wb') as err:
                proc = subprocess.Popen(
                    _run_as_user_in_ns(net.ns_srv, ['prlimit', f'--data={SERVER_DATA_LIMIT}', '--', *command]),
                    stdout=subprocess.PIPE if endpoint == 'hirsel' else subprocess.DEVNULL, stderr=err,
                )
            children.callback(_stop_child, proc)
            if endpoint == 'hirsel':
                hirsel_port = read_port(proc, timeout=15)
        ports = {'hirsel': hirsel_port, 'nginx': PEER_PORT}
        spki = {'hirsel': _spki_sha256_base64(meta / 'leaf.der'), 'nginx': _spki_sha256_base64(peer / 'leaf.der')}
        try:
            verified = subprocess.check_output(
                _run_as_user_in_ns(net.ns_srv, [
                    sys.executable, str(Path(__file__).with_name('edge_latency_peer.py')),
                    SERVER_IP, json.dumps(ports), str(assets),
                ]), stderr=subprocess.STDOUT, text=True,
            )
        except subprocess.CalledProcessError as error:
            raise RuntimeError(f'fixture match probe failed:\n{error.output}') from error
        report['fixture_match'] = json.loads(verified)
        sizes = report['fixture_match']['sizes']
        report['ports'] = ports
        for idx in range(args.runs):
            order = ('hirsel', 'nginx') if idx % 2 == 0 else ('nginx', 'hirsel')
            pair = {'index': idx, 'order': order, 'samples': {}}
            report['pairs'].append(pair)
            for endpoint in order:
                work_dir = out / f'{endpoint}-{idx}'
                work_dir.mkdir()
                sample = {}
                pair['samples'][endpoint] = sample
                try:
                    _measure_single_run(
                        net, server_port=ports[endpoint], spki=spki[endpoint],
                        chrome=args.chrome.resolve(), chromedriver=args.chromedriver.resolve(),
                        protocol=protocol, rtt_ms=args.rtt_ms, work_dir=work_dir, run_idx=idx, sample=sample,
                    )
                    _validate_sample(sample, protocol, sizes)
                except (AssertionError, KeyError, OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
                    sample['error'] = str(error)
                    print(f'{endpoint} pair {idx}: {error}', file=sys.stderr, flush=True)
                finally:
                    _write_report(args.json_out, report)
                    shutil.rmtree(work_dir)
            if any('error' in sample for sample in pair['samples'].values()):
                continue
            tls = {name: sample['cold']['responses'][HTML]['tls'] for name, sample in pair['samples'].items()}
            if tls['hirsel'] != tls['nginx'] or any(value is None for value in tls['hirsel'].values()):
                pair['error'] = f'cold TLS parameters differ or are missing: {tls}'
                print(pair['error'], file=sys.stderr, flush=True)
    if any('error' in pair or any('error' in sample for sample in pair['samples'].values())
           for pair in report['pairs']):
        return 'invalid'
    report['median'] = {
        name: _median_samples([pair['samples'][name] for pair in report['pairs']])
        for name in ports
    }
    hirsel = report['median']['hirsel']
    nginx = report['median']['nginx']
    report['cold_ratio'] = hirsel['cold']['ready_ms'] / nginx['cold']['ready_ms']
    misses = []
    if report['cold_ratio'] > 1:
        misses.append('cold_parity')
    if hirsel['warm']['ready_ms'] > TARGET_WARM_MS:
        misses.append('warm_budget')
    report['misses'] = misses
    print(
        f'EDGE LATENCY {protocol}, {args.rtt_ms:g} ms RTT, {args.runs} pairs\n'
        f"  Cold p50: Hirsel {hirsel['cold']['ready_ms']:.2f} ms, nginx {nginx['cold']['ready_ms']:.2f} ms, "
        f"Hirsel/nginx {report['cold_ratio']:.3f}x (target <= 1x)\n"
        f"  Warm p50: Hirsel {hirsel['warm']['ready_ms']:.2f} ms, nginx {nginx['warm']['ready_ms']:.2f} ms "
        f"(Hirsel target <= {TARGET_WARM_MS:g} ms)\n"
        f"  Warm fresh p50: Hirsel {hirsel['warm_fresh']['ready_ms']:.2f} ms, "
        f"nginx {nginx['warm_fresh']['ready_ms']:.2f} ms", flush=True,
    )
    return 'miss' if misses else 'pass'


def run_measure_mode(args):
    report = {
        'protocol': args.protocol, 'rtt_ms': args.rtt_ms, 'loss_pct': 0, 'planned_pairs': args.runs,
        'targets': {'cold_hirsel_over_nginx': 1.0, 'hirsel_warm_ms': TARGET_WARM_MS},
        'status': 'incomplete', 'pairs': [],
    }
    _write_report(args.json_out, report)
    try:
        with tempfile.TemporaryDirectory(prefix='edge-latency-meas-') as tmp:
            report['status'] = _measure_pairs(args, Path(tmp), report)
    except (AssertionError, Empty, KeyError, OSError, RuntimeError, ValueError, subprocess.SubprocessError, SystemExit) as error:
        report['status'] = 'invalid'
        report['error'] = str(error)
        print(f'EDGE LATENCY {args.protocol}: {error}', file=sys.stderr, flush=True)
    finally:
        _write_report(args.json_out, report)
        if args.json_out is None:
            print(json.dumps(report), flush=True)
    status = report['status']
    if status == 'unsupported':
        print(f'EDGE LATENCY {args.protocol}: UNSUPPORTED by the pinned nginx build', flush=True)
        return 2
    if status == 'invalid':
        print('EDGE LATENCY: INVALID (no comparable score)', flush=True)
        return 2
    print(f"EDGE LATENCY: {status.upper()} {' '.join(report['misses'])}".rstrip(), flush=True)
    return int(status == 'miss' and args.mode == 'gate')


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--compiler', type=Path)
    parser.add_argument('--nginx', type=Path)
    parser.add_argument('--nginx-help', action='store_true')
    parser.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    parser.add_argument('--cc', type=Path, default=ROOT / 'tools/buck2/toolchains/llvm-files/bin/hirsel-clang')
    parser.add_argument('--chrome', type=Path, default=DEFAULT_CHROME)
    parser.add_argument('--chromedriver', type=Path, default=DEFAULT_CHROMEDRIVER)
    parser.add_argument('--backend', choices=['cranelift', 'llvm'], default='cranelift')
    parser.add_argument('--protocol', choices=['h2', 'h3'], default='h2')
    parser.add_argument('--rtt-ms', type=float, default=DEFAULT_RTT_MS)
    parser.add_argument('--runs', type=int, default=5)
    parser.add_argument('--mode', choices=['prep', 'measure', 'gate'], default='prep')
    parser.add_argument('--json-out', type=Path)
    args = parser.parse_args()
    if args.nginx_help:
        from edge_latency_peer import PINS
        print(PINS)
        return 0
    if args.compiler is None:
        parser.error('pass --compiler')
    if args.runtime is None:
        parser.error('pass --runtime or set HIRSEL_CORE_RT_ARCHIVE')
    if args.mode == 'prep':
        return run_prep_mode(
            args.compiler.resolve(), Path(args.runtime).resolve(),
            args.cc.resolve() if args.cc.exists() else None,
            backend=args.backend,
        )
    if args.nginx is None or args.backend != 'llvm':
        parser.error('timed modes require --nginx and --backend llvm')
    if args.runs <= 0 or not math.isfinite(args.rtt_ms) or args.rtt_ms <= 0:
        parser.error('use a positive pair count and RTT')
    if args.mode == 'gate' and args.rtt_ms != DEFAULT_RTT_MS:
        parser.error('gate requires 40 ms RTT')
    return run_measure_mode(args)


if __name__ == '__main__':
    raise SystemExit(main())
