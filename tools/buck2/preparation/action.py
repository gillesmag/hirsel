"""The three preparation actions that run on RE (rules.bzl).

    exporter     build the config exporter from its crate closure
    projections  run the exporter over the requested manifests
    sync         generate the Buck build inputs from the files sync.py reads

Each action's inputs are only what it reads, so a commit that changes none of
them takes its result from the action cache (remote_prepare.py).
"""

import json
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

# The contents of a file sync.py is sent by name only: it may test that the
# file exists, never read it. The NUL fails any parser that tries.
NAME_ONLY = b'\0preparation sends this file by name only (remote_prepare.reads_contents)\n'


def emit(exporter, request):
    records = {}
    for key, contents in request.items():
        expected, _ = key.split('/', 1)
        result = subprocess.run([exporter, expected, '/dev/stdin'], input=bytes.fromhex(contents),
                                capture_output=True)
        records[key] = {'status': result.returncode, 'stdout': result.stdout.decode(),
                        'stderr': result.stderr.decode()}
    return records


def unpack(archive, into):
    into.mkdir(parents=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(into, filter='data')


def checkout(work, source, registry, rust, cargo):
    """Lay out the sent files as a checkout with its offline Cargo home and
    pinned Rust; returns the checkout and the environment its tools run in."""
    root = work / 'checkout'
    unpack(source, root)
    unpack(registry, work / 'cargo')
    unpack(rust, work / 'rust')
    rust_bin = work / 'rust/bin'
    shutil.copy2(cargo, rust_bin / 'cargo')
    return root, {
        'PATH': f'{rust_bin}:/usr/bin:/bin',
        'HOME': str(work),
        'CARGO': str(rust_bin / 'cargo'),
        'CARGO_HOME': str(work / 'cargo'),
        'CARGO_NET_OFFLINE': 'true',
        'CARGO_TERM_COLOR': 'never',
        'RUSTC': str(rust_bin / 'rustc'),
        'HIRSEL_BUCK2_STORE': 'off',
    }


def exporter(output, source, registry, rust, cargo):
    with tempfile.TemporaryDirectory(prefix='hirsel-prepare-') as scratch:
        root, env = checkout(Path(scratch), source, registry, rust, cargo)
        sys.path.insert(0, str(root / 'tools/buck2'))
        from bootstrap_config_exporter import build_exporter

        shutil.copy2(build_exporter(root, env, lock=None), output)


def projections(output, binary, request):
    records = emit(binary, json.loads(request.read_bytes()))
    output.write_text(json.dumps(records, sort_keys=True) + '\n')


def sync(output, source, registry, rust, cargo, request, projected, *tools):
    with tempfile.TemporaryDirectory(prefix='hirsel-prepare-') as scratch:
        root, env = checkout(Path(scratch), source, registry, rust, cargo)
        job = json.loads(request.read_bytes())
        for name in job['names']:
            stub = root / name
            stub.parent.mkdir(parents=True, exist_ok=True)
            stub.write_bytes(NAME_ONLY)
        for tool in tools:
            into = root / ('tools/buck2/bin' if tool.name == 'reindeer' else '.buck2')
            into.mkdir(parents=True, exist_ok=True)
            shutil.copy2(tool, into)
        sys.path.insert(0, str(root / 'tools/buck2'))
        import apple_records
        import generated

        (root / '.buck2').mkdir(exist_ok=True)
        shutil.copyfile(projected, root / '.buck2/config-projections.json')
        subprocess.run([sys.executable, str(root / 'tools/buck2/sync.py'), *job['arguments']],
                       cwd=root, env=env, check=True)
        read = {name for part in generated.load(root).values() for name in part['reads']['files']}
        if unsent := sorted(read & set(job['names'])):
            raise SystemExit('sync.py read files that preparation sends by name only; add them to '
                             'reads_contents in tools/buck2/remote_prepare.py: ' + ', '.join(unsent))
        for name in (*generated.BUILD_INPUTS, generated.STAMP, apple_records.RUST, apple_records.STARLARK):
            destination = output / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(root / name, destination)


if __name__ == '__main__':
    {'exporter': exporter, 'projections': projections, 'sync': sync}[sys.argv[1]](
        *(Path(argument).absolute() for argument in sys.argv[2:]))
