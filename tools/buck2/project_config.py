#!/usr/bin/env python3
"""Materialize content-addressed Hirsel config projections on the RE pool.

prepare.py regenerates a projections file only when its stamp
(`.buck2/projection-stamp.json`) no longer matches: the stamp binds each
destination to the digest of the file as written and to the identity of
everything it was computed from (remote_prepare.projection_identity). A
missing or edited output regenerates it too.
"""

import argparse
import hashlib
import json
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools'))
from check_boundaries import hcfg, package_manifests
from check_file_lengths import git_paths, snapshot

PROJECTIONS = hcfg.PROJECTIONS
STAMP = Path('.buck2/projection-stamp.json')


def inputs(root):
    paths = git_paths(root, 'ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', '*.hcfg')
    files = snapshot(root, None, set(paths))
    staged = package_manifests(root, staged=True)
    return {hcfg.projection_key('--auto', data): data.hex()
            for data in (*files.values(), *staged.values())}


def file_digest(path):
    try:
        with open(path, 'rb') as source:
            return hashlib.file_digest(source, 'sha256').hexdigest()
    except FileNotFoundError:
        return ''


class Stamp:
    """Whether `destination` holds the projections of `identity`, as last written."""

    def __init__(self, root, destination, identity):
        self.path = root / STAMP
        self.destination = Path(destination).resolve()
        self.identity = identity

    def entries(self):
        try:
            entries = json.loads(self.path.read_text())
        except (OSError, ValueError):
            return {}
        return entries if isinstance(entries, dict) else {}

    def current(self):
        recorded = self.entries().get(str(self.destination))
        output = file_digest(self.destination)
        return bool(output) and recorded == {'identity': self.identity, 'output': output}

    def record(self):
        import generated

        entries = self.entries() | {str(self.destination): {
            'identity': self.identity, 'output': file_digest(self.destination)}}
        generated.write(self.path, json.dumps(entries, indent=1, sort_keys=True) + '\n')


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
