"""Read checked Hirsel config projections or invoke an explicitly supplied tool."""

from functools import lru_cache
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess


ROOT = Path(__file__).resolve().parents[2]
PROJECTIONS = Path('.buck2/config-projections.json')
PROJECT = 'python3 tools/buck2/project_config.py'


class ProjectionUnavailable(ValueError):
    pass


def projection_path(root=ROOT):
    return Path(os.environ.get('HIRSEL_CONFIG_PROJECTIONS', root / PROJECTIONS))


def projection_key(root, data):
    return f'{root}/{hashlib.sha256(data).hexdigest()}'


@lru_cache(maxsize=1)
def load_records(path, identity):
    return json.loads(path.read_bytes())


def validate(path, root, data):
    if data['version'] != 1 or (root != '--auto' and data['root'] != root):
        raise ValueError(f'{path}: expected version 1 {root}')
    return data


def projected(path, root='--auto', *, projections=None, input_bytes=None):
    """Read an RE projection for the exact input bytes, without executing any tool."""
    if projections is None:
        projections = projection_path()
    source = Path(path).read_bytes() if input_bytes is None else input_bytes
    try:
        stat = projections.stat()
        records = load_records(projections, (stat.st_ino, stat.st_size, stat.st_mtime_ns))
        record = records.get(projection_key(root, source))
        if record is None and root != '--auto':
            record = records.get(projection_key('--auto', source))
    except (OSError, ValueError, AttributeError) as error:
        raise ProjectionUnavailable(
            f'{projections}: cannot read config projections. Run `{PROJECT}`.') from error
    if record is None:
        raise ProjectionUnavailable(
            f'{projections}: stale config projections. Run `{PROJECT}`.')
    if record['status']:
        raise ValueError(f'{path}: config export failed on RE: {record["stderr"].strip()}')
    return validate(path, root, json.loads(record['stdout']))


def project(path, root='--auto', compiler=None, *, input_bytes=None):
    if compiler:
        command = [compiler, 'config', 'export', path, '--json']
    elif exporter := os.environ.get('HIRSEL_CONFIG_EXPORTER'):
        command = [Path(exporter).resolve(), root, path]
    else:
        return projected(path, root, input_bytes=input_bytes)
    data = json.loads(subprocess.check_output(command, input=input_bytes))
    if compiler and data.get('v') == 2 and 'result' in data:
        data = data['result']
    return validate(path, root, data)


def read(path, root, compiler=None):
    return project(path, root, compiler)['value']


def option(value):
    return value['fields'][0] if value['case'] == 'Some' else None


def host_target(hosts):
    name = f'{platform.system()}-{platform.machine()}'
    for target, host in hosts.items():
        if host['platform'] == name:
            return target
    raise SystemExit(f'no published Hirsel host for {name}')


def product(path, compiler=None):
    return product_fields(read(path, 'product_v1.Product', compiler))


def product_fields(data):
    for field in ('hosts', 'runtime_targets', 'runtime_slots', 'helpers'):
        data[field] = dict(data[field])
    for group, field in [('hosts', 'llvm_engine_dir'), ('runtime_targets', 'slots'),
                         ('runtime_slots', 'crate_name'), ('helpers', 'package'),
                         ('helpers', 'source_workspace'), ('helpers', 'source_package'),
                         ('helpers', 'root_limit')]:
        for row in data[group].values():
            value = option(row.pop(field))
            if value is not None:
                row[field] = value
    return data


def workspace(directory, members):
    (directory / 'hirsel.hcfg').write_text(
        'pkg_v1.Workspace(members: ' + json.dumps(list(members), ensure_ascii=False) + ')\n')


def path_closure(roots, siblings, compiler=None):
    """Map workspace member names to source directories: `roots` plus every package their
    `Path` dependencies reach. A dependency path resolves against its dependent's member name,
    and a member that is not a root is read from `siblings / name`."""
    sources = {name: Path(source) for name, source in roots.items()}
    pending = list(sources)
    while pending:
        member = pending.pop()
        for _, dep in read(sources[member] / 'hirsel.hcfg', 'pkg_v1.Package', compiler)['dependencies']:
            if dep['case'] != 'Path':
                continue
            name = os.path.normpath(os.path.join(member, dep['fields']['path']))
            if name not in sources:
                sources[name] = Path(siblings) / name
                pending.append(name)
    return sources


@lru_cache(maxsize=4)
def std_sources(path, identity, compiler):
    return sorted(read(path, 'pkg_v1.Package', compiler)['sources'])


def library_sources(directory, signatures, *, compiler=None):
    """The sources of an installed library, in package path order."""
    directory = Path(directory)
    if directory.name == 'std':
        path = directory / 'hirsel.hcfg'
        stat = path.stat()
        inventory = std_sources(path, (stat.st_ino, stat.st_mtime_ns, stat.st_size), compiler)
        return [dict(file=str((directory / file).absolute()), package_path=file,
                     modules=module.split('.'), signatures=signatures)
                for file, module in inventory]
    return [dict(file=str(file.resolve()), modules=list(relative.with_suffix('').parts),
                 signatures=signatures)
            for file in sorted(directory.rglob('*.hirsel'))
            if (relative := file.relative_to(directory)).parts[0] != 'tests']


def package(directory, compiler=None):
    """Index the checked fields used when assembling compiler inputs."""
    return package_fields(read(directory / 'hirsel.hcfg', 'pkg_v1.Package', compiler))


def package_fields(data):
    data['sources'] = dict(data['sources'])
    # Config JSON quotes u64 for precision; compiler inputs use JSON integers.
    data['comptime'] = {field: int(value) for field, value in (option(data['comptime']) or {}).items()}
    data['dependencies'] = {alias: dep['fields'] for alias, dep in data['dependencies']}
    tests = option(data['tests']) or {}
    tests['sources'] = dict(tests.get('sources', []))
    test_deps = tests.get('dependencies')
    tests['dependencies'] = {alias: dep['fields'] for alias, dep in (option(test_deps) if test_deps else None) or []}
    data['tests'] = tests
    data['program'] = {key: option(value) for key, value in (option(data['program']) or {}).items()}
    return data
