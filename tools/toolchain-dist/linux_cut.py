"""Build and smoke the Linux distributions from the release host."""
from concurrent.futures import ThreadPoolExecutor
from functools import partial
from pathlib import Path
import json
import os
import shutil
import subprocess
import sys

from release_record import check, encode, sha

TARGETS = ('x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu')
TOOLS = Path('tools/toolchain-dist')
BUCK = './.buck2/bin/buck2'
HELPERS = {
    '//:hirsel-distribution-bin-hirsel-install': 'hirsel-install',
    '//:hirsel-distribution-bin-hirsel-launcher': 'hirsel-launcher',
    '//:hirsel-distribution-example-fault-worker': 'fault-worker',
    '//:hirsel-distribution-bin-hirsel-release': 'hirsel-release',
}
SMOKE_IMAGE = 'ubuntu:24.04'


def build_host(checkout, target, tag, work, release, *, invoke, rolling=False, archive_cache=None,
               docs_signing_key=None, docs_trust_root=None, docs_trust_keys=None):
    arch = target.split('-')[0]
    environment = dict(os.environ, RELEASE_TAG=tag)
    work.mkdir(parents=True)
    prefix = work / 'prefix'
    if target == TARGETS[1]:
        sysroot = invoke(BUCK, 'build', '--show-full-json-output',
                         '//tools/buck2/native-toolchain:dist-run-sysroot-arm64',
                         stdout=subprocess.PIPE, text=True)
        path, = json.loads(sysroot.stdout).values()
        environment['QEMU_LD_PREFIX'] = str((checkout / path).resolve())
        environment['QEMU_SET_ENV'] = f'LD_LIBRARY_PATH={environment["QEMU_LD_PREFIX"]}/usr/lib/aarch64-linux-gnu'
    docs_key = docs_signing_key or (
        Path(environment['HIRSEL_DOCS_SIGNING_KEY']) if environment.get('HIRSEL_DOCS_SIGNING_KEY') else None
    )
    trust_root = docs_trust_root or (
        Path(environment['HIRSEL_DOCS_TRUST_ROOT']) if environment.get('HIRSEL_DOCS_TRUST_ROOT') else None
    )
    trust_keys = docs_trust_keys or (
        Path(environment['HIRSEL_DOCS_TRUST_KEYS']) if environment.get('HIRSEL_DOCS_TRUST_KEYS') else None
    )
    build_options = []
    if docs_key is not None:
        build_options.extend(['--docs-signing-key', docs_key])
        if trust_root is not None:
            build_options.extend(['--docs-trust-root', trust_root])
        if trust_keys is not None:
            build_options.extend(['--docs-trust-keys', trust_keys])
    invoke(TOOLS / 'build', '--linux-target', target, '--linux-only', '--thin-lto', '--output', prefix,
           '--buck-report', work / 'bundle-buck.json', *build_options, env=environment)
    built = invoke(BUCK, 'build', '--target-platforms', f'//tools/buck2:dist-floor-{arch}',
                   '-c', 'hirsel.dist_lto=thin', '--show-full-json-output',
                   '--build-report', work / 'helpers-buck.json', *HELPERS,
                   stdout=subprocess.PIPE, text=True)
    outputs = json.loads(built.stdout)
    for label, name in HELPERS.items():
        helper = checkout / outputs['root' + label]
        if name in ('hirsel-install', 'hirsel-launcher'):
            asset = release / f'{name}-{target}'
            shutil.copyfile(helper, asset)
            asset.chmod(0o755)
            invoke(checkout / 'tools/buck2/toolchains/llvm-files/bin/llvm-strip', asset)
            invoke(TOOLS / 'build', '--linux-target', target, '--check-glibc', prefix, '--check-worker', asset)
        else:
            tool = work / name
            shutil.copyfile(helper, tool)
            tool.chmod(0o755)
    options = ['--without-fixtures'] if rolling else []
    if archive_cache is not None:
        options.extend(['--archive-cache', archive_cache])
    if docs_key is not None:
        options.extend(['--require-signed-docs', '--verifier', work / 'hirsel-release'])
        if trust_root is not None:
            options.extend(['--docs-trust-root', trust_root])
        if trust_keys is not None:
            options.extend(['--docs-trust-keys', trust_keys])
    invoke(TOOLS / 'pack-release', '--linux-target', target, '--prefix', prefix,
           '--release', tag, '--output', release, *options, env=environment)
    shutil.rmtree(prefix)
    shutil.rmtree(work / 'prefix-work', ignore_errors=True)


def qualify(checkout, targets, tag, commit, work, release, *, rolling, invoke=None, asset_digests=None):
    """Qualify the same sealed inventory for every host in its candidate record."""
    invoke = invoke or partial(run_at, checkout)
    assets = {path.name for path in release.iterdir()}
    if asset_digests is None:
        asset_digests = {name: sha(release / name) for name in assets}
    else:
        check(asset_digests.keys() == assets, "completed host outputs differ from their build inventories")
        asset_digests = dict(asset_digests)
    if not rolling:
        script = release / 'install.sh'
        with script.open('wb') as stream:
            invoke(sys.executable, TOOLS / 'product.py', 'installer', tag, release, '--linux', stdout=stream)
        asset_digests[script.name] = sha(script)
    (release / 'SHA256SUMS').write_text(''.join(f'{digest}  {name}\n'
                                             for name, digest in sorted(asset_digests.items())))
    candidate = work / 'candidate'
    first = work / targets[0] / 'fault-worker'
    invoke(TOOLS / 'candidate', 'build', tag, commit, release, first, candidate,
           *[arg for target in targets for arg in ('--host', target)])
    sealed = (candidate / 'candidate.json').read_bytes()
    archives = {entry['host']: entry['sha256'] for entry in json.loads(sealed)['hosts']}
    with ThreadPoolExecutor(max_workers=len(targets)) as pool:
        smokes = [pool.submit(qualify_host, checkout, target, tag, work, release, candidate, archives[target], invoke)
                  for target in targets]
        for smoke in smokes:
            smoke.result()
    if rolling:
        (work / 'qualified.json').write_bytes(encode(dict(
            record=json.loads(sealed), notices='passed', install_run=archives)))
    return candidate


def run_at(checkout, *command, **kwargs):
    return subprocess.run(command, cwd=checkout, check=True, **kwargs)


def qualify_host(checkout, target, tag, work, release, candidate, archive_sha256, invoke):
    stage = work / target / 'candidate'
    shutil.copytree(candidate, stage)
    invoke(TOOLS / 'candidate', 'stage', target, release, work / target / 'fault-worker', stage)
    smoke(checkout, target, tag, archive_sha256, invoke,
          [f'--volume={stage}:/candidate:ro',
           '--env=HIRSEL_CANDIDATE=/candidate', '--env=HIRSEL_DOWNLOAD_BASE=file:///candidate/release'],
          'dash /candidate/release/install.sh --no-modify-path')
    shutil.rmtree(stage)


def public_smoke(checkout, target, tag, archive_sha256, worker, *, rolling):
    select = '--channel canary' if rolling else '--version "$HIRSEL_VERSION"'
    smoke(checkout, target, tag, archive_sha256, partial(run_at, checkout),
          [f'--volume={worker}:/worker:ro'], f'/worker install --no-modify-path {select}')


def smoke(checkout, target, tag, archive_sha256, invoke, options, install):
    platform = 'linux/arm64' if target.startswith('aarch64-') else 'linux/amd64'
    script = """
        packages=$(dpkg-query -W -f='${Package} ${Status}\n')
        if printf '%s\\n' "$packages" | grep -Eq '^(libc6-dev|libgcc-[0-9]+-dev) install ok installed$'; then
            exit 1
        fi
    """ + install + """
        test -x "$HOME/.hirsel/toolchains/v$HIRSEL_VERSION/$SMOKE_TARGET/$SMOKE_ARCHIVE/hirsel"
        cd /tmp
        dash /smoke "$HIRSEL_VERSION"
    """
    invoke('docker', 'run', '--rm', '--platform', platform, '--cpus=4', '--memory=8g',
                    '--memory-swap=8g', '--security-opt', 'seccomp=unconfined',
                    f'--volume={checkout / TOOLS / "smoke"}:/smoke:ro',
                    *options,
                    f'--env=SMOKE_TARGET={target}', f'--env=SMOKE_ARCHIVE={archive_sha256}',
                    f'--env=HIRSEL_VERSION={tag.removeprefix("v")}',
                    SMOKE_IMAGE, 'dash', '-ec', script)
