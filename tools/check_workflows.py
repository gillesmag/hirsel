#!/usr/bin/env python3
"""Lint the GitHub workflows with the pinned actionlint (and the shellcheck it finds).

    tools/check_workflows.py            lint every workflow
    tools/check_workflows.py --staged   lint every workflow when one is staged (.githooks/pre-commit)

A workflow that does not parse fails every run that uses it within seconds of
starting, on every push, so this runs before commit, in `fmt.py --check` and in
tools/ci-dispatch. The binary is fetched once per version into the user cache
and checked against its pinned SHA-256.
"""
import hashlib
import io
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import tarfile
import tempfile
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = '.github/workflows'
VERSION = '1.7.10'
# actionlint_<VERSION>_checksums.txt from the release.
PINS = {
    ('Linux', 'x86_64'): ('linux_amd64', 'f4c76b71db5755a713e6055cbb0857ed07e103e028bda117817660ebadb4386f'),
    ('Linux', 'aarch64'): ('linux_arm64', 'cd3dfe5f66887ec6b987752d8d9614e59fd22f39415c5ad9f28374623f41773a'),
    ('Darwin', 'arm64'): ('darwin_arm64', '004ca87b367b37f4d75c55ab6cf80f9b8c043adbfbd440f31c604d417939c442'),
}

PINNED_USES = re.compile(r'^[A-Za-z0-9_.-]+/[A-Za-z0-9_./-]+@[0-9a-f]{40}$')
PINNED_DOCKER = re.compile(r'^docker://\S+@sha256:[0-9a-f]{64}$')
DIGEST_IMAGE = re.compile(r'@sha256:[0-9a-f]{64}$')
CURL_PIPE = re.compile(
    r'\bcurl\b[^#\n]*\|\s*(?:env\s+|(?:[A-Z_][A-Z0-9_]*=\S+\s+)*)'
    r'(?:sh|bash|dash|zsh|gzip|gunzip|tar|xz|zstd|python3?)\b'
)
PIP_INSTALL = re.compile(r'\bpip3?\s+install\b')
BREW_INSTALL = re.compile(r'\bbrew\s+install\b')
TOP_PERMISSIONS = re.compile(r'^permissions:', re.M)
USES_LINE = re.compile(r'^(\s*)(-\s+)?uses:\s*([^\s#]+)')
BLOCK_SCALAR = re.compile(r'^(\s*)(?:-\s+)?([A-Za-z0-9_-]+):\s*[|>][+-]?\s*(?:#.*)?$')
INLINE_RUN = re.compile(r'^(\s*)(?:-\s+)?run:\s*([^|>\s].*)$')
DOCKER_FROM = re.compile(r'^FROM\s+(?:--\S+\s+)*(\S+)', re.I)
SMOKE_IMAGE = re.compile(r'''^SMOKE_IMAGE\s*=\s*["']([^"']+)["']''')


def _join_shell_continuations(lines):
    """Collapse backslash and trailing-pipe continuations, preserving starting line numbers."""
    joined = []
    index = 0
    while index < len(lines):
        start_no, text = lines[index]
        buf = text
        while index + 1 < len(lines) and (buf.rstrip().endswith('\\') or buf.rstrip().endswith('|')):
            if buf.rstrip().endswith('\\'):
                buf = buf.rstrip()[:-1] + ' ' + lines[index + 1][1].lstrip()
            else:
                buf = buf.rstrip() + ' ' + lines[index + 1][1].lstrip()
            index += 1
        joined.append((start_no, buf))
        index += 1
    return joined


def workflow_problems(path, text):
    """Check one GitHub workflow file for supply-chain pinning and privilege hygiene."""
    found = []
    if not TOP_PERMISSIONS.search(text):
        found.append(f'{path}:1: missing top-level `permissions:` block')

    lines = text.splitlines()
    block_indent = None
    in_run_block = False
    run_lines = []

    def flush_run():
        nonlocal run_lines
        for line_no, cmd in _join_shell_continuations(run_lines):
            stripped = cmd.lstrip()
            if stripped.startswith('#'):
                continue
            if CURL_PIPE.search(cmd):
                found.append(f'{path}:{line_no}: unverified `curl | ...` pipe; download, verify sha256, then extract/run')
            if PIP_INSTALL.search(cmd) and '--require-hashes' not in cmd:
                found.append(f'{path}:{line_no}: `pip install` without `--require-hashes`')
            if BREW_INSTALL.search(cmd):
                found.append(f'{path}:{line_no}: unpinned `brew install`; pin by version and sha256')
        run_lines = []

    for idx, line in enumerate(lines, 1):
        stripped = line.lstrip()
        indent = len(line) - len(stripped)
        if block_indent is not None:
            if not stripped or indent > block_indent:
                if in_run_block:
                    run_lines.append((idx, line))
                continue
            if in_run_block:
                flush_run()
            block_indent = None
            in_run_block = False

        if not stripped or stripped.startswith('#'):
            continue

        if match := BLOCK_SCALAR.match(line):
            block_indent = len(match.group(1))
            in_run_block = match.group(2) == 'run'
            continue

        if match := INLINE_RUN.match(line):
            run_lines = [(idx, match.group(2))]
            flush_run()
            continue

        if match := USES_LINE.match(line):
            ref = match.group(3)
            if not (ref.startswith('./') or PINNED_USES.fullmatch(ref) or PINNED_DOCKER.fullmatch(ref)):
                found.append(f'{path}:{idx}: `uses: {ref}` is not pinned to a full 40-char commit SHA')
            if ref.startswith('actions/checkout@'):
                dash_indent = len(match.group(1)) if match.group(2) else max(0, len(match.group(1)) - 2)
                has_persist_false = False
                for look in lines[idx:]:
                    lstripped = look.lstrip()
                    if not lstripped or lstripped.startswith('#'):
                        continue
                    lindent = len(look) - len(lstripped)
                    if lindent < dash_indent or (lindent == dash_indent and lstripped.startswith('- ')):
                        break
                    if re.match(r'^persist-credentials:\s*false\b', lstripped):
                        has_persist_false = True
                        break
                if not has_persist_false:
                    found.append(f'{path}:{idx}: `actions/checkout` omits `persist-credentials: false`')

    if in_run_block:
        flush_run()
    return found


def supply_chain_problems(root):
    """Check release/deploy scripts and Dockerfiles for unverified curl|sh and mutable base images."""
    found = []
    dockerfile = root / 'deploy/pkg/Dockerfile'
    if dockerfile.is_file():
        for idx, line in enumerate(dockerfile.read_text().splitlines(), 1):
            if match := DOCKER_FROM.match(line.strip()):
                image = match.group(1)
                if image.lower() != 'scratch' and not DIGEST_IMAGE.search(image):
                    found.append(f'deploy/pkg/Dockerfile:{idx}: unpinned image `{image}` (pin by @sha256:...)')

    setup = root / 'tools/toolchain-dist/linux-release-setup.sh'
    if setup.is_file():
        numbered = list(enumerate(setup.read_text().splitlines(), 1))
        for idx, cmd in _join_shell_continuations(numbered):
            if cmd.lstrip().startswith('#'):
                continue
            if CURL_PIPE.search(cmd) or 'sh.rustup.rs' in cmd:
                found.append(f'tools/toolchain-dist/linux-release-setup.sh:{idx}: unverified `curl | sh` / `sh.rustup.rs`')

    canary = root / 'tools/toolchain-dist/canary'
    if canary.is_file():
        canary_lines = canary.read_text().splitlines()
        for idx, line in enumerate(canary_lines, 1):
            if match := SMOKE_IMAGE.match(line.strip()):
                image = match.group(1)
                if not DIGEST_IMAGE.search(image):
                    found.append(f'tools/toolchain-dist/canary:{idx}: unpinned SMOKE_IMAGE `{image}` (pin by @sha256:...)')
            if 'sh.rustup.rs' in line and not line.lstrip().startswith('#'):
                found.append(f'tools/toolchain-dist/canary:{idx}: unverified `sh.rustup.rs` download')
            if CURL_PIPE.search(line) and not line.lstrip().startswith('#'):
                found.append(f'tools/toolchain-dist/canary:{idx}: unverified `curl | sh` pipe')
    return found


def policy_problems(root=ROOT):
    found = []
    for rel in workflows(root):
        found.extend(workflow_problems(rel, (root / rel).read_text()))
    found.extend(supply_chain_problems(root))
    return found


def actionlint():
    """The pinned actionlint, fetched and verified on first use."""
    host = (platform.system(), platform.machine())
    if host not in PINS:
        raise SystemExit(f'check_workflows: no actionlint pin for {host[0]} {host[1]}')
    slug, digest = PINS[host]
    cache = Path(os.environ.get('XDG_CACHE_HOME') or Path.home() / '.cache') / 'hirsel' / f'actionlint-{VERSION}-{digest[:16]}'
    binary = cache / 'actionlint'
    if binary.is_file():
        return binary
    url = f'https://github.com/rhysd/actionlint/releases/download/v{VERSION}/actionlint_{VERSION}_{slug}.tar.gz'
    with urllib.request.urlopen(url, timeout=60) as response:
        archive = response.read()
    if hashlib.sha256(archive).hexdigest() != digest:
        raise SystemExit(f'check_workflows: {url} does not match its pinned SHA-256')
    cache.mkdir(parents=True, exist_ok=True)
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        member = tar.extractfile('actionlint')
        with tempfile.NamedTemporaryFile(dir=cache, delete=False) as staged:
            staged.write(member.read())
    os.chmod(staged.name, 0o755)
    os.replace(staged.name, binary)
    return binary


def workflows(root):
    return sorted(str(path.relative_to(root)) for path in (root / WORKFLOWS).glob('*.y*ml'))


def check(root=ROOT):
    """Lint every workflow under `root` and enforce supply-chain pinning; return whether it passed."""
    issues = policy_problems(root)
    for issue in issues:
        print(f'check_workflows: {issue}', file=sys.stderr, flush=True)
    paths = workflows(root)
    if not paths:
        print(f'check_workflows: no workflow files found in {WORKFLOWS}', file=sys.stderr, flush=True)
        return False
    done = subprocess.run([str(actionlint()), '-no-color', *paths], cwd=root)
    if done.returncode:
        print(f'check_workflows: actionlint {VERSION} refused {WORKFLOWS}', file=sys.stderr, flush=True)
    return not issues and done.returncode == 0


def staged_workflow(root):
    names = subprocess.run(['git', 'diff', '--cached', '--name-only', '--diff-filter=ACMR', '--', WORKFLOWS],
                           cwd=root, capture_output=True, text=True, check=True).stdout.split()
    return any(name.endswith(('.yml', '.yaml')) for name in names)


def main(argv):
    if argv not in ([], ['--staged']):
        raise SystemExit(__doc__)
    if argv == ['--staged'] and not staged_workflow(ROOT):
        return 0
    return 0 if check(ROOT) else 1


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
