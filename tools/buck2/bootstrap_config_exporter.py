#!/usr/bin/env python3
"""Provision an explicit config exporter for standalone local builds."""
import hashlib
import argparse
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib


EXPORTER = 'hirsel-config-export'
MANIFEST = Path('crates') / EXPORTER / 'Cargo.toml'
DEPENDENCY_TABLES = ('dependencies', 'build-dependencies', 'dev-dependencies')
INCLUDE = re.compile(r'\binclude(?:_str|_bytes)?!\(\s*"([^"]+)"\s*\)')


def bootstrap_exporter():
    # This host binary depends only on the syntax/data crates and their schema
    # declarations. In particular it can run before sync has emitted any BUCK file.
    root = Path(__file__).resolve().parents[2]
    import bootstrap_store
    import rust_environment

    def build(tree):
        with tempfile.TemporaryDirectory(prefix='cargo-', dir=tree.parent) as target:
            env = rust_environment.environment(root) | {
                'CARGO_TARGET_DIR': target,
                'CARGO_BUILD_BUILD_DIR': target,
            }
            binary = build_exporter(root, env)
            if exporter_identity(root) != identity:
                raise bootstrap_store.StoreError('exporter inputs changed during the build; retry')
            tree.mkdir()
            shutil.copyfile(binary, tree / EXPORTER)
            (tree / EXPORTER).chmod(0o755)

    if bootstrap_store.usable() is not None:
        identity = exporter_identity(root)
        if binary := install_exporter(root, bootstrap_store, identity, build):
            return binary
    return build_exporter(root, rust_environment.environment(root))


def install_exporter(root, store, identity, build):
    import fcntl

    directory = root / '.buck2' / EXPORTER
    directory.mkdir(parents=True, exist_ok=True)
    with (directory / 'install.lock').open('a') as lock:
        # The store locks entries across checkouts. This lock owns the staging
        # directory for this checkout, including cleanup after interruption.
        fcntl.flock(lock, fcntl.LOCK_EX)
        stage = directory / 'stage'
        if stage.exists():
            shutil.rmtree(stage)
        try:
            if not store.materialize(root, EXPORTER, identity, build, stage):
                return None
            binary = directory / EXPORTER
            os.replace(stage / EXPORTER, binary)
            return binary
        finally:
            if stage.exists():
                shutil.rmtree(stage)


def local_dependency(base, spec):
    if isinstance(spec, dict) and 'path' in spec:
        return (base / spec['path']).resolve()
    return None


def exporter_sources(root):
    """Every file the exporter's Cargo build reads: the workspace's manifest,
    lock and toolchain pins, each crate the exporter reaches through path
    dependencies, and what those crates' build scripts read outside them."""
    from build_script_inputs import BUILD_SCRIPT_INPUTS

    workspace = tomllib.loads((root / 'Cargo.toml').read_text())
    inherited = workspace['workspace'].get('dependencies', {})
    patches = [*workspace.get('patch', {}).values(), workspace.get('replace', {})]
    pending = [(root / MANIFEST).parent]
    pending.extend(path for table in patches for spec in table.values()
                   if (path := local_dependency(root, spec)) is not None)
    seen = set()
    inputs = {root / name for name in ('Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml',
                                       'tools/buck2/toolchain-lock.json')}
    inputs.update(path for name in ('.cargo/config', '.cargo/config.toml')
                  if (path := root / name).is_file())

    def unreadable(error):
        raise error

    while pending:
        crate = pending.pop()
        if crate in seen:
            continue
        seen.add(crate)
        manifest = tomllib.loads((crate / 'Cargo.toml').read_text())
        for table in (manifest, *manifest.get('target', {}).values()):
            for kind in DEPENDENCY_TABLES:
                for name, spec in table.get(kind, {}).items():
                    if isinstance(spec, dict) and spec.get('workspace'):
                        dependency = local_dependency(root, inherited[name])
                    else:
                        dependency = local_dependency(crate, spec)
                    if dependency is not None:
                        pending.append(dependency)
        for directory, children, files in os.walk(crate, onerror=unreadable, followlinks=True):
            if 'target' in children:
                children.remove('target')
            inputs.update(Path(directory) / name for name in files)
        for pattern in BUILD_SCRIPT_INPUTS.get(manifest.get('package', {}).get('name'), ()):
            inputs.update(path for path in root.glob(pattern) if path.is_file())
    # A source may include a file outside its crate, such as a spec constant.
    scanned = set()
    while unscanned := {path for path in inputs if path.suffix == '.rs'} - scanned:
        for source in unscanned:
            for name in INCLUDE.findall(source.read_text(errors='replace')):
                if (included := (source.parent / name).resolve()).is_file():
                    inputs.add(included)
        scanned |= unscanned
    return inputs


def exporter_identity(root):
    inputs_hash = hashlib.sha256()
    for path in sorted(exporter_sources(root)):
        inputs_hash.update(os.fsencode(os.path.relpath(path, root)) + b'\0')
        with path.open('rb') as source:
            inputs_hash.update(hashlib.file_digest(source, 'sha256').digest())
    return {'platform': sys.platform, 'machine': platform.machine(), 'inputs': inputs_hash.hexdigest()}


def build_exporter(root, env, lock='--locked'):
    """Build the exporter offline. A checkout builds against its whole lock.
    The RE action holds only the exporter's crate closure, whose lock Cargo
    derives from the locked versions it was sent (`lock=None`)."""
    command = [env['CARGO'], 'build', '--quiet', '--offline', *filter(None, [lock]), '--manifest-path',
               str(root / MANIFEST), '--bin', EXPORTER,
               '--message-format=json-render-diagnostics']
    built = subprocess.check_output(command, cwd=root, env=env, text=True)
    return Path(next(msg['executable'] for line in built.splitlines()
                     if (msg := json.loads(line)).get('executable')
                     and msg['target']['name'] == EXPORTER))


def write_projections(destination):
    import generated
    import project_config
    from preparation.action import emit

    override = os.environ.get('HIRSEL_CONFIG_EXPORTER')
    exporter = Path(override).resolve() if override else bootstrap_exporter()
    records = emit(exporter, project_config.inputs(project_config.ROOT))
    generated.write(destination, json.dumps(records, sort_keys=True) + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--projections', action='store_true', help='emit config data for local worktree checks')
    args = parser.parse_args()
    if args.projections:
        import project_config

        output = project_config.ROOT / project_config.PROJECTIONS
        write_projections(output)
        print(output)
    else:
        print(bootstrap_exporter())
