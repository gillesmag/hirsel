#!/usr/bin/env python3
"""Check the registry of gated documents, docs/gated-documents.txt.

Each tracked or untracked Markdown file with a `hirsel` or untagged fence must be listed, as gated or
exempt with a reason; docs/spec/*.md and core/std/api/*.md are gated as directories. A
listed file must exist, and an exempt one must still have such a fence. Each gated file
must be a Buck input of the fence harness, which reads the same registry for its
`fences` and `commands` gates. A `max-bytes=N` gate caps the file at N bytes. The
limits and defaults the Store, search, vector and doc specs quote must equal the
constants that define them (tools/doc_constants.py).
"""

from pathlib import Path
import re
import subprocess
import sys

import doc_constants

ROOT = Path(__file__).resolve().parents[1]
REGISTRY = 'docs/gated-documents.txt'
DIRECTORIES = ('docs/spec/', 'core/std/api/')
GATES = ('fences', 'fences-std', 'commands')
CAP = re.compile(r'max-bytes=([1-9][0-9]*)')
HARNESS_TARGET = 'hirsel-core-program-tests-unittest'
FENCE = re.compile(r'^\s*```(hirsel\b.*)?\s*$')


def registry(root):
    entries = {}
    lines = (root / REGISTRY).read_text(encoding='utf-8').splitlines()
    for number, line in enumerate(lines, 1):
        if not line.strip() or line.startswith('#'):
            continue
        path, _, rest = line.partition(' ')
        location = f'{REGISTRY}:{number}'
        if path in entries:
            raise ValueError(f'{location}: {path} is listed twice')
        if rest.startswith('exempt:'):
            if not rest.removeprefix('exempt:').strip():
                raise ValueError(f'{location}: an exempt entry needs a reason')
            entries[path] = None
            continue
        gates = rest.split()
        for gate in gates:
            if gate not in GATES and not CAP.fullmatch(gate):
                raise ValueError(f'{location}: unknown gate {gate!r}')
        if not gates:
            raise ValueError(f'{location}: name a gate or exempt: with a reason')
        entries[path] = gates
    return entries


def fenced(text):
    """Whether `text` opens a `hirsel` or untagged fence."""
    inside = False
    for line in text.splitlines():
        if not line.strip().startswith('```'):
            continue
        if not inside and FENCE.match(line):
            return True
        inside = not inside
    return False


def harness_inputs(root):
    source = (root / 'tools/buck2/test_inputs.py').read_text(encoding='utf-8')
    block = source.split(f'"{HARNESS_TARGET}": [', 1)[1].split('\n    ],', 1)[0]
    return re.findall(r'"([^"]+)"', block)


def covered(path, patterns):
    return any(path == p or (p.endswith('/**') and path.startswith(p[:-2])) for p in patterns)


def check(root):
    entries = registry(root)
    files = subprocess.run(
        ['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', '*.md'],
        cwd=root, check=True, capture_output=True, text=True).stdout.split('\0')
    inputs = harness_inputs(root)
    for path in sorted(set(files)):
        if not path or path.startswith(DIRECTORIES) or path in entries or not (root / path).is_file():
            continue
        if fenced((root / path).read_text(encoding='utf-8')):
            yield f'{path}: has hirsel or untagged fences; list it in {REGISTRY} as gated or exempt'
    for path, gates in entries.items():
        file = root / path
        if not file.is_file():
            yield f'{REGISTRY}: {path} does not exist'
        elif gates is None and not fenced(file.read_text(encoding='utf-8')):
            yield f'{REGISTRY}: {path} has no hirsel or untagged fence; drop its exempt entry'
            continue
        elif gates is not None and not covered(path, inputs):
            yield f'{path}: gated but not a {HARNESS_TARGET} input in tools/buck2/test_inputs.py'
        for gate in gates or ():
            cap = CAP.fullmatch(gate)
            size = file.stat().st_size if file.is_file() else 0
            if cap and size > int(cap[1]):
                yield f'{path}: {size} bytes, over its cap of {cap[1]}; cut it or raise {gate} with a reason'
    yield from doc_constants.check(root)


def main():
    try:
        errors = list(check(ROOT))
    except (OSError, ValueError) as error:
        errors = [str(error)]
    for error in errors:
        print(error, file=sys.stderr)
    return int(bool(errors))


if __name__ == '__main__':
    sys.exit(main())
