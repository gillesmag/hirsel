#!/usr/bin/env python3
"""Render release workflow and standalone installer inputs from product.hcfg."""

import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import tarfile
from urllib.parse import quote
import hcfg
from hcfg import host_target

PRODUCT = Path(__file__).with_suffix('.hcfg')
APPLE_TARGETS = PRODUCT.parents[1] / 'native-toolchain/apple-targets.json'
ASSET = 'hirsel-{tag}-{target}.tar.gz'
FIXTURE_ASSET = 'hirsel-fixtures-{tag}-{target}.tar.gz'
WORKER_ASSET = 'hirsel-install-{target}'
LAUNCHER_ASSET = 'hirsel-launcher-{target}'
HOST_INVENTORY = 'hirsel-host.json'
DOCS_PREFIX = 'share/hirsel/docs'
DOCS_MANIFEST = f'{DOCS_PREFIX}/manifest.v1'
DOCS_MAX_ENTRY_BYTES = 16 * 1024 * 1024

# The build and its reproducibility replay use the same floor image.
LINUX_IMAGES = {
    'x86_64-unknown-linux-gnu': 'quay.io/pypa/manylinux_2_28_x86_64@sha256:55a36963bc0504cdf004011001c1072306402f0b8b83be5a5eba7068f93eec53',
    'aarch64-unknown-linux-gnu': 'quay.io/pypa/manylinux_2_28_aarch64@sha256:e54f92a88be36c7a085264875afa7d21251f20dd9dccc9e2fbddaa554f45ba82',
}


def compiler_bolted(target):
    """Whether the release compiler for Linux host `target` is BOLTed.

    rustc's aarch64-unknown-linux-gnu target links every executable with
    --fix-cortex-a53-843419, which patches erratum-prone ADRP sequences at their
    linked addresses. BOLT moves that code and cannot keep the workaround, and
    Cortex-A53 hosts (Raspberry Pi 3 and many boards) are supported, so the ARM64
    compiler ships profile-guided but not BOLTed."""
    return target != 'aarch64-unknown-linux-gnu'


def inventory_v1():
    return hcfg.read(hcfg.ROOT / 'crates/hirsel-distribution/src/tree/host-inventory-v1.hcfg',
                     'product_v1.HostInventoryV1')


def minimum_roles(contract):
    roles = dict(contract['payload'])
    pack = roles.pop('serving_pack')
    if pack['case'] != 'Executable':
        raise ValueError('serving-pack requires an executable')
    roles['serving-pack'] = [pack]
    return {role: {entry['fields'][0]: entry['case'] for entry in entries}
            for role, entries in roles.items()}


def load():
    product = hcfg.product(PRODUCT)
    inventory = product['host_inventory']
    if inventory['version'] != 1:
        raise ValueError('unsupported host inventory')
    contract = inventory_v1()
    hosts = dict(contract['hosts'])
    for target, host in product['hosts'].items():
        os = hosts[target]
        if os['case'] == 'Linux':
            host['linux_floor'], = os['fields']
    product['certificate_packages'] = contract['certificate_packages']
    roles = minimum_roles(contract)
    for addition in inventory['additions']:
        role = addition['case'].lower()
        entry, = addition['fields']
        path, = entry['fields']
        if path in roles[role]:
            raise ValueError(f'{role}: duplicate host payload entry {path}')
        roles[role][path] = entry['case']
    product['host_payload'] = roles
    return product


def projected():
    return hcfg.product_fields(hcfg.projected(PRODUCT, 'product_v1.Product')['value'])


def llvm_engine(host):
    library = Path(host['llvm_library'])
    return Path(host.get('llvm_engine_dir', library.parent)) / library.name


def host_inventory(product, target, files, registration, recipe):
    """Resolve the target's declared roles against regular archive members and modes."""
    host = product['hosts'][target]
    llvm_pattern = r'lib/libLLVM\.so\.(\d+(?:\.\d+)*)' if 'linux_floor' in host else r'lib/libLLVM\.(\d+(?:\.\d+)*)\.dylib'
    if not re.fullmatch(llvm_pattern, host['llvm_library'], re.ASCII):
        raise ValueError(f'{target}: invalid LLVM library path')
    roles = {role: set(paths) for role, paths in product['host_payload'].items()}
    # A v1 archive can carry the bundled certificates stack or the standalone host.
    packages = set(product['certificate_packages'])
    if packages.intersection(files):
        roles['certificates'].update(packages)
    pack, = roles['serving-pack']
    rows = [row for row in registration['runtimes'] if row['target'] == target]
    runtimes = {(row['observation'], row['record'], row['embedded']): row['path'] for row in rows}
    expected = {runtime_flavour(row) for row in runtime_slots(product, target).values()}
    if len(rows) != len(expected) or runtimes.keys() != expected or len(set(runtimes.values())) != len(expected):
        raise ValueError(f'{target}: incomplete host runtime archive inventory')
    link = registration['links'][target]
    kit = {path for path in files if path.startswith(f'link/kit/{target}/')}
    operands = [*recipe['args'], *(recipe['native_foreign'] or []), *recipe['system'].values()]
    required = {path for path in operands if path.startswith('link/kit/')}
    if recipe['target'] != target or not required or not required <= kit:
        raise ValueError(f'{target}: host link kit is missing registered operands')
    selection = registration.get('platform', {}).get(target)
    if selection is not None:
        key, root = bytes(selection['public']), bytes(selection['root'])
        if len(key) != 32 or len(root) != 32:
            raise ValueError(f'{target}: invalid platform pack selection')
        roles['assembly'].add(f'core-packages/platform/{key.hex()}-{root.hex()}.hpack')
    helper = registration['exec_helpers'][target]
    roles['assembly'].update({link, helper, host['llvm_library'],
                              *runtimes.values(), *kit})
    if any(
        pack in paths for role, paths in roles.items() if role != 'serving-pack'
    ):
        raise ValueError('serving-pack must name only its dedicated executable')
    for role, paths in roles.items():
        for path in paths:
            if any(part in ("", ".", "..") for part in path.split("/")):
                raise ValueError(f"{role}: invalid host path {path}")
            if path not in files:
                raise ValueError(f'{role}: host payload is missing {path}')
            declared = product['host_payload'][role].get(path)
            executable = declared == 'Executable' or path == helper or (
                declared is None and (path.startswith(('bin/', 'libexec/hirsel/')) or path.endswith('/hirsel-exec-helper')))
            if executable and not files[path] & 0o100:
                raise ValueError(f'{role}: {path} is not executable')
    return dict(version=product['host_inventory']['version'], target=target, linux_floor=host.get('linux_floor'),
                roles={role: sorted(paths) for role, paths in roles.items()})


def inventory_at(product, target, prefix):
    files = {path.relative_to(prefix).as_posix(): path.stat().st_mode
             for path in prefix.rglob('*') if path.is_file() and not path.is_symlink()}
    registration = json.loads((prefix / 'hirsel-core-toolchain.json').read_bytes())
    if registration['links'][target] != f'link/{target}.json':
        raise ValueError(f'{target}: invalid registered link path')
    recipe = json.loads((prefix / registration['links'][target]).read_bytes())
    return host_inventory(product, target, files, registration, recipe)


def verify_docs_sidecar(docs_files, build, release_tag, compiler_sha256):
    """Verify `share/hirsel/docs/` files against `hirsel-build.json` and `manifest.v1`."""
    expected_digest = build.get('docs_manifest_sha256')
    if expected_digest is None:
        if docs_files:
            raise ValueError(f'{DOCS_PREFIX} present without docs_manifest_sha256 in hirsel-build.json')
        return
    if DOCS_MANIFEST not in docs_files:
        raise ValueError(f'hirsel-build.json records docs_manifest_sha256 but {DOCS_MANIFEST} is missing')
    manifest_bytes = docs_files[DOCS_MANIFEST]
    actual_digest = hashlib.sha256(manifest_bytes).hexdigest()
    if actual_digest != expected_digest:
        raise ValueError(f'{DOCS_MANIFEST} digest {actual_digest} differs from hirsel-build.json ({expected_digest})')
    envelope = json.loads(manifest_bytes)
    payload = base64.b64decode(envelope['payload'], validate=True)
    manifest = json.loads(payload)
    if manifest.get('schema') != 1:
        raise ValueError(f'{DOCS_MANIFEST}: unsupported docs manifest schema {manifest.get("schema")!r}')
    if manifest.get('tag') != release_tag:
        raise ValueError(f'{DOCS_MANIFEST}: tag {manifest.get("tag")!r} differs from release {release_tag!r}')
    if manifest.get('commit') != build.get('commit'):
        raise ValueError(f'{DOCS_MANIFEST}: commit {manifest.get("commit")!r} differs from build commit')
    if manifest.get('compiler_sha256') != compiler_sha256:
        raise ValueError(f'{DOCS_MANIFEST}: compiler_sha256 differs from packaged compiler')
    index = manifest.get('index')
    if not isinstance(index, dict) or index.get('path') != 'index.zst':
        raise ValueError(f'{DOCS_MANIFEST}: index must be at index.zst')
    sections = manifest.get('sections')
    if not isinstance(sections, list) or not sections:
        raise ValueError(f'{DOCS_MANIFEST}: sections must be non-empty')
    blobs = [index]
    for section in sections:
        section_id = section.get('id')
        blob = section.get('blob')
        if not isinstance(section_id, str) or not isinstance(blob, dict):
            raise ValueError(f'{DOCS_MANIFEST}: invalid section entry')
        if blob.get('path') != f'sections/{section_id}.zst':
            raise ValueError(f'{DOCS_MANIFEST}: invalid section blob path {blob.get("path")!r}')
        blobs.append(blob)
    expected_paths = {DOCS_MANIFEST}
    for blob in blobs:
        full_path = f'{DOCS_PREFIX}/{blob["path"]}'
        if full_path in expected_paths:
            raise ValueError(f'{DOCS_MANIFEST}: duplicate docs blob {full_path}')
        expected_paths.add(full_path)
        if full_path not in docs_files:
            raise ValueError(f'{DOCS_MANIFEST}: missing docs sidecar blob {full_path}')
        data = docs_files[full_path]
        if len(data) != blob.get('compressed_bytes'):
            raise ValueError(f'{full_path}: size {len(data)} differs from manifest ({blob.get("compressed_bytes")})')
        blob_digest = hashlib.sha256(data).hexdigest()
        if blob_digest != blob.get('sha256'):
            raise ValueError(f'{full_path}: digest {blob_digest} differs from manifest ({blob.get("sha256")})')
    extra = sorted(set(docs_files) - expected_paths)
    if extra:
        raise ValueError(f'{DOCS_PREFIX}: unlisted sidecar files: {extra}')


def verify_docs_sidecar_at(prefix, build, release_tag, compiler_sha256):
    """Collect regular files under `prefix/share/hirsel/docs` (refusing symlinks) and verify."""
    docs_root = prefix / DOCS_PREFIX
    docs_files = {}
    if docs_root.is_symlink():
        raise ValueError(f'{DOCS_PREFIX} must not be a symlink')
    if docs_root.exists():
        if not docs_root.is_dir():
            raise ValueError(f'{DOCS_PREFIX} must be a directory')
        for path in sorted(docs_root.rglob('*')):
            rel = path.relative_to(prefix).as_posix()
            if path.is_symlink():
                raise ValueError(f'{rel} must not be a symlink')
            if path.is_dir():
                continue
            if not path.is_file():
                raise ValueError(f'{rel} must be a regular file')
            if path.stat().st_size > DOCS_MAX_ENTRY_BYTES:
                raise ValueError(f'{rel} exceeds maximum docs blob size')
            docs_files[rel] = path.read_bytes()
    verify_docs_sidecar(docs_files, build, release_tag, compiler_sha256)


def runtime_slots(product, target):
    slots = product['runtime_slots']
    return {slot: slots[slot] for slot in product['runtime_targets'][target].get('slots', slots)
            if 'buck_suffix' in slots[slot]}


def runtime_flavour(config):
    return config['observation'], 'record' in config['features'], 'standalone' not in config['features']


def bundled_runtimes(prefix, target, slots):
    by_flavour = {runtime_flavour(config): slot for slot, config in slots.items()}
    registration = json.loads((prefix / 'hirsel-core-toolchain.json').read_text())
    archives = {}
    for row in registration['runtimes']:
        if row['target'] != target:
            continue
        flavour = row['observation'], row['record'], row['embedded']
        slot = by_flavour.get(flavour)
        if slot is None or slot in archives:
            raise ValueError(f'{prefix}: unexpected or duplicate {target} runtime registration {flavour}')
        path = prefix / row['path']
        if not path.is_file():
            raise ValueError(f'{target} {slot}: runtime archive missing at {path}')
        archives[slot] = path
    if missing := slots.keys() - archives.keys():
        raise ValueError(f'{prefix}: missing {target} runtime slots: {", ".join(sorted(missing))}')
    return archives


def prebuilt_runtimes(directory, slots):
    archives = {slot: directory / f'{slot}.a' for slot in slots}
    for slot, path in archives.items():
        if not path.is_file():
            raise ValueError(f'{slot}: prebuilt runtime archive missing at {path}')
    return archives


def linux_matrix(hosts):
    return {'include': [dict(target=target, runner=host['runner'], image=LINUX_IMAGES[target])
                        for target, host in hosts.items() if host['platform'].startswith('Linux-')]}


def release_profiles(release, tag, target):
    """Read the profile identities recorded by the compiler's own bundle build."""
    bundle = release / ASSET.format(tag=tag, target=target)
    with tarfile.open(bundle, 'r|gz') as archive:
        for member in archive:
            if member.name == './hirsel-build.json' and member.isfile():
                record = json.load(archive.extractfile(member))
                break
        else:
            raise ValueError(f'{bundle} has no build manifest')
    # A rolling build records neither digest; a compiler that is not BOLTed
    # (aarch64 Linux) records only the PGO one.
    for suffix in ('profdata', 'fdata'):
        digest = record.get(suffix + '_sha256')
        if digest is None:
            continue
        if not isinstance(digest, str) or not re.fullmatch(r'[0-9a-f]{64}', digest):
            raise ValueError(f'{bundle}: missing or invalid {suffix} digest')
        yield f'{digest}.{suffix}'


def installer(hosts, tag, release):
    number = r'(?:0|[1-9][0-9]*)'
    identifiers = r'[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*'
    match = re.fullmatch(rf'v{number}\.{number}\.{number}(?:-({identifiers}))?(?:\+{identifiers})?', tag)
    if not match or any(part.isdigit() and len(part) > 1 and part.startswith('0')
                        for part in (match[1] or '').split('.')):
        raise ValueError(f'invalid bootstrap release tag: {tag}')
    template = PRODUCT.with_name('install.sh.in').read_text()
    macos = json.loads(APPLE_TARGETS.read_text())['targets']['macos']
    cases = []
    for target, host in hosts.items():
        worker = release / WORKER_ASSET.format(target=target)
        if worker.is_symlink() or not worker.is_file() or worker.stat().st_size == 0:
            raise ValueError(f'missing, empty or non-regular bootstrap worker: {worker}')
        with worker.open('rb') as stream:
            digest = hashlib.file_digest(stream, 'sha256').hexdigest()
        floor = host.get('linux_floor')
        loader_floor = f"            glibc_floor={shlex.quote(floor['glibc'])}\n" if floor else ''
        cases.append(f"        {shlex.quote(host['platform'])})\n"
                     f"            target={shlex.quote(target)}\n"
                     f"            worker_sha256={digest}\n"
                     f"{loader_floor}"
                     '            ;;')
    return (template.replace('@HOSTS@', '\n'.join(cases))
            .replace('@MACOS_FLOOR@', shlex.quote(macos['floor']))
            .replace('@BOOTSTRAP_TAG@', shlex.quote(tag))
            .replace('@BOOTSTRAP_SEGMENT@', quote(tag, safe='')))


def main():
    product = load()
    hosts = product['hosts']
    parser = argparse.ArgumentParser(description=__doc__)
    subcommands = parser.add_subparsers(dest='command', required=True)
    subcommands.add_parser('matrix')
    subcommands.add_parser('linux-matrix')
    render = subcommands.add_parser('installer')
    render.add_argument('tag')
    render.add_argument('release', type=Path, help='directory holding every finished bootstrap worker')
    subcommands.add_parser('target')
    assets = subcommands.add_parser('assets')
    assets.add_argument('tag')
    for command in (render, assets):
        group = command.add_mutually_exclusive_group()
        group.add_argument('--linux', action='store_true', help='include only the Linux hosts')
        group.add_argument('--macos', action='store_true', help='include only the macOS host')
    profiles = subcommands.add_parser('profiles')
    profiles.add_argument('tag')
    profiles.add_argument('release', type=Path)
    profiles.add_argument('target', nargs='?', choices=[t for t, h in hosts.items() if h['platform'].startswith('Linux-')])
    for name in ('asset', 'fixture-asset'):
        asset = subcommands.add_parser(name)
        asset.add_argument('tag')
        asset.add_argument('target', nargs='?', choices=hosts)
    for name in ('llvm-path', 'llvm-engine'):
        subcommands.add_parser(name).add_argument('target', nargs='?', choices=hosts)
    for name in ('export-runtimes', 'compare-runtimes'):
        runtimes = subcommands.add_parser(name)
        runtimes.add_argument('target', choices=product['runtime_targets'])
        runtimes.add_argument('prefix', type=Path, help='unpacked toolchain bundle')
        runtimes.add_argument('archives', type=Path, help='directory of prebuilt runtime archives')
    args = parser.parse_args()

    selected = 'Linux-' if getattr(args, 'linux', False) else 'Darwin-' if getattr(args, 'macos', False) else ''
    hosts = {target: host for target, host in hosts.items() if host['platform'].startswith(selected)}

    match args.command:
        case 'linux-matrix':
            print(json.dumps(linux_matrix(hosts)))
        case 'matrix':
            print(json.dumps({'include': [dict(target=target, runner=host['runner'])
                                          for target, host in hosts.items()]}))
        case 'installer':
            try:
                print(installer(hosts, args.tag, args.release), end='')
            except (OSError, ValueError) as error:
                raise SystemExit(str(error)) from error
        case 'target':
            print(host_target(hosts))
        case 'profiles':
            targets = [args.target] if args.target else [t for t, h in hosts.items() if h['platform'].startswith('Linux-')]
            for target in targets:
                print(*release_profiles(args.release, args.tag, target), sep='\n')
        case 'assets':
            for target in hosts:
                print(ASSET.format(tag=args.tag, target=target))
                print(FIXTURE_ASSET.format(tag=args.tag, target=target))
                print(WORKER_ASSET.format(target=target))
                print(LAUNCHER_ASSET.format(target=target))
        case 'asset' | 'fixture-asset':
            pattern = ASSET if args.command == 'asset' else FIXTURE_ASSET
            print(pattern.format(tag=args.tag, target=args.target or host_target(hosts)))
        case 'llvm-path':
            print(hosts[args.target or host_target(hosts)]['llvm_library'])
        case 'llvm-engine':
            print(llvm_engine(hosts[args.target or host_target(hosts)]))
        case 'export-runtimes' | 'compare-runtimes':
            slots = runtime_slots(product, args.target)
            try:
                installed = bundled_runtimes(args.prefix.resolve(), args.target, slots)
                directory = args.archives.resolve()
                if args.command == 'export-runtimes':
                    directory.mkdir(parents=True)
                    for slot, source in installed.items():
                        shutil.copyfile(source, directory / f'{slot}.a')
                else:
                    prebuilt = prebuilt_runtimes(directory, slots)
                    for slot in slots:
                        result = subprocess.run(['cmp', installed[slot], prebuilt[slot]])
                        if result.returncode:
                            raise ValueError(f'{args.target} {slot}: runtime archive bytes differ')
                    print(f'{args.target}: all {len(slots)} runtime archives match byte for byte')
            except (OSError, ValueError) as error:
                raise SystemExit(str(error)) from error


if __name__ == '__main__':
    main()
