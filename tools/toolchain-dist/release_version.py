#!/usr/bin/env python3
"""Refuse release tags older than the minimum supported package version."""

from pathlib import Path
import re
import sys


MINIMUM_FILE = Path('docs/spec/package-minimum-base')
ROOT = Path(__file__).resolve().parents[2]
NUMBER = r'(?:0|[1-9][0-9]*)'
CORE = rf'{NUMBER}\.{NUMBER}\.{NUMBER}'
IDENTIFIERS = r'[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*'
RELEASE_TAG = re.compile(rf'v({CORE})(?:-({IDENTIFIERS}))?(?:\+{IDENTIFIERS})?')


def package_minimum(root=ROOT):
    minimum = (root / MINIMUM_FILE).read_text().strip()
    if not re.fullmatch(CORE, minimum):
        raise ValueError(f'{MINIMUM_FILE} must contain MAJOR.MINOR.PATCH')
    return minimum


def check_release_tag(tag):
    match = RELEASE_TAG.fullmatch(tag)
    if not match or any(part.isdigit() and len(part) > 1 and part.startswith('0')
                        for part in (match[2] or '').split('.')):
        raise ValueError(f'invalid release tag: {tag}')
    minimum = package_minimum()
    if tuple(map(int, match[1].split('.'))) < tuple(map(int, minimum.split('.'))):
        raise ValueError(f'{tag} is below the package minimum {minimum} in {MINIMUM_FILE}')
    return match[1]


if __name__ == '__main__':
    if len(sys.argv) != 2:
        sys.exit(f'usage: {Path(sys.argv[0]).name} TAG')
    try:
        check_release_tag(sys.argv[1])
    except (OSError, ValueError) as error:
        sys.exit(str(error))
