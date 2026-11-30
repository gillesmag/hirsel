#!/usr/bin/env python3
"""Write the skill's primer from docs/PRIMER.md, or check it with --check.

docs/PRIMER.md is the one source (`hirsel explain primer` prints it). The skill copy
differs only by a generated-file line and by relative links made absolute, since it
sits outside docs/. --check also fails when a Markdown file with `hirsel` fences is
missing from the fence harness (crates/hirsel-core-program-tests/src/spec_tests.rs),
except std API recipes, which core/tools/check_std_api_recipes.py compiles.
"""

from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
SOURCE = 'docs/PRIMER.md'
TARGET = 'skills/hirsel/references/PRIMER.md'
HARNESS = 'crates/hirsel-core-program-tests/src/spec_tests.rs'
BLOB = 'https://github.com/hirsel-lang/hirsel/blob/main/docs/'
HEADER = f'<!-- Generated from {SOURCE} by tools/skill_primer.py; edit that file. -->\n'
RELATIVE_LINK = re.compile(r'\]\((?![a-z]+:|#)([^)\s]+)\)')
FENCE = re.compile(r'^\s*```hirsel\b', re.M)


def generated(root):
    primer = (root / SOURCE).read_text(encoding='utf-8')
    return HEADER + RELATIVE_LINK.sub(lambda m: f']({BLOB}{m[1]})', primer)


def unharnessed(root):
    harness = (root / HARNESS).read_text(encoding='utf-8')
    tracked = subprocess.run(['git', 'ls-files', '-z', '*.md'], cwd=root, check=True,
                             capture_output=True, text=True).stdout.split('\0')
    return [path for path in tracked
            if path and path != TARGET and not path.startswith(('docs/spec/', 'core/std/api/'))
            and f'"{path}"' not in harness
            and FENCE.search((root / path).read_text(encoding='utf-8'))]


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
    for path in unharnessed(ROOT):
        print(f'{path}: hirsel fences outside {HARNESS} DOCUMENTS', file=sys.stderr)
        status = 1
    return status


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
