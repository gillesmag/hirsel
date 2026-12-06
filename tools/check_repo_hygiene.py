#!/usr/bin/env python3
"""Fast tracked-file hygiene gates: byte-size cap, private reference guard, notice-sources paths,
and a private store key always paired with a private cache."""

import ast
import json
import os
from pathlib import Path
import re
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
    'core/programs/runner/RUNNER-SPEC.md',  # Runner architecture and wire specification.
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

# Assemble the literals so the checker does not match itself.
HOME_PATH = '/' + 'home/'
WORKSPACE_PATH = '/' + 'workspace/'
PRIVATE_BRIEFS = 'hirsel' + '-briefs'
LEGACY_REPO = 'SamGalanakis/' + 'hirsel'
TAILNET_SUFFIX = '.ts' + '.net'
INTERNAL_HOSTS = ('bazelbox' + '-', 'turbo2' + '-', 'personal' + '-netcup')

# Match absolute paths and file URIs at token boundaries. Slashes inside
# relative paths, JSON pointers and shell variable expansions continue a token.
PATH_START = r"(?<![\w./$~+-])(?:file:(?://[^/\s\"'`<>]*)?)?"
FORBIDDEN_PATTERNS = (
    ('private home path', PATH_START + HOME_PATH + r'(?!alice(?:[^\w.-]|$))[\w.-]+'),
    ('private workspace path', PATH_START + WORKSPACE_PATH),
    ('private briefs reference', re.escape(PRIVATE_BRIEFS)),
    ('legacy repository URL', re.escape(LEGACY_REPO) + r'(?:-lang|(?![\w-]))'),
    ('internal hostname', '|'.join(map(re.escape, INTERNAL_HOSTS))),
    ('private tailnet domain', re.escape(TAILNET_SUFFIX) + r'(?![\w-])'),
)
FORBIDDEN_RULES = tuple((label, re.compile(pattern, re.IGNORECASE)) for label, pattern in FORBIDDEN_PATTERNS)
FORBIDDEN_LITERALS = (HOME_PATH, WORKSPACE_PATH, PRIVATE_BRIEFS, LEGACY_REPO, TAILNET_SUFFIX, *INTERNAL_HOSTS)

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
    """Report the first private reference in each matching tracked text file."""
    cmd = ['git', 'grep', '-l', '-z', '-I', '-i', '-F']
    for literal in FORBIDDEN_LITERALS:
        cmd.extend(('-e', literal))
    result = subprocess.run(cmd, cwd=root, capture_output=True)
    if result.returncode == 1:
        return []
    if result.returncode != 0:
        raise RuntimeError(f'git grep failed ({result.returncode}): {os.fsdecode(result.stderr).strip()}')
    errors = []
    for rel in sorted(filter(None, os.fsdecode(result.stdout).split('\0'))):
        with (root / rel).open(encoding='utf-8', errors='replace') as source:
            for number, line in enumerate(source, 1):
                reason = next((label for label, pattern in FORBIDDEN_RULES if pattern.search(line)), None)
                if reason:
                    errors.append(f'{rel}:{number}: contains a forbidden {reason}.')
                    break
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


STATE, CACHE = 'XDG_STATE_HOME', 'XDG_CACHE_HOME'


def _passes_through(value):
    """A value that reads the caller's own state directory keeps the caller's key and cache."""
    return any(isinstance(node, ast.Constant) and node.value == STATE for node in ast.walk(value))


def _unpaired_states(tree):
    """Each place that points XDG_STATE_HOME somewhere new without XDG_CACHE_HOME beside it."""
    for node in ast.walk(tree):
        if isinstance(node, ast.Call):
            pairs = [(keyword.arg, keyword.value) for keyword in node.keywords]
        elif isinstance(node, ast.Dict):
            pairs = [(key.value if isinstance(key, ast.Constant) else None, value)
                     for key, value in zip(node.keys, node.values) if key is not None]
        elif isinstance(node, ast.Assign):
            pairs = [(target.slice.value, node.value) for target in node.targets
                     if isinstance(target, ast.Subscript) and isinstance(target.slice, ast.Constant)]
        else:
            continue
        names = {name for name, _ in pairs}
        for name, value in pairs:
            if name == STATE and (isinstance(node, ast.Assign) or CACHE not in names) and not _passes_through(value):
                yield node.lineno


def check_scratch_xdg(root):
    """Fail if a tracked Python file gives a run a private store key but the shared pack cache.

    A pack cache authenticates its entries with the store key in XDG_STATE_HOME, so a private key
    over the shared XDG_CACHE_HOME fails every entry's Mac and pushes other runs' entries out.
    Set both together, through core/tools/scratch_xdg.py, or pass the caller's state through."""
    result = subprocess.run(['git', 'grep', '-l', '-z', '-F', STATE, '--', '*.py'], cwd=root, capture_output=True)
    if result.returncode == 1:
        return []
    if result.returncode != 0:
        raise RuntimeError(f'git grep failed ({result.returncode}): {os.fsdecode(result.stderr).strip()}')
    errors = []
    for rel in sorted(filter(None, os.fsdecode(result.stdout).split('\0'))):
        tree = ast.parse((root / rel).read_bytes(), filename=rel)
        for line in sorted(set(_unpaired_states(tree))):
            errors.append(f'{rel}:{line}: sets {STATE} without {CACHE}; '
                          'pair a private store key with a private cache (core/tools/scratch_xdg.py).')
    return errors


def check(root):
    root = Path(root)
    errors = []
    errors.extend(check_file_sizes(root))
    errors.extend(check_forbidden_strings(root))
    errors.extend(check_notice_sources(root))
    errors.extend(check_scratch_xdg(root))
    for error in errors:
        print(f'repo hygiene: {error}', file=sys.stderr)
    return not errors


if __name__ == '__main__':
    sys.exit(0 if check(Path(__file__).resolve().parents[1]) else 1)
