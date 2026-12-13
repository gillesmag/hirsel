#!/usr/bin/env python3
"""Run h3spec against the Edge Front's HTTP/3 path.

The fixture is core/programs/wire/qns_h3.hirsel in `server-h3spec` mode: live
`runner.serve_edge_h3` on 127.0.0.1 for `localhost`, with a fleet ticket key so 0-RTT cases run.
h3spec (kazu-yamamoto/h3spec 0.1.15, pinned by sha256 as //tools/buck2:h3spec) is the oracle:
every case names the RFC 9000/9001/9114/9204 error the server must send. h3spec validates the
fixture's certificate against the fixture's own CA, so no case runs unverified.

The default run skips the real reds listed in REAL_REDS and requires every other case to execute
and pass, except the exact upstream h3spec bugs in UPSTREAM_H3SPEC_0_1_15_BUGS, which must fail.
`--red <slug>` runs one real red alone, RED_RUNS times against one fixture, and passes only when
every run passes;
each is its own target (//:core-h3spec-<slug>) with an entry in tools/ci/known-reds.toml.
"""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools/tests'))
import qns_gate
from wire_process import start_listening, stop_process

# h3spec 0.1.15: 44 QUIC server cases and 42 HTTP/3 server cases.
H3SPEC_CASES = 86

# Upstream h3spec 0.1.15 bugs (tag v0.1.15 = 03533f5e, HTTP3Error.hs unchanged to 45444f7):
#   - "MUST NOT buffer an over-long frame on a control stream" (HTTP3Error.hs:293-298, frame
#     built by overLongFrame at :708-709) sends a GOAWAY frame whose length field is 2^30 after
#     SETTINGS and accepts only H3_EXCESSIVE_LOAD. The Front refuses the oversized GOAWAY with
#     H3_FRAME_ERROR (0x106): RFC 9114 §7.1 says a frame payload with bytes beyond its fields
#     "MUST be treated as a connection error of type H3_FRAME_ERROR", and §10.5 makes
#     H3_EXCESSIVE_LOAD a MAY. h3spec rejects the MUST-conformant code.
# Enforced as an exact map of case -> required wire close snippet: any other failure, this case
# passing, or a different/missing close error (e.g., timeout or wrong code) fails the gate.
UPSTREAM_H3SPEC_0_1_15_BUGS = {
    'HTTP/3 servers/MUST NOT buffer an over-long frame on a control stream [HTTP/3 7.1]': (
        'ApplicationProtocolErrorIsReceived (ApplicationProtocolError 262)'
    ),
}

# Positive control reused for the negative CA trust check (must fail with TLSUnknownCa, 0 ALPN).
CA_NEGATIVE_CONTROL = 'HTTP/3 servers/MUST accept TE with trailers [HTTP/3 4.2]'

# Real Front reds, each a //:core-h3spec-<slug> leaf with a tools/ci/known-reds.toml entry. The fix
# that turns one green deletes it here, its leaf in tools/buck2/runner_gates.py and its entry, so
# the case rejoins //:core-h3spec.
REAL_REDS = {}
RED_RUNS = 20

# h3spec's client logs a connection's ALPN and addresses only when its TLS handshake callback ends
# (quic Network/QUIC/Handshake.hs `done`), after 1-RTT is ready and the case has begun sending. A
# server that closes the connection at once with the case's error can end it before that log, most
# often on a loaded host: the case still ran, over 1-RTT, but its trace has no block. Such a case
# runs again alone against a fresh fixture, up to EVIDENCE_RUNS times, until a run shows the block;
# that run must give the same result and the same `h3` and `127.0.0.1:<port>` evidence.
EVIDENCE_RUNS = 5

GROUPS = ('QUIC servers', 'HTTP/3 servers')
CASE_RE = re.compile(r'^  (\S.*) \[([✔✘‐])\]$')
SUMMARY_RE = re.compile(r'^(\d+) examples?, (\d+) failures?(?:, (\d+) pending)?$')
ALPN_RE = re.compile(r'^ALPN: (.+)$')
REMOTE_ADDR_RE = re.compile(r'^Remote SockAddr: (.+)$')


def parse_h3spec_stdout(stdout):
    """Map each case (`<group>/<name>`) to ('✔'|'✘'|'‐', debug_lines), checked against summary."""
    results, traces, group, pending_lines = {}, {}, None, []
    for line in stdout.split('\n'):
        if line in GROUPS:
            group = line
            pending_lines = []
            continue
        if line == 'Failures:' or line.startswith('Finished in '):
            group = None
            pending_lines = []
            continue
        if match := SUMMARY_RE.match(line.strip()):
            summary = tuple(int(n or 0) for n in match.groups())
            continue
        if group and (match := CASE_RE.match(line)):
            case = f'{group}/{match.group(1)}'
            if case in results:
                raise ValueError(f'duplicate h3spec case result: {case}')
            results[case] = match.group(2)
            traces[case] = pending_lines
            pending_lines = []
        elif group:
            pending_lines.append(line)
    try:
        examples, failures, pending = summary
    except NameError:
        raise ValueError('missing h3spec summary line') from None
    parsed = (len(results), sum(r == '✘' for r in results.values()), sum(r == '‐' for r in results.values()))
    if parsed != (examples, failures, pending):
        raise ValueError(f'stdout parse mismatch: summary={summary} vs parsed={parsed}')
    return results, traces


def connection_evidence(case, lines, port):
    """Violations of `case` negotiating ALPN `h3` against `127.0.0.1:<port>` in its trace `lines`."""
    errors = []
    alpns = [m.group(1) for line in lines if (m := ALPN_RE.match(line))]
    if alpns != ['h3']:
        errors.append(f'{case}: expected ALPN [\'h3\'], got {alpns!r}')
    if port is not None:
        addrs = [m.group(1) for line in lines if (m := REMOTE_ADDR_RE.match(line))]
        if addrs != [f'127.0.0.1:{port}']:
            errors.append(f'{case}: expected Remote SockAddr [{f"127.0.0.1:{port}"!r}], got {addrs!r}')
    return errors


def unlogged(results, traces):
    """HTTP/3 cases whose trace has no connection block at all (see EVIDENCE_RUNS)."""
    return sorted(case for case in results if case.startswith('HTTP/3 servers/')
                  and not any(ALPN_RE.match(line) or REMOTE_ADDR_RE.match(line)
                              for line in traces.get(case, ())))


def evaluate(results, skipped, expected_failed, *, traces=None, port=None, rerun=frozenset()):
    """Violations of the exact contract: H3SPEC_CASES - len(skipped) cases executed, none pending,
    the failures exactly `expected_failed` with their required wire close evidence, and every
    HTTP/3 case negotiating ALPN `h3` against `127.0.0.1:<port>`; the connection evidence of a
    case in `rerun` is checked by its own run (rerun_evidence) instead."""
    errors = []
    expected_executed = H3SPEC_CASES - len(skipped)
    if len(results) != expected_executed:
        errors.append(f'executed {len(results)} cases, expected {expected_executed}')
    if ran_skipped := sorted(skipped & results.keys()):
        errors.append(f'skipped cases ran: {", ".join(ran_skipped)}')
    if pending := sorted(case for case, r in results.items() if r == '‐'):
        errors.append(f'pending ({len(pending)}): {", ".join(pending)}')
    failed = {case for case, r in results.items() if r == '✘'}
    expected_keys = set(expected_failed)
    if unexpected := sorted(failed - expected_keys):
        errors.append(f'unexpected failures ({len(unexpected)}): {", ".join(unexpected)}')
    if missing := sorted(expected_keys - failed):
        errors.append(f'expected failures passed or did not run ({len(missing)}): {", ".join(missing)}')
    if traces is not None:
        for case, required_close in sorted(expected_failed.items()):
            if case in failed and not any(required_close in line for line in traces.get(case, ())):
                errors.append(f'{case}: missing required close evidence {required_close!r}')
        for case in sorted(c for c in results if c.startswith('HTTP/3 servers/') and c not in rerun):
            errors.extend(connection_evidence(case, traces.get(case, ()), port))
    return errors


def rerun_evidence(server, h3spec, hq, out, case, result, expected_failed):
    """Run `case` alone against fresh fixtures until a run logs its connection block; violations of
    that run giving `result`, its required close evidence, and the `h3` and address evidence."""
    for _ in range(EVIDENCE_RUNS):
        process, port = start_listening(server, 'server-h3spec', '1', stderr=subprocess.DEVNULL)
        try:
            _, stdout, _ = run_h3spec(h3spec, port, hq, out, ['-m', f'/{case}/'])
        finally:
            stop_process(process)
        try:
            results, traces = parse_h3spec_stdout(stdout)
        except ValueError as error:
            return [f'{case}: evidence run: {error}']
        if results != {case: result}:
            return [f'{case}: evidence run gave {results}, the full run {result!r}']
        lines = traces[case]
        if unlogged(results, traces):
            continue
        errors = connection_evidence(case, lines, port)
        if case in expected_failed and not any(expected_failed[case] in line for line in lines):
            errors.append(f'{case}: evidence run missing required close evidence {expected_failed[case]!r}')
        return errors
    return [f'{case}: no connection block in the full run or {EVIDENCE_RUNS} runs alone']


def build(compiler, runtime, cc, out):
    """The qns_h3 endpoint with its www, hq and fleet KEK grants; returns (binary, hq dir)."""
    www, hq = out / 'www', out / 'hq'
    www.mkdir()
    qns_gate._generate_der_cert_and_key(hq)
    grants = [
        '--grant', 'Clock', '--grant', 'Random', '--grant', 'Stdout', '--grant', 'Stderr',
        '--grant', 'Tasks',
        '--grant', 'Net=UdpBind 127.0.0.0/8 0-65535;UdpSend 127.0.0.0/8 0-65535',
        '--dir', str(www), '--dir', str(hq),
        '--grant', f'Secret:kek=file:{out / "kek.bin"} wrap',
    ]
    binary = qns_gate._build_runner_h3_binary(compiler, runtime, cc, out, backend='cranelift',
                                              grants=grants, output_name='h3spec-serve')
    return binary, hq


def run_h3spec(h3spec, port, hq, out, selection, *, trust_fixture_ca=True):
    """One h3spec run against the fixture on `port`; returns (returncode, stdout, stderr)."""
    # Trust only the fixture's self-signed certificate (or nothing for the negative CA control).
    no_system_roots = out / 'no-system-roots'
    no_system_roots.mkdir(exist_ok=True)
    if trust_fixture_ca:
        cert_file = hq / 'cert.pem'
    else:
        cert_file = out / 'empty-ca.pem'
        cert_file.touch()
    env = dict(os.environ, SSL_CERT_FILE=str(cert_file), SSL_CERT_DIR=str(no_system_roots),
               SYSTEM_CERTIFICATE_PATH=str(no_system_roots))
    run = subprocess.run([str(h3spec), '--debug', *selection, 'localhost', str(port)], env=env, capture_output=True)
    return run.returncode, run.stdout.decode('utf-8', errors='replace'), run.stderr.decode('utf-8', errors='replace')


def verify_negative_ca_control(h3spec, port, hq, out):
    """Prove h3spec rejects the server when the isolated fixture CA is absent."""
    code, stdout, stderr = run_h3spec(h3spec, port, hq, out, ['-m', f'/{CA_NEGATIVE_CONTROL}/'],
                                      trust_fixture_ca=False)
    combined = stdout + '\n' + stderr
    results, _ = parse_h3spec_stdout(stdout)
    errors = []
    if code == 0 or results != {CA_NEGATIVE_CONTROL: '✘'}:
        errors.append(f'negative CA control did not fail as expected: exit={code} results={results}')
    if 'TLSUnknownCa' not in combined:
        errors.append('negative CA control missing TLSUnknownCa diagnostic')
    if any(ALPN_RE.match(line) for line in combined.splitlines()):
        errors.append('negative CA control unexpectedly negotiated ALPN')
    return errors, combined


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--compiler', type=Path, required=True)
    parser.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    parser.add_argument('--cc', type=Path, default=ROOT / 'tools/buck2/toolchains/llvm-files/bin/hirsel-clang')
    parser.add_argument('--h3spec', type=Path, default=os.environ.get('HIRSEL_H3SPEC'))
    parser.add_argument('--red', choices=sorted(REAL_REDS), help='run this one real red alone')
    args = parser.parse_args()
    if args.runtime is None:
        parser.error('pass --runtime or set HIRSEL_CORE_RT_ARCHIVE')
    if args.h3spec is None:
        parser.error('pass --h3spec or set HIRSEL_H3SPEC (//tools/buck2:h3spec)')
    label = f'H3SPEC GATE ({args.red})' if args.red else 'H3SPEC GATE'
    with tempfile.TemporaryDirectory(prefix='h3spec-gate-') as tmp:
        out = Path(tmp)
        server, hq = build(args.compiler.resolve(), args.runtime.resolve(),
                           args.cc.resolve() if args.cc.exists() else None, out)
        h3spec = args.h3spec.resolve()
        process, port = start_listening(server, 'server-h3spec', '1', stderr=subprocess.DEVNULL)
        try:
            if args.red:
                # A red passes only when it passes RED_RUNS runs in a row against one fixture, so a
                # racy red stays red.
                case = REAL_REDS[args.red]
                for attempt in range(RED_RUNS):
                    _, stdout, stderr = run_h3spec(h3spec, port, hq, out, ['-m', f'/{case}/'])
                    try:
                        results, _ = parse_h3spec_stdout(stdout)
                    except ValueError as error:
                        results = {'parse': str(error)}
                    if results != {case: '✔'}:
                        print(stdout[-6000:] + stderr[-4000:])
                        print(f'{label}: FAILED on run {attempt + 1}/{RED_RUNS}: {results}')
                        return 1
                print(f'{label}: PASS ({RED_RUNS}/{RED_RUNS} runs)')
                return 0
            ca_errors, ca_output = verify_negative_ca_control(h3spec, port, hq, out)
            if ca_errors:
                print(ca_output[-4000:])
                for error in ca_errors:
                    print(f'{label} DIFF: {error}')
                print(f'{label}: FAILED')
                return 1
            skipped = set(REAL_REDS.values())
            selection = [arg for case in sorted(skipped) for arg in ('-s', f'/{case}/')]
            _, stdout, stderr = run_h3spec(h3spec, port, hq, out, selection)
        finally:
            stop_process(process)
        print(stdout[-6000:])
        try:
            results, traces = parse_h3spec_stdout(stdout)
        except ValueError as error:
            print(stderr[-4000:])
            print(f'{label}: FAILED ({error})')
            return 1
        rerun = unlogged(results, traces)
        violations = [error for case in rerun
                      for error in rerun_evidence(server, h3spec, hq, out, case, results[case],
                                                  UPSTREAM_H3SPEC_0_1_15_BUGS)]
    passed = sum(r == '✔' for r in results.values())
    print(f'{label}: {len(results)} executed, {passed} passed, {len(results) - passed} failed or pending '
          f'(expected upstream h3spec 0.1.15 failures: {len(UPSTREAM_H3SPEC_0_1_15_BUGS)}; '
          f'real reds run by their own targets: {len(skipped)}; negative CA control: TLSUnknownCa; '
          f'connection evidence from runs alone: {len(rerun)})')
    violations = evaluate(results, skipped, UPSTREAM_H3SPEC_0_1_15_BUGS, traces=traces, port=port,
                          rerun=frozenset(rerun)) + violations
    if violations:
        print(stderr[-4000:])
        for violation in violations:
            print(f'{label} DIFF: {violation}')
        print(f'{label}: FAILED')
        return 1
    print(f'{label}: PASS')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
