#!/usr/bin/env python3
"""QUIC/HTTP/3 Interop Runner (E-qns) gate wired against live runner.serve_edge_h3 (1189b64c).

Mirrors the recurring gate structure of tools/tests/h2spec_gate.py:
- Compiles BOTH QNS server binaries:
    1. `endpoint-h3` (`core/programs/wire/qns_h3.hirsel`) running the live Edge Front
       `runner.serve_edge_h3` (1189b64c) + `local_edge_front_routed` + `std.router` for `http3`.
    2. `endpoint-hq` (`tools/qns/endpoint.hirsel`) against pinned `hirsel.ai/h3@cfef5175` +
       `hirsel.ai/quic@aa80186a` for HTTP/0.9 (`hq-interop`) cases and the loopback client.
- Stages the unified QNS server Docker context (`Dockerfile`, `run_endpoint.sh`,
  `endpoint-h3`, `endpoint-hq`).
- Verifies run_endpoint.sh's QNS case dispatch contract across the 7 ordinary standards
  cases (`handshake`, `transfer`, `multiplexing`, `retry`, `resumption`, `zerortt`, `http3`):
  servers return 0 for active cases, and unsupported cases and client roles return 127.
- Runs live loopback UDP qualification for all seven cases. The ticket cases verify
  negotiated PSK resumption and early GET delivery. The `http3` case exercises
  `runner.serve_edge_h3` with three concurrent GETs and a 404.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
from tools.lib import hcfg  # noqa: E402
from wire_process import start_listening, stop_process  # noqa: E402

QNS_DIR = ROOT / 'tools/qns'
H3_REV = 'cfef517538825d125bf5ee0d426ca150b7748fcd'
QUIC_REV = 'aa80186af7819452587de4dad439f247be3e1602'

QNS_CASES = ('handshake', 'transfer', 'multiplexing', 'retry', 'resumption', 'zerortt', 'http3')
ACTIVE_CASES = QNS_CASES
UNSUPPORTED_CASES = ()


def _library_sources(name: str, extra: tuple[str, ...] = ()) -> list[dict]:
    base = ROOT / 'core' / name
    files = sorted(base.glob('*.hirsel')) + [
        f for sub in extra for f in sorted((base / sub).glob('*.hirsel'))
    ]
    return [
        {
            'file': str(f),
            'modules': list(f.relative_to(base).with_suffix('').parts),
            'signatures': name == 'core',
        }
        for f in files
    ]


def _manifest_sources(pkg_dir: Path, compiler: Path) -> list[dict]:
    manifest = hcfg.package(pkg_dir, compiler)
    return [
        {'file': str(pkg_dir / rel), 'modules': mod.split('.'), 'signatures': False}
        for rel, mod in manifest['sources'].items()
    ]


def _build_hq_binary(
    compiler: Path,
    runtime: Path,
    cc: Path | None,
    h3_dir: Path,
    quic_dir: Path,
    bitpack_dir: Path,
    out_dir: Path,
    *,
    backend: str,
    grants: list[str],
    output_name: str,
) -> Path:
    core = {'name': 'core', 'version': '1'}
    std = {'name': 'std', 'version': '1'}
    bitpack = {'name': 'bitpack', 'version': '1'}
    quic = {'name': 'quic', 'version': '1'}
    h3 = {'name': 'h3', 'version': '1'}
    qns = {'name': 'qns_endpoint', 'version': '1'}
    quic_sources = _manifest_sources(quic_dir, compiler)
    quic_sources += [
        {'file': str(QNS_DIR / file), 'modules': [module], 'signatures': False}
        for file, module in (('tls_status.hirsel', 'handshake'), ('quic_status.hirsel', 'quic'))
    ]
    packages = [
        {'package': core, 'dependencies': [], 'sources': _library_sources('core')},
        {'package': std, 'dependencies': [core], 'sources': _library_sources('std', ('sim', 'json'))},
        {'package': bitpack, 'dependencies': [core, std], 'sources': _manifest_sources(bitpack_dir, compiler)},
        {'package': quic, 'dependencies': [core, std, bitpack], 'sources': quic_sources},
        {'package': h3, 'dependencies': [core, std, quic, bitpack], 'sources': _manifest_sources(h3_dir, compiler)},
        {
            'package': qns,
            'dependencies': [core, std, quic, h3],
            'sources': [{'file': str(QNS_DIR / 'endpoint.hirsel'), 'modules': ['main'], 'signatures': False}],
        },
    ]
    inputs_file = out_dir / f'{output_name}-inputs.json'
    inputs_file.write_text(json.dumps({'core': core, 'packages': packages}))
    binary = out_dir / output_name
    cmd = [
        str(compiler), 'build', '--source-core', '--inputs', str(inputs_file),
        '--entry', 'qns_endpoint@1/main/main',
        '--backend', backend,
        '--runtime', str(runtime),
        '--set', 'build.root_limit=536870912',
        *grants,
        '-o', str(binary),
    ]
    if backend == 'llvm':
        cmd.append('--release')
    if cc is not None:
        cmd += ['--cc', str(cc)]
    res = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    if res.returncode or not binary.is_file():
        print(res.stdout[-12000:] + res.stderr[-12000:])
        raise SystemExit(f'QNS GATE build ({output_name}): FAILED')
    return binary


def _build_runner_h3_binary(
    compiler: Path,
    runtime: Path,
    cc: Path | None,
    out_dir: Path,
    *,
    backend: str,
    grants: list[str],
    output_name: str,
) -> Path:
    """Build core/programs/wire/qns_h3.hirsel against live runner.serve_edge_h3 (1189b64c)."""
    binary = out_dir / output_name
    cmd = [
        str(compiler), 'build', str(ROOT / 'core/programs/wire'),
        '--libraries', str(ROOT / 'core'),
        '--source-core',
        '--entry', 'hirsel.ai/wire@1/qns_h3/serve',
        '--backend', backend,
        '--runtime', str(runtime),
        '--set', 'build.root_limit=536870912',
        *grants,
        '-o', str(binary),
    ]
    if backend == 'llvm':
        cmd.append('--release')
    if cc is not None:
        cmd += ['--cc', str(cc)]
    res = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    if res.returncode or not binary.is_file():
        print(res.stdout[-12000:] + res.stderr[-12000:])
        raise SystemExit(f'QNS GATE build ({output_name}): FAILED')
    return binary


def stage_docker_context(
    compiler: Path,
    runtime: Path,
    cc: Path | None,
    h3_dir: Path,
    quic_dir: Path,
    bitpack_dir: Path,
    out_dir: Path,
    *,
    backend: str,
) -> Path:
    """Build both QNS container binaries and stage context/{endpoint-h3,endpoint-hq,Dockerfile,run_endpoint.sh}."""
    context = out_dir / 'context'
    shutil.rmtree(context, ignore_errors=True)
    context.mkdir(parents=True)
    hq_grants = [
        '--grant', 'Clock', '--grant', 'Random', '--grant', 'Stdout',
        '--grant', 'Net=UdpBind 0.0.0.0/0 1-65535;UdpSend 0.0.0.0/0 1-65535',
        '--dir', '/www', '--dir', '/downloads', '--dir', '/hq',
    ]
    h3_grants = [
        '--grant', 'Clock', '--grant', 'Random', '--grant', 'Stdout', '--grant', 'Stderr',
        '--grant', 'Tasks',
        '--grant', 'Net=UdpBind 0.0.0.0/0 1-65535;UdpSend 0.0.0.0/0 1-65535',
        '--dir', '/www', '--dir', '/hq',
    ]
    ep_hq = _build_hq_binary(
        compiler, runtime, cc, h3_dir, quic_dir, bitpack_dir, out_dir,
        backend=backend, grants=hq_grants, output_name='endpoint-hq',
    )
    ep_h3 = _build_runner_h3_binary(
        compiler, runtime, cc, out_dir,
        backend=backend, grants=h3_grants, output_name='endpoint-h3',
    )
    shutil.copy2(ep_hq, context / 'endpoint-hq')
    shutil.copy2(ep_h3, context / 'endpoint-h3')
    for name in ('Dockerfile', 'run_endpoint.sh'):
        shutil.copy2(QNS_DIR / name, context / name)
    for exe in ('endpoint-hq', 'endpoint-h3', 'run_endpoint.sh'):
        os.chmod(context / exe, 0o755)
    return context


def verify_case_dispatch() -> None:
    """Verify run_endpoint.sh honors QNS exit codes (0 for active cases, 127 for unsupported)."""
    script = QNS_DIR / 'run_endpoint.sh'
    for role in ('server', 'client'):
        for tc in (*QNS_CASES, 'unknown_case'):
            want = 0 if role == 'server' and tc in ACTIVE_CASES else 127
            res = subprocess.run(['bash', str(script), '--check-case', role, tc], capture_output=True, text=True)
            if res.returncode != want:
                raise SystemExit(f'QNS GATE dispatch: expected exit {want} for {role}/{tc}, got {res.returncode}')


def _generate_der_cert_and_key(hq_dir: Path) -> str:
    """Create a self-signed P-256 DER cert + PKCS#8 DER key in hq_dir; return leaf SHA-256 hex."""
    hq_dir.mkdir(parents=True, exist_ok=True)
    priv_pem = hq_dir / 'priv.pem'
    cert_pem = hq_dir / 'cert.pem'
    cert_der = hq_dir / 'cert-0.der'
    key_der = hq_dir / 'key.der'
    subprocess.run(
        ['openssl', 'ecparam', '-name', 'prime256v1', '-genkey', '-noout', '-out', str(priv_pem)],
        check=True, capture_output=True,
    )
    subprocess.run(
        [
            'openssl', 'req', '-x509', '-new', '-key', str(priv_pem), '-sha256', '-days', '10',
            '-subj', '/CN=localhost', '-addext', 'subjectAltName=DNS:localhost,DNS:server',
            '-out', str(cert_pem),
        ],
        check=True, capture_output=True,
    )
    subprocess.run(
        ['openssl', 'x509', '-in', str(cert_pem), '-outform', 'DER', '-out', str(cert_der)],
        check=True, capture_output=True,
    )
    subprocess.run(
        ['openssl', 'pkcs8', '-topk8', '-nocrypt', '-in', str(priv_pem), '-outform', 'DER', '-out', str(key_der)],
        check=True, capture_output=True,
    )
    return hashlib.sha256(cert_der.read_bytes()).hexdigest()


def _deterministic_payload(seed: str, size: int) -> bytes:
    out = bytearray()
    counter = 0
    while len(out) < size:
        out.extend(hashlib.sha256(f'{seed}:{counter}'.encode()).digest())
        counter += 1
    return bytes(out[:size])


def run_loopback_qualification(
    compiler: Path,
    runtime: Path,
    cc: Path | None,
    h3_dir: Path,
    quic_dir: Path,
    bitpack_dir: Path,
    out_dir: Path,
    *,
    backend: str,
) -> dict[str, dict]:
    """Qualify the HTTP/0.9 endpoint and live `runner.serve_edge_h3` over loopback UDP."""
    www = out_dir / 'www'
    downloads = out_dir / 'downloads'
    hq = out_dir / 'hq'
    www.mkdir(parents=True, exist_ok=True)
    downloads.mkdir(parents=True, exist_ok=True)
    pin = _generate_der_cert_and_key(hq)

    hq_local_grants = [
        '--grant', 'Clock', '--grant', 'Random', '--grant', 'Stdout',
        '--grant', 'Net=UdpBind 127.0.0.0/8 0-65535;UdpSend 127.0.0.0/8 0-65535',
        '--dir', str(www), '--dir', str(downloads), '--dir', str(hq),
    ]
    h3_local_grants = [
        '--grant', 'Clock', '--grant', 'Random', '--grant', 'Stdout', '--grant', 'Stderr',
        '--grant', 'Tasks',
        '--grant', 'Net=UdpBind 127.0.0.0/8 0-65535;UdpSend 127.0.0.0/8 0-65535',
        '--dir', str(www), '--dir', str(hq),
    ]
    ep_hq = _build_hq_binary(
        compiler, runtime, cc, h3_dir, quic_dir, bitpack_dir, out_dir,
        backend=backend, grants=hq_local_grants, output_name='endpoint-hq-local',
    )
    ep_h3 = _build_runner_h3_binary(
        compiler, runtime, cc, out_dir,
        backend=backend, grants=h3_local_grants, output_name='endpoint-h3-local',
    )

    fixtures: dict[str, bytes] = {
        'hs-1k.bin': _deterministic_payload('hs', 1024),
        'tx-a.bin': _deterministic_payload('tx-a', 128 * 1024),
        'tx-b.bin': _deterministic_payload('tx-b', 256 * 1024),
        'tx-c.bin': _deterministic_payload('tx-c', 512 * 1024),
        'retry-10k.bin': _deterministic_payload('retry', 10 * 1024),
        'resume-4k.bin': _deterministic_payload('resume', 4 * 1024),
        'early-a.bin': _deterministic_payload('early-a', 8 * 1024),
        'early-b.bin': _deterministic_payload('early-b', 32 * 1024),
        'h3-5k.bin': _deterministic_payload('h3-5k', 5 * 1024),
        'h3-10k.bin': _deterministic_payload('h3-10k', 10 * 1024),
        'h3-500k.bin': _deterministic_payload('h3-500k', 500 * 1024),
    }
    mux_names = [f'mux-{i:03d}.bin' for i in range(140)]
    for name in mux_names:
        fixtures[name] = _deterministic_payload(name, 64)
    for name, data in fixtures.items():
        (www / name).write_bytes(data)

    case_plans: list[tuple[str, Path, tuple[str, ...], list[str], list[str]]] = [
        ('handshake', ep_hq, ('server-local', 'handshake', '1'), ['hs-1k.bin'], []),
        ('transfer', ep_hq, ('server-local', 'transfer', '1'), ['tx-a.bin', 'tx-b.bin', 'tx-c.bin'], []),
        ('multiplexing', ep_hq, ('server-local', 'multiplexing', '1'), mux_names, []),
        ('retry', ep_hq, ('server-local', 'retry', '1'), ['retry-10k.bin'], []),
        ('resumption', ep_hq, ('server-local', 'resumption', '1'), ['hs-1k.bin', 'resume-4k.bin'], []),
        ('zerortt', ep_hq, ('server-local', 'zerortt', '1'), ['hs-1k.bin', 'early-a.bin', 'early-b.bin'], []),
        # Live 1189b64c runner.serve_edge_h3 Edge Front serving path (5 KB, 10 KB, 500 KB + 404).
        ('http3', ep_h3, ('server-local', '1'), ['h3-5k.bin', 'h3-10k.bin', 'h3-500k.bin'], ['missing-404.bin']),
    ]

    results: dict[str, dict] = {}
    for tc, server_bin, server_args, expected_files, missing_files in case_plans:
        for existing in downloads.iterdir():
            existing.unlink()
        proc, port = start_listening(server_bin, *server_args, stderr=subprocess.PIPE)
        try:
            client_cmd = [str(ep_hq), 'client-local', tc, str(port), pin, *expected_files, *missing_files]
            run = subprocess.run(client_cmd, capture_output=True, text=True, timeout=60)
        finally:
            stop_process(proc)
            stdout, stderr = proc.communicate()
            server_stdout = stdout.decode('utf-8', errors='replace')
            server_stderr = stderr.decode('utf-8', errors='replace')
        if run.returncode != 0:
            raise SystemExit(
                f'QNS GATE {tc}: FAILED (client exit {run.returncode})\n'
                f'client:\n{run.stdout}{run.stderr}\nserver:\n{server_stdout}{server_stderr}'
            )

        total_bytes = 0
        for name in expected_files:
            got_path = downloads / name
            if not got_path.is_file():
                raise SystemExit(
                    f'QNS GATE case {tc}: missing downloaded file {name}\n'
                    f'client stdout:\n{run.stdout}\nserver stderr:\n{server_stderr}'
                )
            got = got_path.read_bytes()
            if hashlib.sha256(got).digest() != hashlib.sha256(fixtures[name]).digest():
                raise SystemExit(f'QNS GATE case {tc}: SHA-256 mismatch for {name}')
            total_bytes += len(got)
        for name in missing_files:
            if (downloads / name).exists():
                raise SystemExit(f'QNS GATE case {tc}: unexpected file written for 404 {name}')
            if f'status {name} 404' not in run.stdout:
                raise SystemExit(f'QNS GATE case {tc}: expected 404 for {name}, stdout={run.stdout!r}')
        backend_label = 'runner.serve_edge_h3' if tc == 'http3' else 'quic-hq-interop'
        results[tc] = {
            'status': 'pass',
            'server': backend_label,
            'files': len(expected_files),
            'bytes': total_bytes,
        }
        client_lines = run.stdout.splitlines()
        if tc == 'resumption':
            evidence = 'resumption: resumed=true'
            if evidence not in client_lines:
                raise SystemExit(f'QNS GATE {tc}: missing negotiated PSK evidence\n{run.stdout}')
            results[tc]['resumed'] = True
            print(evidence, flush=True)
        if tc == 'zerortt':
            early_names = expected_files[1:]
            early_bytes = sum(len(f'GET /{name}\r\n'.encode()) for name in early_names)
            evidence = f'zerortt: resumed=true early_data_accepted=true early_data_bytes={early_bytes}'
            early_gets = sorted(line for line in server_stdout.splitlines() if line.startswith('early GET '))
            if evidence not in client_lines or early_gets != sorted(f'early GET {name}' for name in early_names):
                raise SystemExit(f'QNS GATE {tc}: missing early-data proof\n{run.stdout}\n{server_stdout}')
            results[tc].update(resumed=True, early_data_accepted=True, early_data_bytes=early_bytes)
            print(evidence, flush=True)
        print(f'QNS GATE {tc} ({backend_label}): PASS ({len(expected_files)} files, {total_bytes} bytes)', flush=True)

    return results


def run_docker_build(context: Path, tag: str) -> None:
    res = subprocess.run(['docker', 'build', '-t', tag, str(context)], capture_output=True, text=True)
    if res.returncode != 0:
        print(res.stdout + res.stderr)
        raise SystemExit(f'QNS GATE docker build ({tag}): FAILED')
    print(f'QNS GATE docker image built: {tag}', flush=True)


def run_qns_interop(qns_runner: Path, tag: str, peers: list[str], cases: list[str], out_dir: Path) -> None:
    """Invoke quic-interop-runner against the built Hirsel server image for selected peers."""
    runner_copy = out_dir / 'qns-runner'
    shutil.copytree(qns_runner, runner_copy, ignore=shutil.ignore_patterns('.git'))
    impl_file = runner_copy / 'implementations_quic.json'
    impls = json.loads(impl_file.read_text())
    impls['hirsel'] = {
        'image': tag,
        'url': 'https://github.com/hirsel-lang/hirsel',
        'role': 'server',
    }
    impl_file.write_text(json.dumps(impls, indent=2) + '\n')
    for peer in peers:
        json_out = out_dir / f'qns-{peer}.json'
        cmd = [
            sys.executable, 'run.py', '-d',
            '-s', 'hirsel', '-c', peer,
            '-t', ','.join(cases),
            '-l', str(out_dir / f'logs-{peer}'),
            '-j', str(json_out),
            '-r', f'hirsel={tag}',
        ]
        res = subprocess.run(cmd, cwd=runner_copy)
        if res.returncode != 0:
            raise SystemExit(f'QNS GATE interop against {peer}: FAILED (exit {res.returncode})')


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--compiler', type=Path, required=True)
    parser.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    parser.add_argument('--cc', type=Path, default=ROOT / 'tools/buck2/toolchains/llvm-files/bin/hirsel-clang')
    parser.add_argument('--h3-src', type=Path, default=os.environ.get('HIRSEL_QNS_H3_SRC'))
    parser.add_argument('--quic-src', type=Path, default=os.environ.get('HIRSEL_QNS_QUIC_SRC'))
    parser.add_argument('--bitpack-src', type=Path, default=os.environ.get('HIRSEL_QNS_BITPACK_SRC'))
    parser.add_argument('--backend', choices=['cranelift', 'llvm'], default='cranelift')
    parser.add_argument('--mode', choices=['prep', 'image', 'interop'], default='prep')
    parser.add_argument('--image-tag', default='hirsel-qns-h3:local')
    parser.add_argument('--qns-runner', type=Path, default=Path('/tmp/ref-qns-5209'))
    parser.add_argument('--peers', default='quiche,quinn')
    parser.add_argument('--cases', default=','.join(QNS_CASES))
    parser.add_argument('--json-out', type=Path)
    args = parser.parse_args()

    if args.runtime is None:
        parser.error('pass --runtime or set HIRSEL_CORE_RT_ARCHIVE')
    if args.h3_src is None or args.quic_src is None:
        parser.error('pass --h3-src and --quic-src (or set HIRSEL_QNS_H3_SRC / HIRSEL_QNS_QUIC_SRC)')
    if args.bitpack_src is None:
        parser.error('pass --bitpack-src or set HIRSEL_QNS_BITPACK_SRC')

    h3_dir = Path(args.h3_src).resolve()
    quic_dir = Path(args.quic_src).resolve()
    bitpack_dir = args.bitpack_src.resolve()

    verify_case_dispatch()

    with tempfile.TemporaryDirectory(prefix='qns-gate-') as tmp:
        out = Path(tmp)
        cc = args.cc.resolve() if args.cc.exists() else None
        context = stage_docker_context(
            args.compiler.resolve(), Path(args.runtime).resolve(), cc, h3_dir, quic_dir, bitpack_dir, out,
            backend=args.backend,
        )
        results = run_loopback_qualification(
            args.compiler.resolve(), Path(args.runtime).resolve(), cc, h3_dir, quic_dir, bitpack_dir, out,
            backend=args.backend,
        )
        if args.mode in ('image', 'interop'):
            run_docker_build(context, args.image_tag)
        if args.mode == 'interop':
            peers = [p.strip() for p in args.peers.split(',') if p.strip()]
            cases = [c.strip() for c in args.cases.split(',') if c.strip()]
            run_qns_interop(args.qns_runner.resolve(), args.image_tag, peers, cases, out)

        summary = {
            'mode': args.mode,
            'h3_rev': H3_REV,
            'quic_rev': QUIC_REV,
            'http3_server': 'runner.serve_edge_h3',
            'cases': results,
        }
        if args.json_out:
            args.json_out.parent.mkdir(parents=True, exist_ok=True)
            args.json_out.write_text(json.dumps(summary, indent=2) + '\n')

    print(
        f'QNS GATE: PASS ({len(ACTIVE_CASES)}/{len(QNS_CASES)} active verified incl. live runner.serve_edge_h3, '
        'client and unknown cases exit 127)',
        flush=True,
    )
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
