#!/usr/bin/env python3
"""Fast tracked-file hygiene gates: byte-size cap, hostname/URL leak guard, notice-sources paths."""

import json
import os
from pathlib import Path
import subprocess
import sys


MAX_TRACKED_BYTES = 512 * 1024

# Prefixes and exact filenames permitted to exceed MAX_TRACKED_BYTES.
LARGE_FILE_PREFIXES = (
    'core/vendor/',  # Vendored store package blobs.
    'tools/native-toolchain/',  # Native toolchain pins and ABI metadata.
)
LARGE_FILE_NAMES = {
    'Cargo.lock',  # Workspace Rust dependency lockfile.
    'NOTICES.md',  # Generated release third-party notices (x86_64).
    'NOTICES-aarch64.md',  # Generated release third-party notices (aarch64).
}
LARGE_FILE_ALLOWLIST = {
    'core/core/tests/vectors/int/scalar.txt',  # Exhaustive integer boundary test vectors.
    'core/core/tests/vectors/mldsa65/acvp/ML-DSA-sigGen-FIPS204/prompt.json',  # NIST ACVP FIPS-204 vector.
    'core/core/tests/vectors/mldsa65/acvp/ML-DSA-sigVer-FIPS204/prompt.json',  # NIST ACVP FIPS-204 vector.
    'core/core/tests/vectors/mldsa65/mldsa_65_sign_seed_test.json',  # ML-DSA-65 KAT signing vector.
    'core/core/tests/vectors/mldsa65/mldsa_65_verify_test.json',  # ML-DSA-65 KAT verify vector.
    'core/corpus/m1/bfs/inputs/normal.txt',  # M1 BFS benchmark corpus input.
    'core/corpus/m1/pipeline/inputs/normal.txt',  # M1 pipeline benchmark corpus input.
    'core/front/fixtures/float-simd/words.jsonl',  # SEM-11 float SIMD word-level oracle fixture.
    'core/programs/runner/runner_wire.hirsel',  # Generated Runner wire frame vectors.
    'core/programs/store/STORE-SPEC.md',  # Store architecture and format specification.
    'core/std/tests/string_normalization.hirsel',  # Unicode normalization conformance test suite.
    'core/std/tests/vectors/float/circular.txt',  # Float circular kernel oracle vectors.
    'core/std/tests/vectors/float/transcendental.txt',  # Float transcendental oracle vectors.
    'core/std/tests/vectors/sha512/SHA384LongMsg.rsp',  # NIST SHA-384 CAVP vector.
    'core/std/tests/vectors/sha512/SHA512LongMsg.rsp',  # NIST SHA-512 CAVP vector.
    # Generated HCFG witnesses carry the checked deployment and edge-policy rule images.
    'crates/hirsel-config-schema/rules/pkg_v1.Package.witness',
    'crates/hirsel-config-schema/rules/pkg_v1.Stack.witness',
    'crates/hirsel-config-schema/rules/pkg_v1.Workspace.witness',
    'crates/hirsel-core-rt/src/units_ledger_law.trace',  # Runtime units ledger law trace fixture.
    'editors/tree-sitter-hirsel/data/src/parser.c',  # Generated tree-sitter data grammar parser.
    'editors/tree-sitter-hirsel/src/parser.c',  # Generated tree-sitter Hirsel grammar parser.
    'tools/toolchain-dist/licenses/arm-gnu-14.3.rel1/license.txt',  # Upstream Arm GNU license text.
}

# Concatenated so this module does not itself match the forbidden substrings.
FORBIDDEN_PATTERNS = (
    'bazelbox' + '-',
    'turbo2' + '-',
    'SamGalanakis/' + 'hirsel-lang',
)

# Existing tracked files carrying legacy hostnames or repo URLs awaiting cleanup in other lanes.
FORBIDDEN_ALLOWLIST = {
    'NOTICES-aarch64.md',  # Regenerated when native toolchain lock URLs move off legacy repo (C6).
    'NOTICES.md',  # Regenerated when native toolchain lock URLs move off legacy repo (C6).
    'bench/awfy/fixtures/fair/fair.json',  # Legacy recorded benchmark environment fixture.
    'bench/awfy/perf_suites.py',  # Existing perf-board host class mapping.
    'bench/awfy/sr_perf_fixture.py',  # Existing perf-board test fixture host label.
    'bench/awfy/test_measure.py',  # Existing perf-board measurement unit test host label.
    'bench/perf-sr.md',  # Existing S&R perf runner documentation.
    'core/M1-NATIVE-ENVIRONMENT.json',  # Recorded M1 native baseline environment metadata.
    'core/std/tests/vectors/zstd/generate.py',  # Existing zstd vector generator header comment.
    'core/std/tests/zstd.hirsel',  # Existing zstd vector source provenance comment.
    'core/tools/timing_shield.py',  # Existing timing-shield host profile comment.
    'core/twins/M1-MATCHED-ENVIRONMENT.json',  # Recorded M1 matched twin environment metadata.
    'crates/hirsel-core-rt/measure-wake.py',  # Existing wake benchmark runner host default.
    'docs/ops/schema-evolution-cost.md',  # Existing ops doc awaiting Phase 1 D4 cleanup.
    'tools/hirsel_canary.slice',  # Existing disabled canary slice awaiting Phase 1 T5 cleanup.
    'tools/native-toolchain/README.md',  # Existing native toolchain README awaiting C6 URL move.
    'tools/native-toolchain/llvm-23.lock',  # Pinned LLVM lock URL awaiting C6 release move.
    'tools/native-toolchain/native.lock.json',  # Pinned native lock URL awaiting C6 release move.
    'tools/perf_canary_runner.py',  # Existing perf canary host identifier.
    'tools/perf_schedule.py',  # Existing perf schedule host class configuration.
    'tools/perf_sr.py',  # Existing S&R perf runner host class configuration.
    'tools/tests/test_board_freshness.py',  # Existing board freshness test fixture host label.
    'tools/tests/test_fast_perf_canary.py',  # Existing fast perf canary test fixture host label.
}

NOTICE_SOURCES = 'tools/toolchain-dist/notice-sources.json'


def _git_ls_files(root):
    out = subprocess.check_output(['git', 'ls-files', '-z'], cwd=root)
    return [path for path in os.fsdecode(out).split('\0')[:-1] if path]


def _large_file_allowed(path):
    return (path in LARGE_FILE_ALLOWLIST
            or Path(path).name in LARGE_FILE_NAMES
            or path.startswith(LARGE_FILE_PREFIXES))


def check_file_sizes(root, tracked=None):
    """Fail if any tracked file exceeds 512 KiB outside the explicit allowlist."""
    tracked = _git_ls_files(root) if tracked is None else tracked
    errors = []
    for rel in tracked:
        if _large_file_allowed(rel):
            continue
        file = root / rel
        try:
            st = file.lstat()
        except FileNotFoundError:
            continue
        if not file.is_symlink() and file.is_file() and st.st_size > MAX_TRACKED_BYTES:
            errors.append(
                f'{rel}: {st.st_size / 1024:.1f} KiB exceeds {MAX_TRACKED_BYTES // 1024} KiB tracked-file limit; '
                'avoid committing large artifacts or add a justified entry to LARGE_FILE_ALLOWLIST in '
                'tools/check_repo_hygiene.py.'
            )
    return errors


def check_forbidden_strings(root):
    """Fail on leaked internal hostnames or legacy repo URLs in unlisted tracked files."""
    cmd = ['git', 'grep', '-l', '-I', '-F']
    for pattern in FORBIDDEN_PATTERNS:
        cmd.extend(('-e', pattern))
    result = subprocess.run(cmd, cwd=root, capture_output=True, text=True)
    if result.returncode == 1:
        return []
    if result.returncode != 0:
        raise RuntimeError(f'git grep failed ({result.returncode}): {result.stderr.strip()}')
    errors = []
    for rel in sorted(line for line in result.stdout.splitlines() if line):
        if rel not in FORBIDDEN_ALLOWLIST:
            errors.append(
                f'{rel}: contains forbidden internal hostname or legacy repo URL '
                f'({", ".join(FORBIDDEN_PATTERNS)}).'
            )
    return errors


def _notice_source_paths(data):
    paths = []
    for key in ('rust_lock', 'llvm_lock'):
        if key in data:
            paths.append(data[key])
    paths.extend(data.get('adapted_source_notices', ()))
    for runtime in data.get('host_runtimes', {}).values():
        paths.extend(runtime.get('texts', {}).keys())
    for override in data.get('host_overrides', {}).values():
        if 'notice_record' in override:
            paths.append(override['notice_record'])
        for runtime in override.get('host_runtimes', {}).values():
            paths.extend(runtime.get('texts', {}).keys())
    return paths


def check_notice_sources(root):
    """Fail if any repo path referenced by tools/toolchain-dist/notice-sources.json is missing."""
    manifest = root / NOTICE_SOURCES
    if not manifest.is_file():
        return []
    data = json.loads(manifest.read_text(encoding='utf-8'))
    errors = []
    for rel in sorted(set(_notice_source_paths(data))):
        if not (root / rel).is_file():
            errors.append(f'{NOTICE_SOURCES}: referenced file does not exist: {rel}')
    return errors


def check(root):
    root = Path(root)
    errors = []
    errors.extend(check_file_sizes(root))
    errors.extend(check_forbidden_strings(root))
    errors.extend(check_notice_sources(root))
    for error in errors:
        print(f'repo hygiene: {error}', file=sys.stderr)
    return not errors


if __name__ == '__main__':
    sys.exit(0 if check(Path(__file__).resolve().parents[1]) else 1)
