#!/usr/bin/env python3
"""Materialize content-addressed Hirsel config projections on the RE pool."""

import argparse
import json
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
TARGET = '//tools/buck2:config-projections'


def inputs(root, staged=False):
    sys.path.insert(0, str(ROOT / 'tools'))
    from check_boundaries import package_manifests
    from check_file_lengths import git_paths, snapshot
    import hcfg

    if staged:
        manifests = package_manifests(root, staged=True)
        return {hcfg.projection_key('pkg_v1.Package', data): data.hex()
                for data in manifests.values()}
    paths = git_paths(root, 'ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', '*.hcfg')
    return {hcfg.projection_key('--auto', data): data.hex()
            for data in snapshot(root, None, set(paths)).values()}


def emit(exporter, request):
    records = {}
    for key, contents in request.items():
        expected, _ = key.split('/', 1)
        result = subprocess.run([exporter, expected, '/dev/stdin'], input=bytes.fromhex(contents),
                                capture_output=True)
        records[key] = {'status': result.returncode, 'stdout': result.stdout.decode(),
                        'stderr': result.stderr.decode()}
    return records


def project(staged):
    import bootstrap
    import generated
    import prepare

    if not prepare.is_remote(ROOT / '.buckconfig.local') or not (ROOT / 'BUCK').is_file():
        raise ValueError('run the RE tools/buck2/prepare.py before requesting config projections')
    client = ROOT / f'.buck2/bin/buck2-{bootstrap.PIN["executable_sha256"]}'
    request = inputs(ROOT, staged)
    import hcfg

    destination = hcfg.projection_path()
    here = Path(__file__).resolve().parent
    with tempfile.TemporaryDirectory(prefix='.config-projection-', dir=here) as scratch:
        path = Path(scratch) / 'request'
        path.write_text(json.dumps(request, sort_keys=True))
        # Sync can itself need new manifest projections. Use the prepared graph
        # for this exporter target without the general generated-file preflight.
        outputs = json.loads(subprocess.check_output([
            client, 'build', '--remote-only', '--show-json-output',
            '-c', f'hirsel.config_projection_request={path.relative_to(here)}', TARGET,
        ], cwd=ROOT))
        data = (ROOT / outputs[f'root{TARGET}']).read_bytes()
        records = json.loads(data)
        if records.keys() != request.keys():
            raise ValueError('RE returned a different set of config projections')
        generated.write(destination, data)
    print(destination)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--staged', action='store_true', help='project staged core package manifests')
    parser.add_argument('--emit', nargs=3, metavar=('EXPORTER', 'REQUEST', 'OUTPUT'), help=argparse.SUPPRESS)
    args = parser.parse_args()
    try:
        if args.emit:
            exporter, request, output = map(Path, args.emit)
            records = emit(exporter.resolve(), json.loads(request.read_bytes()))
            Path(output).write_text(json.dumps(records, sort_keys=True) + '\n')
        else:
            project(args.staged)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f'config projections: {error}')


if __name__ == '__main__':
    main()
