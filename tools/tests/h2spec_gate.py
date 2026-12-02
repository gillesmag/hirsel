#!/usr/bin/env python3
"""Run h2spec in strict mode against the Edge Front's HTTP/2 path.

The fixture is core/programs/wire/h2spec.hirsel: the TLS edge (ALPN h2, http/1.1) for
`localhost` on 127.0.0.1, handing connections to a Front group whose Place serves `GET /`
and `POST /`. h2spec (summerwind/h2spec 2.6.0, pinned by sha256 as //tools/buck2:h2spec) is the
oracle: the gate requires all 147 strict cases to execute with zero skips, all 145 non-excluded
cases passing, and only the two documented upstream h2spec 2.6.0 hardcoded-4096 bugs failing.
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
from wire_process import start_listening, stop_process

# h2spec 2.6.0 in strict mode (pinned as //tools/buck2:h2spec): RFC 9113 generic and section
# cases plus RFC 7541.
STRICT_CASES = 147

# Documented upstream h2spec v2.6.0 hardcoded-4096 encoder bugs under Runner's 128-byte
# SETTINGS_HEADER_TABLE_SIZE cap (core/programs/runner/runner-front-h2.hirsel):
#   - generic/5/15 (generic/5_hpack.go): prepends two raw HPACK Dynamic Table Size Updates
#     (128 then 4096: \x3f\x61\x3f\xe1\x1f), exceeding the server's negotiated 128-byte cap.
#     Per RFC 7541 §4.2 and §6.3, an update larger than SETTINGS_HEADER_TABLE_SIZE is a
#     decoding error that the server MUST reject.
#   - http2/6.10/1 (http2/6_10_continuation.go): h2spec's Conn.Handshake acknowledges peer
#     SETTINGS without resizing its HPACK encoder from the 4096-byte default, so the second
#     CONTINUATION frame references a ~4040-byte `x-dummy0` dynamic entry at index 62 that
#     cannot exist in the server's 128-byte dynamic table (RFC 7541 §4.2).
# Enforced as an exact set: any other failure, any skip, any count mismatch, or either bug
# starting to pass (e.g. after upgrading h2spec) fails the gate loudly with the exact diff.
UPSTREAM_H2SPEC_2_6_0_BUGS = frozenset({
    'generic/5/15',
    'http2/6.10/1',
})

ROOT_GROUPS = {
    'Generic tests for HTTP/2 server': 'generic',
    'Hypertext Transfer Protocol Version 2 (HTTP/2)': 'http2',
    'HPACK: Header Compression for HTTP/2': 'hpack',
}
ANSI_RE = re.compile(r'\x1b\[[0-9;]*[A-Za-z]')
SECTION_RE = re.compile(r'^( +)(\d+(?:\.\d+)*)\. ')
PASS_RE = re.compile(r'^( +)✔ (\d+): ')
FAIL_RE = re.compile(r'^( +)× (\d+): ')
SKIP_RE = re.compile(r'^( +)(\d+): ')
SUMMARY_RE = re.compile(r'^(\d+) tests, (\d+) passed, (\d+) skipped, (\d+) failed$')


def parse_h2spec_stdout(raw_stdout):
    """Parse per-case results directly from h2spec --strict stdout.

    h2spec v2.6.0's JUnit XML reporter embeds failure text with Go's `,innerxml` tag
    (unescaped), so error strings containing XML-special characters produce malformed XML.
    Stdout preserves every section, case ID, outcome, and summary count without relying on XML.
    """
    passed, failed, skipped = set(), set(), set()
    root = section = None
    section_indent = 0
    in_results = True
    summary = None

    # Split strictly on '\n' so h2spec's '\r' progress resets stay paired with their outcome.
    for raw_line in raw_stdout.split('\n'):
        line = ANSI_RE.sub('', raw_line.rsplit('\r', 1)[-1])
        stripped = line.strip()
        if in_results and (stripped == 'Failures:' or line.startswith('Finished in ')):
            in_results = False
        if not in_results:
            if match := SUMMARY_RE.match(stripped):
                summary = tuple(int(group) for group in match.groups())
            continue
        if line in ROOT_GROUPS:
            root = ROOT_GROUPS[line]
            section = None
            section_indent = 0
            continue
        if match := SECTION_RE.match(line):
            section_indent = len(match.group(1))
            section = match.group(2)
            continue
        if root is None or section is None:
            continue
        case_indent = section_indent + 2
        for pattern, bucket in ((PASS_RE, passed), (FAIL_RE, failed), (SKIP_RE, skipped)):
            if (match := pattern.match(line)) and len(match.group(1)) == case_indent:
                case_id = f'{root}/{section}/{match.group(2)}'
                if case_id in passed or case_id in failed or case_id in skipped:
                    raise ValueError(f'duplicate h2spec case result: {case_id}')
                bucket.add(case_id)
                break

    if summary is None:
        raise ValueError('missing h2spec summary line')
    total, sum_passed, sum_skipped, sum_failed = summary
    parsed_total = len(passed) + len(failed) + len(skipped)
    if (total, sum_passed, sum_skipped, sum_failed) != (
            parsed_total, len(passed), len(skipped), len(failed)):
        raise ValueError(
            f'stdout parse mismatch: summary=({total} total, {sum_passed} passed, '
            f'{sum_skipped} skipped, {sum_failed} failed) vs parsed=({parsed_total} total, '
            f'{len(passed)} passed, {len(skipped)} skipped, {len(failed)} failed)')
    return passed, failed, skipped


def evaluate_results(passed, failed, skipped):
    """Return a list of violation messages (empty iff the strict 145/147 contract holds)."""
    errors = []
    executed = len(passed) + len(failed) + len(skipped)
    if executed != STRICT_CASES:
        errors.append(f'executed {executed} cases, expected {STRICT_CASES}')
    if skipped:
        errors.append(f'unexpected skipped ({len(skipped)}): {", ".join(sorted(skipped))}')
    unexpected_failures = sorted(failed - UPSTREAM_H2SPEC_2_6_0_BUGS)
    if unexpected_failures:
        errors.append(
            f'unexpected failures ({len(unexpected_failures)}): {", ".join(unexpected_failures)}')
    missing_expected_failures = sorted(UPSTREAM_H2SPEC_2_6_0_BUGS - failed)
    if missing_expected_failures:
        errors.append(
            f'expected upstream h2spec 2.6.0 bug failures did not fail '
            f'({len(missing_expected_failures)}): {", ".join(missing_expected_failures)}')
    expected_passed = STRICT_CASES - len(UPSTREAM_H2SPEC_2_6_0_BUGS)
    if not errors and len(passed) != expected_passed:
        errors.append(f'passed {len(passed)} cases, expected {expected_passed}')
    return errors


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
            # The 2.6.0 release binary is Go 1.12, which offers TLS 1.3 only on request.
            env = dict(os.environ, GODEBUG='tls13=1')
            run = subprocess.run([str(h2spec), '--strict', '-t', '-k', '-h', 'localhost', '-p', str(port),
                                  '-o', '5'], env=env, capture_output=True)
        finally:
            stop_process(process)
        raw_stdout = run.stdout.decode('utf-8', errors='replace')
        stderr = run.stderr.decode('utf-8', errors='replace')
        print(raw_stdout.replace('\r', '\n')[-4000:])
        try:
            passed, failed, skipped = parse_h2spec_stdout(raw_stdout)
        except ValueError as error:
            if stderr:
                print(stderr)
            print(f'H2SPEC GATE: FAILED ({error})')
            return 1
        executed = len(passed) + len(failed) + len(skipped)
        expected_note = ', '.join(sorted(UPSTREAM_H2SPEC_2_6_0_BUGS))
        print(f'H2SPEC GATE: {len(passed)}/{STRICT_CASES} strict passed ({executed} executed), '
              f'{len(failed)} failed (expected upstream h2spec 2.6.0 bugs: {expected_note}), '
              f'{len(skipped)} skipped')
        violations = evaluate_results(passed, failed, skipped)
        if violations:
            if stderr:
                print(stderr)
            for violation in violations:
                print(f'H2SPEC GATE DIFF: {violation}')
            print('H2SPEC GATE: FAILED')
            return 1
    print('H2SPEC GATE: PASS')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
