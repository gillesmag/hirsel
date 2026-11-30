"""Send the pinned bootstrap inputs and a checkout snapshot to Kiln."""

import json
from pathlib import Path
import shutil
import subprocess
import tarfile
import tomllib

import bootstrap
import generated
import project_config
import rust_environment

ROOT = bootstrap.ROOT
HERE = Path(__file__).resolve().parent
PACKAGE = '//tools/buck2/preparation'
TARGET = PACKAGE + ':prepare'
RUST = HERE / 'toolchains/rust-files'


def normalized(entry):
    entry.mtime = entry.uid = entry.gid = 0
    entry.uname = entry.gname = ''
    return entry


def archive(path, files):
    with tarfile.open(path, 'w', dereference=True) as bundle:
        for name, source in sorted(files.items()):
            bundle.add(source, arcname=name, recursive=False, filter=normalized)


def source_files(sync):
    from check_file_lengths import git_paths

    paths = set(git_paths(ROOT, 'ls-files', '-z', '--cached', '--others', '--exclude-standard'))
    if sync is not None:
        paths.update((*generated.BUILD_INPUTS, generated.STAMP))
    return {name: path for name in paths if (path := ROOT / name).is_file()
            and not path.is_symlink()}


def registry_files(env):
    registry = rust_environment.cargo_home(ROOT, env) / 'registry'
    packages = [package for package in tomllib.loads((ROOT / 'Cargo.lock').read_text())['package']
                if 'source' in package]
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


def run(executable, env, *, destination=None, sync=None):
    request = project_config.inputs(ROOT) if destination is not None else None
    # The checkout preparation lock owns this directory. Its stable path
    # keeps action keys independent of the checkout and invocation.
    scratch = HERE / 'preparation/.request'
    if scratch.exists():
        shutil.rmtree(scratch)
    scratch.mkdir()
    try:
        tools = scratch / 'bin'
        tools.mkdir()
        shutil.copy2(env['CARGO'], tools / 'cargo')
        if sync is not None:
            import supply_chain

            shutil.copy2(HERE / 'bin/reindeer', tools / 'reindeer')
            shutil.copy2(supply_chain.install(ROOT, bootstrap.PINS['cargo-deny']), tools)
        sources = source_files(sync)
        if request is None:
            projection = project_config.hcfg.projection_path(ROOT)
            if not projection.is_file():
                raise ValueError(f'missing {projection}. Run `{project_config.hcfg.PROJECT}`.')
            sources[project_config.PROJECTIONS.as_posix()] = projection
        archive(scratch / 'source.tar', sources)
        archive(scratch / 'registry.tar', registry_files(env))
        archive(scratch / 'rust.tar', rust_files())
        (scratch / 'request.json').write_text(json.dumps({'projections': request, 'sync': sync},
                                                         sort_keys=True))
        outputs = json.loads(subprocess.check_output([
            executable, 'build', '--remote-only', '--show-json-output',
            '-c', f'build.execution_platforms=root{PACKAGE}:executor',
            '-c', f'parser.target_platform_detector_spec=target:root//...->root{PACKAGE}:target',
            '-c', f'hirsel.preparation_request={scratch.name}', TARGET,
        ], cwd=ROOT))
        output = ROOT / outputs[f'root{TARGET}']
        if request is not None:
            data = (output / project_config.PROJECTIONS).read_bytes()
            if json.loads(data).keys() != request.keys():
                raise ValueError('RE returned a different set of config projections')
            generated.write(destination, data)
        if sync is not None:
            import apple_records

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
