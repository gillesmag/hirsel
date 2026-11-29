"""Read checked Hirsel data through the installed driver or the bootstrap exporter."""
from functools import cache
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile
import tomllib


EXPORTER = 'hirsel-config-export'
MANIFEST = Path('crates') / EXPORTER / 'Cargo.toml'
DEPENDENCY_TABLES = ('dependencies', 'build-dependencies', 'dev-dependencies')


@cache
def host_exporter():
    if provided := os.environ.get('HIRSEL_CONFIG_EXPORTER'):
        return Path(provided).resolve()
    # This host binary depends only on the syntax/data crates and their schema
    # declarations. In particular it can run before sync has emitted any BUCK file.
    root = Path(__file__).resolve().parents[2]
    sys.path.insert(0, str(root / 'tools/buck2'))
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


def exporter_identity(root):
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

    inputs_hash = hashlib.sha256()
    for path in sorted(inputs):
        inputs_hash.update(os.fsencode(os.path.relpath(path, root)) + b'\0')
        with path.open('rb') as source:
            inputs_hash.update(hashlib.file_digest(source, 'sha256').digest())
    return {'platform': sys.platform, 'machine': platform.machine(), 'inputs': inputs_hash.hexdigest()}


def build_exporter(root, env):
    command = [env['CARGO'], 'build', '--quiet', '--offline', '--locked', '--manifest-path',
               str(root / MANIFEST), '--bin', EXPORTER,
               '--message-format=json-render-diagnostics']
    built = subprocess.check_output(command, cwd=root, env=env, text=True)
    return Path(next(msg['executable'] for line in built.splitlines()
                     if (msg := json.loads(line)).get('executable')
                     and msg['target']['name'] == EXPORTER))


def project(path, root='--auto', compiler=None, *, input_bytes=None):
    command = ([compiler, 'config', 'export', path, '--json'] if compiler else
               [host_exporter(), root, path])
    data = json.loads(subprocess.check_output(command, input=input_bytes))
    if data['version'] != 1 or (root != '--auto' and data['root'] != root):
        raise ValueError(f'{path}: expected version 1 {root}')
    return data


def read(path, root, compiler=None):
    return project(path, root, compiler)['value']


def option(value):
    return value['fields'][0] if value['case'] == 'Some' else None


def product(path, compiler=None):
    data = read(path, 'product_v1.Product', compiler)
    for field in ('hosts', 'runtime_targets', 'runtime_slots', 'helpers'):
        data[field] = dict(data[field])
    for group, field in [('hosts', 'llvm_engine_dir'), ('runtime_targets', 'slots'),
                         ('runtime_slots', 'crate_name'), ('helpers', 'package'),
                         ('helpers', 'source_workspace'), ('helpers', 'root_limit')]:
        for row in data[group].values():
            value = option(row.pop(field))
            if value is not None:
                row[field] = value
    return data

def workspace(directory, members):
    (directory / 'hirsel.hcfg').write_text(
        'pkg_v1.Workspace(members: ' + json.dumps(list(members), ensure_ascii=False) + ')\n')


def package(directory, compiler=None):
    """Index the checked fields used when assembling compiler inputs."""
    data = read(directory / 'hirsel.hcfg', 'pkg_v1.Package', compiler)
    data['sources'] = dict(data['sources'])
    data['dependencies'] = {alias: dep['fields'] for alias, dep in data['dependencies']}
    tests = option(data['tests']) or {}
    tests['sources'] = dict(tests.get('sources', []))
    data['tests'] = tests
    data['program'] = {key: option(value) for key, value in (option(data['program']) or {}).items()}
    return data
