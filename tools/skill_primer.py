#!/usr/bin/env python3
"""Write the skill's primer from docs/PRIMER.md, or check it with --check.

docs/PRIMER.md is the one source (`hirsel explain primer` prints it). The skill copy
differs only by a generated-file line and by relative links made absolute, since it
sits outside docs/.
"""

from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
SOURCE = 'docs/PRIMER.md'
TARGET = 'skills/hirsel/references/PRIMER.md'
BLOB = 'https://github.com/hirsel-lang/hirsel/blob/main/docs/'
HEADER = f'<!-- Generated from {SOURCE} by tools/skill_primer.py; edit that file. -->\n'
RELATIVE_LINK = re.compile(r'\]\((?![a-z]+:|#)([^)\s]+)\)')


def generated(root):
    primer = (root / SOURCE).read_text(encoding='utf-8')
    return HEADER + RELATIVE_LINK.sub(lambda m: f']({BLOB}{m[1]})', primer)


def main(argv):
    expected = generated(ROOT)
    target = ROOT / TARGET
    if '--check' not in argv:
        target.write_text(expected, encoding='utf-8')
        return 0
    status = 0
    if not target.is_file() or target.read_text(encoding='utf-8') != expected:
        print(f'{TARGET} is stale; run python3 tools/skill_primer.py', file=sys.stderr)
        status = 1
    return status


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
