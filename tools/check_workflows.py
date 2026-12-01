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
    """Lint every workflow under `root`; print actionlint's findings and return whether it passed."""
    paths = workflows(root)
    done = subprocess.run([str(actionlint()), '-no-color', *paths], cwd=root)
    if done.returncode:
        print(f'check_workflows: actionlint {VERSION} refused {WORKFLOWS}', file=sys.stderr, flush=True)
    return done.returncode == 0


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
