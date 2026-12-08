"""Send preparation to Kiln as three actions, each keyed on what it reads.

    exporter      Cargo builds the config exporter from its crate closure
                  (bootstrap_config_exporter.exporter_sources) and the locked
                  packages that closure names.
    projections   the exporter runs over the manifests project_config.inputs
                  collects.
    build inputs  sync.py runs over the files whose contents it reads
                  (reads_contents); every other file is sent as a name, which
                  is all sync.py may ask of it.

A commit that changes none of an action's inputs takes its result from the
action cache. preparation/action.py refuses a run in which sync.py read a file
that was sent by name only.
"""

from fnmatch import fnmatch
import hashlib
import io
import json
import os
import platform
from pathlib import Path, PurePosixPath
import shutil
import stat
import subprocess
import sys
import tarfile
import tomllib

import bootstrap
import bootstrap_config_exporter
from compiler_source import LISTS
import generated
import project_config
import rust_environment
from test_inputs import DOC_REGISTRY

ROOT = bootstrap.ROOT
HERE = Path(__file__).resolve().parent
PACKAGE = '//tools/buck2/preparation'
PROJECTIONS = PACKAGE + ':projections'
BUILD_INPUTS = PACKAGE + ':build-inputs'
RUST = HERE / 'toolchains/rust-files'
CARGO_FILES = ('Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'rust-toolchain', 'deny.toml')


def normalized(entry):
    entry.mtime = entry.uid = entry.gid = 0
    entry.uname = entry.gname = ''
    return entry


def archive(path, files):
    path.parent.mkdir(exist_ok=True)
    with tarfile.open(path, 'w', dereference=True) as bundle:
        for name, source in sorted(files.items()):
            if isinstance(source, bytes):
                entry = tarfile.TarInfo(name)
                entry.size = len(source)
                bundle.addfile(entry, fileobj=io.BytesIO(source))
            else:
                bundle.add(source, arcname=name, recursive=False, filter=normalized)


def reads_contents(name):
    """Whether sync.py reads this file's contents: Cargo's manifests, locks and
    configuration, the Rust sources it inspects, the compiler source lists, the
    config manifests, the third-party fixups and notices, and the tools' own
    code, pins and measurements. It only tests whether any other file exists."""
    path = PurePosixPath(name)
    return (name in (DOC_REGISTRY, LISTS) or path.name in CARGO_FILES or path.suffix in ('.rs', '.hcfg')
            or name.startswith(('.cargo/', 'third-party/'))
            or name.startswith('tools/') and path.suffix in ('.py', '.json', '.lock', '.bzl')
            or '/' not in name and fnmatch(name, 'NOTICES*.md'))


def sync_sources():
    """The files sync.py reads, and the names of every other file."""
    from check_file_lengths import git_paths

    paths = {name for name in git_paths(ROOT, 'ls-files', '-z', '--cached', '--others', '--exclude-standard')
             if (path := ROOT / name).is_file() and not path.is_symlink()}
    contents = {name for name in paths if reads_contents(name)}
    return {name: ROOT / name for name in contents}, sorted(paths - contents)


def locked_closure(lock, name):
    """Cargo.lock cut down to one package and everything the lock says it
    depends on. Cargo resolves the crate closure's smaller workspace within
    these versions, so the exporter's build is keyed on them alone."""
    header, *blocks = lock.split('\n[[package]]\n')
    packages = [tomllib.loads(block) for block in blocks]

    def named(reference):
        name, version, source = (reference.split(' ') + [None, None])[:3]
        return [index for index, package in enumerate(packages) if package['name'] == name
                and version in (None, package['version'])
                and (source is None or source == f'({package.get("source")})')]

    pending, kept = named(name), set()
    while pending:
        index = pending.pop()
        if index not in kept:
            kept.add(index)
            for reference in packages[index].get('dependencies', ()):
                pending.extend(named(reference))
    return ''.join([header, *('\n[[package]]\n' + blocks[index] for index in sorted(kept))]), [
        packages[index] for index in sorted(kept) if 'source' in packages[index]]


def registry_files(env, packages):
    registry = rust_environment.cargo_home(ROOT, env) / 'registry'
    index_roots = sorted((registry / 'index').glob('index.crates.io-*'))
    for index in index_roots:
        files = {f'index/{index.name}/config.json': index / 'config.json'}
        for package in packages:
            name = package['name']
            prefix = name[:2] + '/' + name[2:4] if len(name) >= 4 else (
                f'3/{name[0]}' if len(name) == 3 else str(len(name)))
            metadata = f'index/{index.name}/.cache/{prefix}/{name}'
            crate = f'cache/{index.name}/{name}-{package["version"]}.crate'
            files[metadata] = registry / metadata
            files[crate] = registry / crate
        if all(path.is_file() for path in files.values()):
            return {'registry/' + name: path for name, path in files.items()}
    raise ValueError('missing locked Cargo registry inputs. Run `cargo fetch --locked`.')


def rust_files():
    return {path.relative_to(RUST).as_posix(): path for path in [
        RUST / 'bin/rustc',
        *RUST.glob('lib/*.so*'),
        *(RUST / 'lib/rustlib/x86_64-unknown-linux-gnu').rglob('*'),
    ] if path.is_file()}


def exporter_sources():
    """The checkout files the exporter action is sent: its crate closure and the build script."""
    sources = {os.path.relpath(path, ROOT): path
               for path in bootstrap_config_exporter.exporter_sources(ROOT)}
    sources['tools/buck2/bootstrap_config_exporter.py'] = HERE / 'bootstrap_config_exporter.py'
    return sources


def tool_input(path):
    path = Path(path)
    try:
        target = os.readlink(path) if path.is_symlink() else None
        mode = stat.S_IMODE(path.stat().st_mode)
    except FileNotFoundError:
        return None
    return target, mode, project_config.file_digest(path)


def projection_identity(env, local_execution):
    """The digest of everything the projections are computed from: the exporter's sources (whose
    Cargo.lock names the registry inputs), the actions' own code, the pinned Rust toolchain, Cargo,
    the manifests, and the execution configuration with the pool's worker fingerprint."""
    digest = project_config.file_digest
    override = env.get('HIRSEL_CONFIG_EXPORTER')
    code = [*HERE.glob('preparation/*'), HERE / 'project_config.py', HERE / 'remote_prepare.py',
            HERE / 'pool_execution.bzl', ROOT / 'tools/lib/hcfg.py',
            RUST / '.hirsel-toolchain.json', ROOT / '.buckconfig', ROOT / '.buckconfig.local']
    return hashlib.sha256(json.dumps({
        'execution': 'local' if local_execution else 'remote',
        'host': (sys.platform, platform.machine(), sys.version),
        'buck2': bootstrap.PIN['executable_sha256'],
        'exporter': {name: digest(path) for name, path in exporter_sources().items()},
        'exporter_override': tool_input(override) if override else None,
        'cargo': tool_input(env['CARGO']),
        'rust': {name: tool_input(path) for name, path in rust_files().items()},
        'code': {os.path.relpath(path, ROOT): digest(path) for path in code if path.is_file()},
        'manifests': sorted(project_config.inputs(ROOT)),
    }, sort_keys=True).encode()).hexdigest()


def write_exporter(scratch, env, lock):
    sources = exporter_sources()
    # An include_bytes! fixture can create a crates/* directory without
    # bringing that crate's manifest into the exporter closure.
    members = sorted(str(PurePosixPath(name).parent) for name in sources
                     if PurePosixPath(name).match('crates/*/Cargo.toml'))
    manifest = sources['Cargo.toml'].read_text().replace(
        'members = ["crates/*"]', 'members = ' + json.dumps(members))
    sources['Cargo.toml'] = manifest.encode()
    closure, packages = locked_closure(lock, bootstrap_config_exporter.EXPORTER)
    sources['Cargo.lock'] = closure.encode()
    archive(scratch / 'exporter/source.tar', sources)
    archive(scratch / 'exporter/registry.tar', registry_files(env, packages))


def write_sync(scratch, env, lock, arguments):
    import supply_chain

    if not (HERE / 'bin/reindeer').is_file():
        raise ValueError('Reindeer is missing. Run `python3 tools/buck2/prepare.py`.')
    sources, names = sync_sources()
    archive(scratch / 'sync/source.tar', sources)
    archive(scratch / 'sync/registry.tar', registry_files(
        env, [package for package in tomllib.loads(lock)['package'] if 'source' in package]))
    tools = scratch / 'sync/bin'
    tools.mkdir()
    shutil.copy2(HERE / 'bin/reindeer', tools / 'reindeer')
    shutil.copy2(supply_chain.install(ROOT, bootstrap.PINS['cargo-deny']), tools)
    # The action starts from no build inputs, so it generates every part and
    # its result depends on the tree alone, not on this checkout's stale parts.
    (scratch / 'sync/request.json').write_text(json.dumps(
        {'arguments': [argument for argument in arguments if argument != '--if-stale'], 'names': names},
        sort_keys=True))


def run(executable, env, *, destination=None, sync=None):
    """Write the config projections to `destination` and, given sync.py's
    arguments, regenerate the build inputs."""
    # The checkout preparation lock owns this directory. Its stable path
    # keeps action keys independent of the checkout and invocation.
    scratch = HERE / 'preparation/.request'
    if scratch.exists():
        shutil.rmtree(scratch)
    scratch.mkdir()
    try:
        lock = (ROOT / 'Cargo.lock').read_text()
        shutil.copy2(env['CARGO'], scratch / 'cargo')
        archive(scratch / 'rust.tar', rust_files())
        write_exporter(scratch, env, lock)
        (scratch / 'projections.json').write_text(json.dumps(project_config.inputs(ROOT), sort_keys=True))
        if sync is not None:
            write_sync(scratch, env, lock, sync)
        target = PROJECTIONS if sync is None else BUILD_INPUTS
        outputs = json.loads(subprocess.check_output([
            executable, 'build', '--remote-only', '--show-json-output',
            '-c', f'build.execution_platforms=root{PACKAGE}:executor',
            '-c', f'parser.target_platform_detector_spec=target:root//...->root{PACKAGE}:target',
            '-c', f'hirsel.preparation_request={scratch.name}', PROJECTIONS, target,
        ], cwd=ROOT))
        if destination is not None:
            generated.write(destination, (ROOT / outputs['root' + PROJECTIONS]).read_bytes())
        if sync is not None:
            import apple_records

            output = ROOT / outputs['root' + BUILD_INPUTS]
            for name in (*generated.BUILD_INPUTS, apple_records.RUST, apple_records.STARLARK, generated.STAMP):
                generated.write(ROOT / name, (output / name).read_bytes())
            if generated.stale(ROOT):
                raise ValueError('build inputs changed during RE generation. Run `python3 tools/buck2/prepare.py`.')
    finally:
        shutil.rmtree(scratch)


def sync(args, arguments):
    try:
        with bootstrap.preparation_lock(ROOT / '.buck2'):
            if (args.if_stale or args.check) and not args.strict_production_features and generated.current(ROOT):
                return 0
            executable = ROOT / f'.buck2/bin/buck2-{bootstrap.PIN["executable_sha256"]}'
            run(executable, rust_environment.environment(ROOT), sync=arguments)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        raise SystemExit(f'RE sync: {error}') from error
    return 0
