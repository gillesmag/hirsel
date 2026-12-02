#!/usr/bin/env python3
"""Keep every remote pool budget generated from tools/buck2/action-sizes.json.

Two rules over every BUCK and .bzl file and the generators under tools/buck2/:

* literal-budget: no file names a pool budget (`pool_<cpu>_<kb>`, with or without a
  CPU class or test prefix). sync.py declares the budgets from the measured sizes, so a
  refresh that drops a row deletes its constraint value, and a literal name then fails
  only when someone configures that target. Ask through special_budget(<request>),
  default_budget() or the measured compile/test tables instead.
* undeclared-request: special_budget, _product_rule and SPECIAL_REQUESTS[...] name a
  `special_requests` row that action-sizes.json declares.
"""

import argparse
from bisect import bisect_right
import json
from pathlib import Path
import re
import sys

from check_file_lengths import git_paths, snapshot


SIZES = 'tools/buck2/action-sizes.json'
GENERATORS = 'tools/buck2/'
LITERAL = re.compile(r'\bpool_(?:test_|focus_)?\d+_\d+')
REQUEST = re.compile(r'''(?:\bspecial_budget\(\s*|\b_product_rule\(\s*\w+\s*,\s*|\bSPECIAL_REQUESTS\[\s*)['"](\w+)['"]''')


def is_budget_source(path):
    name = path.rsplit('/', 1)[-1]
    return (name == 'BUCK' or name.endswith('.bzl')
            or path.startswith(GENERATORS) and name.endswith('.py') and '/' not in path[len(GENERATORS):])


def source_violations(text, requests):
    newlines = [match.start() for match in re.finditer('\n', text)]
    for match in LITERAL.finditer(text):
        yield bisect_right(newlines, match.start()) + 1, 'literal-budget', match[0]
    for match in REQUEST.finditer(text):
        if match[1] not in requests:
            yield bisect_right(newlines, match.start()) + 1, 'undeclared-request', match[1]


MESSAGES = {
    'literal-budget': 'literal pool budget; declare a special_requests row in '
                      f'{SIZES} and use special_budget(...), or default_budget()',
    'undeclared-request': f'special request not declared in {SIZES} special_requests',
}


def check(root, staged=False):
    try:
        if staged:
            paths = [p for p in git_paths(root, 'ls-files', '-z') if is_budget_source(p)]
            files = snapshot(root, ':0', paths + [SIZES])
        else:
            paths = [p for p in git_paths(root, 'ls-files', '-z', '--cached', '--others', '--exclude-standard')
                     if is_budget_source(p)]
            files = snapshot(root, None, paths + [SIZES])
        requests = json.loads(files.pop(SIZES))['special_requests']
    except (OSError, KeyError, ValueError) as error:
        print(f'check_pool_budgets: {error}', file=sys.stderr)
        return False
    ok = True
    for path, data in sorted(files.items()):
        for line, rule, name in sorted(set(source_violations(data.decode('utf-8', 'surrogateescape'), requests))):
            print(f'{path}:{line}: {rule}: {name}: {MESSAGES[rule]}', file=sys.stderr)
            ok = False
    return ok


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--staged', action='store_true', help='check the Git index')
    sys.exit(0 if check(Path(__file__).resolve().parents[1], parser.parse_args().staged) else 1)
