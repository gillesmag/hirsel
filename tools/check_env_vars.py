#!/usr/bin/env python3
"""Keep internal compiler environment keys in their typed registry."""

from collections import defaultdict
from pathlib import Path
import re
import subprocess
import sys

from check_bug_classes import code_part, production_paths


ROOT = Path(__file__).resolve().parents[1]
REGISTRY = 'crates/hirsel-core-ids/src/dev_diag.rs'


def check(root=ROOT):
    keys = re.findall(r'Self::\w+ => "([A-Z_]+)"', (root / REGISTRY).read_text())
    if not keys:
        raise ValueError(f'{REGISTRY} names no developer settings')
    literal = re.compile(r'"(' + '|'.join(map(re.escape, keys)) + r')"')
    files = subprocess.check_output(
        ['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', 'crates'],
        cwd=root,
    ).decode(errors='surrogateescape')
    hits = {scan: defaultdict(list) for scan in ('cfg_test', 'include', 'dev-env')}
    for path in set(files.split('\0')):
        if path == REGISTRY or not path.endswith('.rs') or '/src/' not in path:
            continue
        file = root / path
        if not file.is_file():
            continue
        for line, text in enumerate(file.read_text(errors='replace').splitlines()):
            if '#[cfg(test)]' in text:
                hits['cfg_test'][path].append((line, text))
            if 'include!("' in text:
                hits['include'][path].append((line, text))
            hit = literal.search(code_part(text))
            if hit:
                hits['dev-env'][path].append((line, hit[1]))
    ok = True
    for path, tests in sorted(production_paths(root, hits, 'dev-env')['dev-env']):
        for line, key in hits['dev-env'][path]:
            if any(start <= line <= end for start, end in tests):
                continue
            print(f'{path}:{line + 1}: read {key} through DevDiag', file=sys.stderr)
            ok = False
    return ok


if __name__ == '__main__':
    sys.exit(0 if check() else 1)
