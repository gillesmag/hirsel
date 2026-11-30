#!/usr/bin/env python3
"""Materialize content-addressed Hirsel config projections on the RE pool."""

import argparse
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools'))
from check_boundaries import hcfg, package_manifests
from check_file_lengths import git_paths, snapshot

PROJECTIONS = hcfg.PROJECTIONS


def inputs(root):
    paths = git_paths(root, 'ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', '*.hcfg')
    request = {hcfg.projection_key('--auto', data): data.hex()
               for data in snapshot(root, None, set(paths)).values()}
    for data in package_manifests(root, staged=True).values():
        if hcfg.projection_key('--auto', data) not in request:
            request[hcfg.projection_key('pkg_v1.Package', data)] = data.hex()
    return request


def emit(exporter, request):
    records = {}
    for key, contents in request.items():
        expected, _ = key.split('/', 1)
        result = subprocess.run([exporter, expected, '/dev/stdin'], input=bytes.fromhex(contents),
                                capture_output=True)
        records[key] = {'status': result.returncode, 'stdout': result.stdout.decode(),
                        'stderr': result.stderr.decode()}
    return records


def main():
    argparse.ArgumentParser(description=__doc__).parse_args()
    import prepare

    destination = hcfg.projection_path()
    status = prepare.main([], projection_output=destination)
    if status == 0:
        print(destination)
    return status


if __name__ == '__main__':
    sys.exit(main())
