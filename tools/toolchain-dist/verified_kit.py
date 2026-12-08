#!/usr/bin/env python3
"""Build a read-only Linux x86_64 kit from a full origin/main SHA for Figments.

The caller supplies a Figments commit containing the repin source and lock.
Run with the normal Buck2 pool configuration and a lane-owned TMPDIR.
Only the verified receipt goes to stdout. The build and checks log to stderr.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import fcntl
import json
import os
from pathlib import Path
import platform
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import uuid

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools'))
from lib.hashutil import sha256_bytes, sha256_file

PYTHON = sys.executable or '/usr/bin/python3'
TARGET = 'x86_64-unknown-linux-gnu'
PACKAGES = {'store@1': 'store-1.hpkg', 'runner@1': 'runner-1.hpkg'}
CONTROL = 'figments.dev/control@1/control/law_custom_figment_packed_ceiling_and_open_class_api'
STARTER = 'local/app@1/tests/test_twice'
RSS_LIMIT_KIB = 4 * 1024 * 1024
RECEIPT = 'receipt.json'


def command(*args, cwd, env=None, capture=False):
    result = subprocess.run(args, cwd=cwd, env=env, text=True, check=False,
                            stdout=subprocess.PIPE if capture else sys.stderr)
    if result.returncode:
        if capture:
            print(result.stdout[-16000:], file=sys.stderr, end='')
        raise subprocess.CalledProcessError(result.returncode, args)
    return result.stdout


def git(repo, *args, capture=False):
    return command('git', *args, cwd=repo, capture=capture)


@contextmanager
def source_at(repo, sha, scratch):
    source = scratch / 'source'
    git(repo, 'worktree', 'add', '--detach', source, sha)
    try:
        yield source
    finally:
        buck = source / '.buck2/bin/buck2'
        try:
            if buck.exists():
                command(buck, 'kill', cwd=source)
        finally:
            git(repo, 'worktree', 'remove', '--force', source)


def build_kit(source, kit, scratch, cache):
    env = dict(os.environ, HIRSEL_JOBS='2', HIRSEL_CACHE_DIR=str(cache))
    for name in ('HIRSEL_CONFIG_PROJECTIONS', 'HIRSEL_CONFIG_EXPORTER', 'HIRSEL_DOCS_SIGNING_KEY',
                 'HIRSEL_DOCS_TRUST_ROOT', 'HIRSEL_DOCS_TRUST_KEYS'):
        env.pop(name, None)
    command(PYTHON, source / 'tools/buck2/project_config.py', cwd=source, env=env)
    command(PYTHON, source / 'tools/toolchain-dist/notices.py', '--check', cwd=source, env=env)
    print('verified kit: notices passed', file=sys.stderr)
    # The dist assembler stamps an unpublished display version.
    env['RELEASE_TAG'] = 'v0.0.0-local'
    command(PYTHON, source / 'tools/toolchain-dist/build', '--linux-only',
            '--linux-target', TARGET, '--num-threads', '2', '--output', kit,
            '--work', scratch / 'dist-work', cwd=source, env=env)


def kit_tree(kit, *, freeze=False):
    """Hash paths, modes, file contents and internal relocatable symlinks."""
    rows = []
    for path in [kit, *sorted(kit.rglob('*'))]:
        info = path.lstat()
        mode = stat.S_IMODE(info.st_mode)
        if stat.S_ISLNK(info.st_mode):
            value = os.readlink(path)
            if path == kit or Path(value).is_absolute() or not path.resolve(strict=True).is_relative_to(kit):
                raise ValueError(f'kit symlink leaves the installation: {path} -> {value}')
        else:
            if stat.S_ISDIR(info.st_mode):
                value = None
            elif stat.S_ISREG(info.st_mode):
                if info.st_nlink != 1:
                    raise ValueError(f'kit file is hard-linked: {path}')
                value = sha256_file(path)
            else:
                raise ValueError(f'unexpected kit file type: {path}')
            if freeze:
                mode &= ~0o222
                path.chmod(mode)
            if mode & 0o222:
                raise ValueError(f'kit path is writable: {path}')
        rows.append((path.relative_to(kit).as_posix(), stat.S_IFMT(info.st_mode), mode, value))
    return sha256_bytes(json.dumps(rows, separators=(',', ':')).encode())


def installed_packages(kit):
    hashes = {}
    for package, name in PACKAGES.items():
        archive = kit / 'core-packages' / name
        if not archive.is_file() or archive.stat().st_size == 0:
            raise ValueError(f'installed kit is missing {package}: {archive}')
        hashes[package] = sha256_file(archive)
    return hashes


def request(compiler, cwd, env, *args, cap=None, stats=None):
    prefix = []
    if cap is not None:
        prefix = [cap, *(['--stats', stats] if stats else []), '--']
    return json.loads(command(*prefix, compiler, *args, '--json', cwd=cwd, env=env, capture=True))


def test_definitions(report, field, *, expected=None):
    rows = report['result']['tests']
    definitions = {row['definition'] for row in rows}
    if not rows or len(definitions) != len(rows) or (expected is not None and definitions != expected):
        raise ValueError(f'{field}: unexpected test definitions {sorted(definitions)}')
    if any(row[field] is not True or (field == 'passed' and row['source'] != 'executed') for row in rows):
        raise ValueError(f'{field}: expected every selected test to finish with {field}=true')
    return sorted(definitions)


def kit_smoke(kit, scratch, env):
    compiler = kit / 'hirsel'
    packages = installed_packages(kit)
    demo = scratch / 'demo'
    command(compiler, 'new', demo, cwd=scratch, env=env)
    replay = request(compiler, demo, env, 'test', '--frozen', '-j1', '--replay',
                     '--expect-verdict', 'Sealed', '--rerun')
    recording = test_definitions(replay, 'passed', expected={STARTER})

    added = request(compiler, demo, env, 'add', *PACKAGES, '--offline')
    bindings = added['result']['evidence']['bindings']
    if {row['id']: row['source'] for row in bindings} != dict.fromkeys(PACKAGES, 'toolchain'):
        raise ValueError('Store and Runner did not bind from the installed toolchain')
    checked = request(compiler, demo, env, 'check', '--frozen')
    if checked['result']['accepted'] is not True:
        raise ValueError('installed Store and Runner dependencies did not check')

    print('verified kit: installed Store and Runner checked, recording replay sealed', file=sys.stderr)
    return {'packages': packages, 'recording': {'tests': recording, 'verdict': 'Sealed'}}


def parallel_smoke(compiler, scratch, env):
    projects = []
    for index in range(2):
        app = scratch / f'parallel-{index}'
        command(compiler, 'new', app, cwd=scratch, env=env)
        # Each request contributes a new object and shares the starter's objects.
        unique = f'kit_probe_{uuid.uuid4().hex}'
        with (app / 'tests.hirsel').open('a') as tests:
            tests.write(f'\n@test\nfn {unique}() -> Result[(), ()] {{ Ok(()) }}\n')
        projects.append((app, f'local/app@1/tests/{unique}'))

    def link(project):
        app, unique = project
        report = request(compiler, app, env, 'test', '--frozen', '--backend', 'llvm', '--link-only')
        return test_definitions(report, 'linked', expected={STARTER, unique})

    with ThreadPoolExecutor(max_workers=2) as pool:
        counts = [len(rows) for rows in pool.map(link, projects)]
    print(f'verified kit: parallel shared-cache LLVM links passed ({counts[0]} + {counts[1]})', file=sys.stderr)
    return {'engine': 'llvm', 'linked_per_request': counts}


def figments_smoke(compiler, repo, sha, scratch, env, cache, cap):
    snapshot = scratch / 'figments.tar'
    git(repo, 'archive', '--format=tar', '-o', snapshot, sha)
    app = scratch / 'figments'
    with tarfile.open(snapshot) as archive:
        archive.extractall(app, filter='data')
    snapshot.unlink()
    command(compiler, 'lock', '.', '--offline', cwd=app, env=env)
    control = request(compiler, app, env, 'test', 'packages/control', '--frozen',
                      '--exact', CONTROL, '--rerun', '-j1', '--test-timeout', '300', cap=cap)
    control = test_definitions(control, 'passed', expected={CONTROL})
    print('verified kit: Figments fixed-class control law passed', file=sys.stderr)

    # Keep package products in the shared cache while forcing fresh native objects.
    cold_store = scratch / 'cold-store'
    stats = scratch / 'cold-rss.json'
    mcp = request(compiler, app, env, 'test', 'packages/mcp', '--frozen', '--backend',
                  'llvm', '--link-only', '--store', cold_store, '--core-product', cache / 'products',
                  cap=cap, stats=stats)
    linked = test_definitions(mcp, 'linked')
    usage = json.loads(stats.read_text())
    peak = usage['max_rss_kib']
    if not 0 < peak <= RSS_LIMIT_KIB:
        raise ValueError(f'cold MCP peak RSS {peak} KiB outside (0, {RSS_LIMIT_KIB}]')
    return {'control': control, 'cold_mcp': {'engine': 'llvm', 'linked': linked,
                                             'peak_rss_kib': peak, 'limit_kib': RSS_LIMIT_KIB,
                                             'cgroup_peak_bytes': usage['cgroup_tree_peak_bytes']}}


def verify(source, sha, kit, figments, figments_sha, scratch, cache):
    build = json.loads((kit / 'hirsel-build.json').read_text())
    empty_patch = sha256_bytes(b'')
    if build['commit'] != sha or build['patch_sha256'] != empty_patch:
        raise ValueError('distributed kit was not built from the requested unmodified SHA')
    compiler = kit / 'hirsel'
    if build['hirsel_sha256'] != sha256_file(compiler):
        raise ValueError('installed compiler differs from the dist manifest')
    env = dict(PATH=os.environ.get('PATH', os.defpath), HOME=str(Path.home()),
               TMPDIR=tempfile.gettempdir(), XDG_CONFIG_HOME=str(scratch / 'config'),
               HIRSEL_CACHE_DIR=str(cache), HIRSEL_JOBS='1', HIRSEL_MEMORY_LIMIT='4G',
               HIRSEL_NO_RESIDENT='1')
    if 'XDG_RUNTIME_DIR' in os.environ:
        env['XDG_RUNTIME_DIR'] = os.environ['XDG_RUNTIME_DIR']
    version = command(compiler, '--version', cwd=scratch, env=env, capture=True).splitlines()
    identity, = (line.split()[1] for line in version if re.fullmatch(r'compiler [0-9a-f]{64}', line))
    if not version or version[0] != f'hirsel {build["version"]}':
        raise ValueError('installed compiler version differs from the dist manifest')
    store_source = source / 'core/programs/store/store-format.hirsel'
    store_format, = re.findall(r'^pub const DISK_FORMAT: u64 = (\d+)$', store_source.read_text(), re.M)
    smoke = kit_smoke(kit, scratch, env)
    smoke['parallel_shared_cache'] = parallel_smoke(compiler, scratch, env)
    smoke.update(figments_smoke(compiler, figments, figments_sha, scratch, env, cache, ROOT / 'tools/capped'))
    return dict(version=build['version'], compiler=identity,
                storeFormat=int(store_format), hirsel_sha256=build['hirsel_sha256'],
                checks={'notices': 'passed', **smoke})


def publish(repo, sha, figments, figments_sha, output, cache):
    output.mkdir(parents=True, exist_ok=True)
    final = output / sha
    key = dict(schema=1, rev=sha, target=TARGET, figments_rev=figments_sha)
    paths = dict(kit_path=str(final / 'kit'), path=str(final / 'kit/hirsel'),
                 receipt_path=str(final / RECEIPT))
    with (output / f'.{sha}.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if final.exists() or final.is_symlink():
            record = final / RECEIPT
            if (final.is_symlink() or record.is_symlink() or not record.is_file()
                    or (final.stat().st_mode | record.stat().st_mode) & 0o222):
                raise ValueError(f'existing kit has no read-only receipt: {final}')
            receipt = json.loads(record.read_text())
            if any(receipt.get(name) != value for name, value in key.items()):
                raise ValueError(f'existing kit receipt does not match the requested revisions: {record}')
            if any(receipt.get(name) != value for name, value in paths.items()):
                raise ValueError(f'existing kit receipt does not match its installation path: {record}')
            if receipt['kit_sha256'] != kit_tree(final / 'kit'):
                raise ValueError(f'existing kit contents differ from the receipt: {record}')
            return receipt

        prefix = f'.{sha[:12]}-'
        with (tempfile.TemporaryDirectory(prefix=prefix + 'work-', dir=output) as directory,
              tempfile.TemporaryDirectory(prefix=prefix + 'kit-', dir=output) as staging):
            scratch = Path(directory)
            stage = Path(staging)
            kit = stage / 'kit'
            with source_at(repo, sha, scratch) as source:
                build_kit(source, kit, scratch, cache)
                digest = kit_tree(kit, freeze=True)
                evidence = verify(source, sha, kit, figments, figments_sha, scratch, cache)
                if kit_tree(kit) != digest:
                    raise ValueError('kit changed during verification')
            receipt = dict(key, **evidence, **paths, kit_sha256=digest)
            record = stage / RECEIPT
            record.write_text(json.dumps(receipt, indent=2, sort_keys=True) + '\n')
            record.chmod(0o444)
            stage.chmod(0o555)
            stage.rename(final)
            return receipt


def full_sha(value):
    if not re.fullmatch(r'[0-9a-f]{40}', value):
        raise argparse.ArgumentTypeError('expected a full 40-character Git SHA')
    return value


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('sha', type=full_sha, help='Hirsel commit reachable from origin/main')
    parser.add_argument('--figments', type=Path, required=True, help='Figments Git repository')
    parser.add_argument('--figments-sha', type=full_sha, required=True, help='Figments test source commit')
    parser.add_argument('--output-root', type=Path, required=True, help='directory for immutable SHA installs')
    args = parser.parse_args()
    if sys.platform != 'linux' or platform.machine() != 'x86_64':
        parser.error('the Figments kit requires a Linux x86_64 producer')
    try:
        git(ROOT, 'fetch', '--no-tags', 'origin', 'main')
        git(ROOT, 'merge-base', '--is-ancestor', args.sha, 'FETCH_HEAD')
        figments = args.figments.resolve()
        if git(figments, 'cat-file', '-t', args.figments_sha, capture=True).strip() != 'commit':
            raise ValueError('the Figments SHA must name a commit')
        cache = Path(os.environ.get('HIRSEL_CACHE_DIR', Path.home() / '.cache/hirsel/store')).resolve()
        receipt = publish(ROOT, args.sha, figments, args.figments_sha, args.output_root.resolve(), cache)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        parser.exit(1, f'verified kit: {error}\n')
    print(json.dumps(receipt, sort_keys=True))


if __name__ == '__main__':
    main()
