#!/usr/bin/env python3
"""Edge Front 168-ESM-module cold/warm latency gate (E-latency).

Builds the neutral 168-ES-module fixture (tools/tests/edge_latency_fixture.py), prepares
it with A1 `core/tools/http_assets.py --gzip`, serves it through Hirsel's Edge Front
(`core/programs/wire/edge_latency.hirsel`), and measures real Chromium cold and warm load
latencies over an isolated Linux `ip netns` + `tc netem` 40 ms RTT link with independent
pcap round-trip flight counting.

Targets (PROSPECT.md §6.3 / brief 5209):
  - Cold load (40 ms RTT, 0% loss): <= 160 ms
  - Warm load (40 ms RTT, 0% loss): <= 110 ms

Modes:
  - `prep`: offline/CI-safe check (verifies 168-module A1 fixture, pcap flight counter,
    builds `edge_latency` server, starts it on loopback, and verifies TLS 1.3 + asset
    serving with ETag / gzip / immutable headers).
  - `measure`: runs the real Chromium + `netem` 40 ms RTT cold/warm benchmark and prints
    the full JSON + summary report without failing on target thresholds (baseline capture).
  - `gate`: runs `measure` and exits non-zero if median cold > 160 ms or warm > 110 ms.

The `--protocol h3` arm exercises live `runner.serve_edge_h3` (1189b64c) on the same
IP:port as `runner.serve_edge_https` over UDP with `Alt-Svc: h3=":<port>"`.
"""

from __future__ import annotations

import argparse
import base64
from dataclasses import asdict, dataclass
import hashlib
import json
import os
from pathlib import Path
import socket
import ssl
import statistics
import struct
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools/tests'))
from edge_latency_fixture import MODULE_COUNT, build_fixture  # noqa: E402
from wire_process import read_port, stop_process  # noqa: E402

TARGET_COLD_MS = 160.0
TARGET_WARM_MS = 110.0
DEFAULT_RTT_MS = 40.0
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
    binary = out_dir / 'edge-latency-serve'
    cmd = [
        str(compiler), 'build', str(ROOT / 'core/programs/wire'),
        '--libraries', str(ROOT / 'core'),
        '--source-core',
        '--store', str(out_dir / 'store'),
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
    env = dict(os.environ, XDG_CACHE_HOME=str(out_dir / 'xdg-cache'))
    res = subprocess.run(cmd, cwd=ROOT, env=env, capture_output=True, text=True)
    if res.returncode or not binary.is_file():
        print(res.stdout[-12000:] + res.stderr[-12000:])
        raise SystemExit('EDGE LATENCY GATE build: FAILED')
    return binary


def runner_h3_ready() -> bool:
    edge = ROOT / 'core/programs/runner/runner-front-edge.hirsel'
    h3 = ROOT / 'core/programs/runner/runner-front-h3.hirsel'
    return (
        (h3.is_file() and 'serve_edge_h3' in h3.read_text(errors='ignore'))
        or (edge.is_file() and 'serve_edge_h3' in edge.read_text(errors='ignore'))
    )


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


def _wd_request(base_url: str, method: str, path: str, payload: dict | None = None, timeout: float = 30.0) -> dict:
    body = None if payload is None else json.dumps(payload).encode('utf-8')
    headers = {'Content-Type': 'application/json'} if body is not None else {}
    req = urllib.request.Request(base_url + path, data=body, headers=headers, method=method)
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return json.loads(resp.read().decode('utf-8'))


def _wait_chromedriver(port: int, timeout: float = 15.0) -> str:
    base = f'http://127.0.0.1:{port}'
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            data = _wd_request(base, 'GET', '/status', timeout=2.0)
            if data.get('value', {}).get('ready'):
                return base
        except (OSError, urllib.error.URLError, json.JSONDecodeError):
            time.sleep(0.1)
    raise RuntimeError(f'chromedriver on port {port} did not become ready')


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


def _pick_free_port() -> int:
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


def _measure_single_run(
    net: _NetemPair,
    *,
    server_port: int,
    spki: str,
    expected_checksum: int,
    chrome: Path,
    chromedriver: Path,
    protocol: str,
    rtt_ms: float,
    work_dir: Path,
    run_idx: int,
) -> dict:
    user_data = work_dir / f'profile-{run_idx}'
    user_data.mkdir(parents=True, exist_ok=True)
    cd_port = _pick_free_port()

    # Keep chromedriver on the client netns loopback (127.0.0.1) and bridge via nsenter?
    # Simpler: launch chromedriver inside ns_cli? Then host urllib couldn't reach ns_cli loopback.
    # Instead, drive a tiny inline python helper INSIDE ns_cli so both chromedriver and Chrome
    # share ns_cli loopback while Chrome talks to SERVER_IP over the 40 ms veth!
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

    # Run a self-contained browser driver script inside ns_cli that signals before/after
    # each phase so tcpdump captures exact per-phase pcaps cleanly.
    phase_json = work_dir / f'run-{run_idx}.json'
    driver_script = work_dir / 'wd_driver.py'
    driver_script.write_text('''
import json, socket, subprocess, sys, time, urllib.error, urllib.request
from pathlib import Path

cfg = json.loads(Path(sys.argv[1]).read_text())

def wd(base, method, path, payload=None):
    body = None if payload is None else json.dumps(payload).encode()
    headers = {"Content-Type": "application/json"} if body is not None else {}
    req = urllib.request.Request(base + path, data=body, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            return json.loads(r.read().decode())
    except urllib.error.HTTPError as exc:
        detail = exc.read().decode("utf-8", errors="replace")
        raise RuntimeError(f"WebDriver {method} {path} HTTP {exc.code}: {detail}") from exc

def collect_metrics(base, sid, expected_checksum, expected_modules):
    deadline = time.monotonic() + 30.0
    ready = None
    while time.monotonic() < deadline:
        ready = wd(base, "POST", f"/session/{sid}/execute/sync", {
            "script": "return window.__esmBenchReady || null;", "args": [],
        })["value"]
        if ready is not None:
            break
        time.sleep(0.01)
    assert ready is not None, "page never set window.__esmBenchReady"
    assert ready["moduleCount"] == expected_modules, ready
    assert ready["checksum"] == expected_checksum, (ready, expected_checksum)
    perf = wd(base, "POST", f"/session/{sid}/execute/sync", {
        "script": """
            const nav = performance.getEntriesByType('navigation')[0];
            const res = performance.getEntriesByType('resource');
            const protocols = {};
            let netReqs = 0, cachedReqs = 0, transferBytes = 0, encodedBytes = 0, decodedBytes = 0;
            for (const r of res) {
                const p = r.nextHopProtocol || 'cache';
                protocols[p] = (protocols[p] || 0) + 1;
                if (r.transferSize > 0) netReqs++; else cachedReqs++;
                transferBytes += r.transferSize || 0;
                encodedBytes += r.encodedBodySize || 0;
                decodedBytes += r.decodedBodySize || 0;
            }
            return {
                navProtocol: nav ? nav.nextHopProtocol : '',
                navTransferSize: nav ? nav.transferSize : 0,
                navEncodedBytes: nav ? nav.encodedBodySize : 0,
                navDecodedBytes: nav ? nav.decodedBodySize : 0,
                domContentLoadedMs: nav ? nav.domContentLoadedEventEnd : 0,
                loadEventEndMs: nav ? nav.loadEventEnd : 0,
                responseStartMs: nav ? nav.responseStart : 0,
                resourceCount: res.length,
                networkResources: netReqs,
                cachedResources: cachedReqs,
                transferBytes: transferBytes + (nav ? nav.transferSize : 0),
                encodedBytes: encodedBytes + (nav ? nav.encodedBodySize : 0),
                decodedBytes: decodedBytes + (nav ? nav.decodedBodySize : 0),
                protocols,
            };
        """,
        "args": [],
    })["value"]
    return {"ready": ready, "perf": perf}

def run_phase(phase_name, url, expected_checksum, expected_modules, reload_same_session=False, base=None, sid=None):
    print(f"PHASE_START {phase_name}", flush=True)
    ack = sys.stdin.readline().strip()
    assert ack == f"GO {phase_name}", ack
    t0 = time.monotonic()
    if reload_same_session:
        wd(base, "POST", f"/session/{sid}/url", {"url": url})
    else:
        wd(base, "POST", f"/session/{sid}/url", {"url": url})
    metrics = collect_metrics(base, sid, expected_checksum, expected_modules)
    metrics["wallMs"] = round((time.monotonic() - t0) * 1000.0, 2)
    print(f"PHASE_END {phase_name}", flush=True)
    ack2 = sys.stdin.readline().strip()
    assert ack2 == f"STOPPED {phase_name}", ack2
    return metrics

def start_driver():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    proc = subprocess.Popen(
        [cfg["chromedriver"], f"--port={port}"],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    base = f"http://127.0.0.1:{port}"
    deadline = time.monotonic() + 15.0
    while time.monotonic() < deadline:
        try:
            if wd(base, "GET", "/status")["value"].get("ready"):
                return proc, base
        except Exception:
            time.sleep(0.05)
    proc.terminate()
    raise RuntimeError("chromedriver failed to start")

proc, base = start_driver()
try:
    caps = {
        "capabilities": {
            "alwaysMatch": {
                "browserName": "chrome",
                "goog:chromeOptions": {
                    "binary": cfg["chrome"],
                    "args": cfg["chrome_args"],
                },
            }
        }
    }
    sid = wd(base, "POST", "/session", caps)["value"]["sessionId"]
    try:
        cold = run_phase("cold", cfg["url"], cfg["checksum"], cfg["modules"], base=base, sid=sid)
        warm_reload = run_phase("warm", cfg["url"], cfg["checksum"], cfg["modules"], reload_same_session=True, base=base, sid=sid)
    finally:
        try:
            wd(base, "DELETE", f"/session/{sid}")
        except Exception:
            pass
    # Also measure warm HTTP disk cache across a fresh browser connection (new TLS + H2/H3 handshake).
    sid2 = wd(base, "POST", "/session", caps)["value"]["sessionId"]
    try:
        warm_fresh = run_phase("warm_fresh", cfg["url"], cfg["checksum"], cfg["modules"], base=base, sid=sid2)
    finally:
        try:
            wd(base, "DELETE", f"/session/{sid2}")
        except Exception:
            pass
    Path(cfg["out"]).write_text(json.dumps({"cold": cold, "warm": warm_reload, "warm_fresh": warm_fresh}, indent=2))
finally:
    proc.terminate()
    proc.wait(timeout=10)
''')

    cfg_path = work_dir / f'wd-cfg-{run_idx}.json'
    cfg_path.write_text(json.dumps({
        'chrome': str(chrome),
        'chromedriver': str(chromedriver),
        'chrome_args': chrome_args,
        'url': url,
        'checksum': expected_checksum,
        'modules': MODULE_COUNT,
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
                tcpdump_pid = tcpdump_proc.stdout.readline().strip() or None
                time.sleep(0.2)
                driver.stdin.write(f'GO {phase}\n')
                driver.stdin.flush()
            elif line.startswith('PHASE_END '):
                phase = line.split()[1]
                time.sleep(0.1)
                if tcpdump_proc is not None:
                    sig_pid = tcpdump_pid or str(tcpdump_proc.pid)
                    subprocess.run(['sudo', '-n', 'kill', '-INT', sig_pid], check=False)
                    try:
                        tcpdump_proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        subprocess.run(['sudo', '-n', 'kill', '-KILL', sig_pid], check=False)
                        tcpdump_proc.wait(timeout=5)
                    tcpdump_proc = None
                    tcpdump_pid = None
                driver.stdin.write(f'STOPPED {phase}\n')
                driver.stdin.flush()
        rc = driver.wait(timeout=30)
        if rc != 0:
            err = driver.stderr.read() if driver.stderr else ''
            raise RuntimeError(f'browser driver exited {rc}: {err}')
    finally:
        if tcpdump_proc is not None and tcpdump_proc.poll() is None:
            sig_pid = tcpdump_pid or str(tcpdump_proc.pid)
            subprocess.run(['sudo', '-n', 'kill', '-KILL', sig_pid], check=False)
        if driver.poll() is None:
            driver.terminate()
            driver.wait(timeout=10)

    data = json.loads(phase_json.read_text())
    for phase, pcap_file in pcaps.items():
        data[phase]['flights'] = asdict(count_pcap_flights(
            pcap_file, client_ip=CLIENT_IP, server_ip=SERVER_IP, rtt_ms=rtt_ms,
        ))
    return data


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


def run_measure_mode(args: argparse.Namespace) -> int:
    if not args.chrome.is_file() or not args.chromedriver.is_file():
        raise SystemExit(f'missing Chrome for Testing pair at {args.chrome} / {args.chromedriver}')

    with tempfile.TemporaryDirectory(prefix='edge-latency-meas-') as tmp:
        out = Path(tmp)
        prepare = not args.without_a1
        summary = build_fixture(out / 'fixture', prepare=prepare)
        serve_dir = summary.prepared_dir if summary.prepared_dir is not None else summary.raw_dir
        meta_dir = out / 'meta'
        meta_dir.mkdir()
        cc = args.cc.resolve() if args.cc.exists() else None
        server_bin = build_server(
            args.compiler.resolve(), Path(args.runtime).resolve(), cc,
            serve_dir, meta_dir, out / 'build',
            backend=args.backend, net_cidr='10.209.0.0/24',
        )

        runs = []
        with _NetemPair(args.rtt_ms) as net:
            proc = subprocess.Popen(
                _run_as_user_in_ns(net.ns_srv, [str(server_bin), SERVER_IP, args.protocol]),
                stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            )
            try:
                port = read_port(proc, timeout=15)
                spki = _spki_sha256_base64(meta_dir / 'leaf.der')
                for idx in range(args.runs):
                    run_data = _measure_single_run(
                        net,
                        server_port=port,
                        spki=spki,
                        expected_checksum=summary.expected_checksum,
                        chrome=args.chrome.resolve(),
                        chromedriver=args.chromedriver.resolve(),
                        protocol=args.protocol,
                        rtt_ms=args.rtt_ms,
                        work_dir=out / 'runs',
                        run_idx=idx,
                    )
                    runs.append(run_data)
            finally:
                if proc.poll() is None:
                    subprocess.run(['sudo', '-n', 'kill', '-TERM', str(proc.pid)], check=False)
                    try:
                        proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        subprocess.run(['sudo', '-n', 'kill', '-KILL', str(proc.pid)], check=False)

    def _med(phase: str, key: str) -> float:
        return round(statistics.median(r[phase]['ready'][key] if key == 'readyMs' else r[phase]['perf'][key] for r in runs), 2)

    def _med_flight(phase: str) -> float:
        return statistics.median(r[phase]['flights']['round_trip_flights'] for r in runs)

    report = {
        'protocol': args.protocol,
        'a1_prepared': not args.without_a1,
        'rtt_ms': args.rtt_ms,
        'runs': args.runs,
        'module_count': summary.module_count,
        'depth': summary.depth,
        'raw_total_bytes': summary.raw_total_bytes,
        'prepared_total_bytes': summary.prepared_total_bytes,
        'prepared_gzip_bytes': summary.prepared_gzip_bytes,
        'preload_count': summary.preload_count,
        'targets_ms': {'cold': TARGET_COLD_MS, 'warm': TARGET_WARM_MS},
        'median': {
            'cold_ready_ms': _med('cold', 'readyMs'),
            'cold_load_ms': _med('cold', 'loadEventEndMs'),
            'cold_flights': _med_flight('cold'),
            'cold_network_resources': statistics.median(r['cold']['perf']['networkResources'] for r in runs),
            'cold_transfer_bytes': statistics.median(r['cold']['perf']['transferBytes'] for r in runs),
            'cold_nav_protocol': runs[0]['cold']['perf']['navProtocol'],
            'warm_ready_ms': _med('warm', 'readyMs'),
            'warm_load_ms': _med('warm', 'loadEventEndMs'),
            'warm_flights': _med_flight('warm'),
            'warm_network_resources': statistics.median(r['warm']['perf']['networkResources'] for r in runs),
            'warm_cached_resources': statistics.median(r['warm']['perf']['cachedResources'] for r in runs),
            'warm_fresh_ready_ms': _med('warm_fresh', 'readyMs'),
            'warm_fresh_load_ms': _med('warm_fresh', 'loadEventEndMs'),
            'warm_fresh_flights': _med_flight('warm_fresh'),
        },
        'samples': runs,
    }
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, indent=2) + '\n')

    med = report['median']
    print(
        f"EDGE LATENCY ({args.protocol}, A1={'on' if not args.without_a1 else 'off'}, {args.rtt_ms} ms RTT, n={args.runs}):\n"
        f"  cold:       ready={med['cold_ready_ms']} ms, load={med['cold_load_ms']} ms "
        f"(target <= {TARGET_COLD_MS} ms), flights={med['cold_flights']}, "
        f"net_res={med['cold_network_resources']}, transfer={med['cold_transfer_bytes']} B, "
        f"proto={med['cold_nav_protocol']}\n"
        f"  warm:       ready={med['warm_ready_ms']} ms, load={med['warm_load_ms']} ms "
        f"(target <= {TARGET_WARM_MS} ms), flights={med['warm_flights']}, "
        f"net_res={med['warm_network_resources']}, cached_res={med['warm_cached_resources']}\n"
        f"  warm_fresh: ready={med['warm_fresh_ready_ms']} ms, load={med['warm_fresh_load_ms']} ms, "
        f"flights={med['warm_fresh_flights']}",
        flush=True,
    )
    if args.mode == 'gate':
        if med['cold_ready_ms'] > TARGET_COLD_MS or med['warm_ready_ms'] > TARGET_WARM_MS:
            print('EDGE LATENCY GATE: FAILED (above target budget)', flush=True)
            return 1
        print('EDGE LATENCY GATE: PASS', flush=True)
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--compiler', type=Path, required=True)
    parser.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    parser.add_argument('--cc', type=Path, default=ROOT / 'tools/buck2/toolchains/llvm-files/bin/hirsel-clang')
    parser.add_argument('--chrome', type=Path, default=DEFAULT_CHROME)
    parser.add_argument('--chromedriver', type=Path, default=DEFAULT_CHROMEDRIVER)
    parser.add_argument('--backend', choices=['cranelift', 'llvm'], default='cranelift')
    parser.add_argument('--protocol', choices=['h2', 'h3'], default='h2')
    parser.add_argument('--rtt-ms', type=float, default=DEFAULT_RTT_MS)
    parser.add_argument('--runs', type=int, default=5)
    parser.add_argument('--mode', choices=['prep', 'measure', 'gate'], default='prep')
    parser.add_argument('--without-a1', action='store_true')
    parser.add_argument('--json-out', type=Path)
    args = parser.parse_args()
    if args.runtime is None:
        parser.error('pass --runtime or set HIRSEL_CORE_RT_ARCHIVE')
    if args.mode == 'prep':
        return run_prep_mode(
            args.compiler.resolve(), Path(args.runtime).resolve(),
            args.cc.resolve() if args.cc.exists() else None,
            backend=args.backend,
        )
    return run_measure_mode(args)


if __name__ == '__main__':
    raise SystemExit(main())
