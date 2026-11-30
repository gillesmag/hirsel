"""Generate config projections and Buck inputs inside the RE action."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile


def unpack(archive, into):
    into.mkdir(parents=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(into, filter='data')


def main(source, registry, rust, request, output, *tools):
    with tempfile.TemporaryDirectory(prefix='hirsel-prepare-') as scratch:
        work = Path(scratch)
        root = work / 'checkout'
        home = work / 'cargo'
        unpack(source, root)
        unpack(registry, home)
        unpack(rust, work / 'rust')
        rust_bin = work / 'rust/bin'
        for tool in tools:
            into = (root / '.buck2' if tool.name.startswith('cargo-deny-')
                    else root / 'tools/buck2/bin' if tool.name == 'reindeer' else rust_bin)
            into.mkdir(parents=True, exist_ok=True)
            shutil.copy2(tool, into)
        env = {
            'PATH': f'{rust_bin}:/usr/bin:/bin',
            'HOME': scratch,
            'CARGO': str(rust_bin / 'cargo'),
            'CARGO_HOME': str(home),
            'CARGO_NET_OFFLINE': 'true',
            'CARGO_TERM_COLOR': 'never',
            'RUSTC': str(rust_bin / 'rustc'),
            'HIRSEL_BUCK2_STORE': 'off',
        }
        sys.path.insert(0, str(root / 'tools/buck2'))
        import generated
        import project_config

        job = json.loads(request.read_bytes())
        files = []
        if job['projections'] is not None:
            from bootstrap_config_exporter import build_exporter

            exporter = build_exporter(root, env)
            records = project_config.emit(exporter, job['projections'])
            generated.write(root / project_config.PROJECTIONS, json.dumps(records, sort_keys=True) + '\n')
            files.append(project_config.PROJECTIONS)
        if job['sync'] is not None:
            import apple_records

            command = [sys.executable, str(root / 'tools/buck2/sync.py'), *job['sync']]
            subprocess.run(command, cwd=root, env=env, check=True)
            files.extend((*generated.BUILD_INPUTS, generated.STAMP, apple_records.RUST, apple_records.STARLARK))
        for name in files:
            destination = output / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(root / name, destination)


if __name__ == '__main__':
    main(*(Path(argument).absolute() for argument in sys.argv[1:]))
