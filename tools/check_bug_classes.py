#!/usr/bin/env python3
"""Flag four silent bug classes in production sources.

`try-send-drop`: `let _ = ...try_send(` in production Hirsel and Rust under core/ and deploy/
discards a full or closed channel error. Each site carries `// wake-only: <why>` (a coalescing
nudge: a pending message already wakes the receiver) or `// try_send-drop-ok: <why>` (no message
can be lost: a requester-owned reply, reserved capacity, a fresh channel).

`unbounded-read`: a decode budget no envelope or listed length bounds (`DecodeBudget::built()`,
`local_budget()`, `DecodeBudget::fixture()`), or `u64::MAX`/`usize::MAX` as the limit of
`read_optional` or `read_checked`, in non-test Rust. Each budget site sits under a path its
BUDGET_SITES entry lists, and every other site carries `// unbounded-ok: <why>` (trusted or
already bounded input).

`place-child-send`: `channel.send(` on `head_to` or `serve_to` in the Place loop's files. A
blocking send from the Place to a child inbox can wedge the Place against a child parked on the
Place's own inbox (RUNNER-SPEC invariant A). It has no marker: raise the order cell and wake with
`try_send`, or hand a payload over in a one-slot channel.

`sigpipe-outside-child`: `signal` or `sigaction` setting `SIGPIPE` in non-test Rust or C under
crates/, core/ and deploy/ (Hirsel has no call that sets a signal disposition). Every process
keeps Rust's ignored SIGPIPE and turns a closed standard stream into a quiet exit in
`hirsel_guard::output` (VN-07, invariant D). A child may reset it between fork and exec: inside
a `pre_exec` closure, or with `// sigpipe-child-pre-exec: <why>`. An entry that has no Rust
startup and installs (or restores) Rust's ignore policy itself carries
`// sigpipe-no-rust-startup: <why>`. A `sigaction` with a null new action only reads.

The marker sits on the statement's first line or in the comment block directly above it. Unjustified sites known on main
are listed in BASELINE; the list only shrinks: a fixed or justified site fails until its entry
is deleted.
"""

import argparse
from collections import Counter
import os
from pathlib import Path
import re
import subprocess
import sys

try:
    from tools.lib import hcfg
except ModuleNotFoundError:
    from lib import hcfg


ROOT = Path(__file__).resolve().parents[1]
BASELINE = 'tools/bug_class_baseline.tsv'
MARKERS = {'try-send-drop': ('wake-only', 'try_send-drop-ok'), 'unbounded-read': ('unbounded-ok',),
           'place-child-send': (), 'sigpipe-outside-child': ('sigpipe-child-pre-exec', 'sigpipe-no-rust-startup')}
# The Place loop and the code that builds it, where a send to a child inbox must never wait.
PLACE_LOOP_PATHS = ('core/programs/runner/runner-place-loop.hirsel', 'core/programs/runner/runner-place-setup.hirsel',
                    'core/programs/runner/runner-serve.hirsel')

# Hirsel and Rust outside package [sources] that is not production: benchmark workloads and their
# Rust twins, coordinate-sensitive front-end cases, and generator tooling.
TRY_SEND_EXCLUDED = ('core/programs/m1/', 'core/twins/', 'core/langarena/', 'core/front/', 'core/tools/',
                     'core/std/tests/', 'core/programs/store-crash/')
# The paths where each unbounded decode budget may stand, and why. `built()` walks a module this
# process built; `local_budget()` re-reads code this host already admitted (the envelope governs
# new admissions only, launch.md); `fixture()` is test-only, so no production path lists it.
LOCAL_BUDGET = 're-reads code this host admitted; its listed length bounds the bytes'
BUDGET_SITES = {
    'DecodeBudget::built()': {
        'crates/hirsel-core-ir/src/wf.rs': 'wraps an in-memory module the compiler built',
        'crates/hirsel-core-ir/src/wf/': 'wraps an in-memory module the compiler built',
        'crates/hirsel-core-ir/src/extent.rs': 'wraps an in-memory module the compiler built',
        'crates/hirsel-core-ir/src/ir/closure.rs': 'walks an in-memory module the compiler built',
        'crates/hirsel-core-ir/src/normal/wire.rs': 'walks a module the decode just admitted',
    },
    'local_budget()': {path: LOCAL_BUDGET for path in (
        'crates/hirsel-core-driver/src/code_admission/reservation.rs',
        'crates/hirsel-core-driver/src/code_admission/types.rs',
        'crates/hirsel-core-driver/src/code_admission/verdict.rs',
        'crates/hirsel-core-driver/src/installation/prepared.rs',
        'crates/hirsel-core-driver/src/installation/prepared/projections.rs',
        'crates/hirsel-core-driver/src/place_image.rs',
        'crates/hirsel-core-driver/src/place_image/roots.rs',
        'crates/hirsel-core-driver/src/place_image/runtime.rs',
        'crates/hirsel-core-driver/src/place_members.rs',
        'crates/hirsel-core-driver/src/program_exports.rs',
        'crates/hirsel-core-driver/src/recipe_unit.rs',
        'crates/hirsel-core-driver/src/release_publication.rs',
    )},
    'DecodeBudget::fixture()': {},
}

DROP = re.compile(r'\blet\s+_\s*=\s*([^;=\n]*?\btry_send\s*)\(')
BUDGET = re.compile(r'(?<!fn )\b(?:DecodeBudget::(?:built|fixture)\(\)|local_budget\(\))')
MAX_READ = re.compile(r'\b(?:read_optional|read_checked)\s*\(')
MAX_LIMIT = re.compile(r'\b(?:u64|usize)::MAX\b')
CHILD_SEND = re.compile(r'\bchannel\s*\.\s*send\s*\(\s*(?:[\w.]+\.)?(head_to|serve_to)\s*[,)]')
SIGPIPE_SET = re.compile(r'\b(?:libc::)?(signal|sigaction)\s*\(\s*(?:libc::)?SIGPIPE\b')
NULL_ACTION = re.compile(r'\s*,\s*(?:NULL|(?:(?:std::|core::)?ptr::)?null(?:_mut)?\(\)|0)\s*,')
PRE_EXEC = re.compile(r'\.\s*pre_exec\s*\(')
CFG_TEST = re.compile(r'^\s*#\[cfg\(test\)\]\s*$')
MOD_DECL = re.compile(r'^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*([;{])')
INCLUDE = re.compile(r'^\s*include!\("[^"]+\.rs"\)')
PATH_ATTR = re.compile(r'^\s*#\[path\s*=\s*"([^"]+)"\]')


# Fixed strings each scan needs. One `git grep` finds them all, since each grep process pays
# the index load.
NEEDLES = {
    'try_send': ('try_send',),
    'cfg_test': ('#[cfg(test)]',),
    'include': ('include!("',),
    'unbounded': ('DecodeBudget::built()', 'DecodeBudget::fixture()', 'local_budget()', 'read_optional',
                  'read_checked'),
    'sigpipe': ('SIGPIPE',),
}


def grep(root):
    """Start the scan; the caller reads its output once it has the manifest sources."""
    patterns = [arg for needles in NEEDLES.values() for needle in needles for arg in ('-e', needle)]
    return subprocess.Popen(['git', 'grep', '-nIF', *patterns, '--', 'core/*.hirsel', 'deploy/*.hirsel',
                             'core/*.rs', 'deploy/*.rs', 'crates/*.rs',
                             'core/*.c', 'deploy/*.c', 'crates/*.c'],
                            cwd=root, stdout=subprocess.PIPE, text=True, errors='surrogateescape')


def found(process):
    """{scan: {path: [(line, text)]}} from the grep output."""
    out, _ = process.communicate()
    if process.returncode not in (0, 1):  # 1: no match
        raise OSError(f'git grep exited {process.returncode}')
    hits = {name: {} for name in NEEDLES}
    for row in out.splitlines():
        path, line, body = row.split(':', 2)
        for name, needles in NEEDLES.items():
            if path.endswith('.c') and name != 'sigpipe':
                continue
            if (name in ('try_send', 'sigpipe') or path.startswith('crates/')) and any(n in body for n in needles):
                hits[name].setdefault(path, []).append((int(line) - 1, body))
    return hits


def manifest_sources(root):
    """Hirsel production sources: every package's [sources], never its [tests.sources]."""
    sources = set()
    projections = hcfg.projection_path(root)
    for manifest in sorted([*root.glob('core/programs/*/hirsel.hcfg'), *root.glob('deploy/*/hirsel.hcfg')]):
        package = hcfg.projected(manifest, 'pkg_v1.Package', projections=projections)['value']
        directory = manifest.parent.relative_to(root).as_posix()
        sources.update(os.path.normpath(f'{directory}/{path}') for path, _ in package['sources'])
    return sources


def try_send_paths(hits, sources):
    for path in hits['try_send']:
        if path.startswith(TRY_SEND_EXCLUDED) or not path.startswith(('core/', 'deploy/')):
            continue
        if path.endswith('.rs') or path in sources or (path.startswith('core/std/') and path.endswith('.hirsel')):
            yield path


def closing(text, start):
    """Index just past the parenthesis that closes the one before `start`."""
    depth = 1
    for i in range(start, len(text)):
        if text[i] in '([{':
            depth += 1
        elif text[i] in ')]}':
            depth -= 1
            if depth == 0:
                return i + 1
    return len(text)


def code_part(line):
    """The line up to a `//` comment outside a string literal."""
    if '//' not in line:
        return line
    quoted = False
    for i, ch in enumerate(line):
        if ch == '"' and (i == 0 or line[i - 1] != '\\'):
            quoted = not quoted
        elif not quoted and line.startswith('//', i):
            return line[:i]
    return line


def try_send_sites(text):
    """(line, key) for each discarded try_send; key is the whitespace-collapsed call."""
    for match in DROP.finditer(text):
        line = text.count('\n', 0, match.start())
        if '//' in text[text.rfind('\n', 0, match.start()) + 1:match.start()]:
            continue
        end = closing(text, match.end())
        key = ' '.join((match[1] + text[match.end() - 1:end]).split())
        yield line, key


def has_marker(lines, line, markers):
    """The marker on `line` or in the comment block directly above it."""
    pattern = re.compile(r'//.*\b(?:%s):\s*\S' % '|'.join(map(re.escape, markers)))
    if pattern.search(lines[line]):
        return True
    above = line - 1
    while above >= 0 and lines[above].lstrip().startswith('//'):
        if pattern.search(lines[above]):
            return True
        above -= 1
    return False


def try_send_violations(path, text):
    lines = text.split('\n')
    for line, key in try_send_sites(text):
        if not has_marker(lines, line, MARKERS['try-send-drop']):
            yield path, line + 1, 'try-send-drop', key


def child_send_violations(path, text):
    code = '\n'.join(code_part(line) for line in text.split('\n'))
    for match in CHILD_SEND.finditer(code):
        yield path, code.count('\n', 0, match.start()) + 1, 'place-child-send', f'channel.send({match[1]}'


def test_items(text):
    """Line ranges of `#[cfg(test)]` items, and the `mod x;` names among them."""
    ranges, modules = [], []
    lines = text.split('\n')
    at = text.find('#[cfg(test)]')
    while at >= 0:
        i = text.count('\n', 0, at)
        at = text.find('#[cfg(test)]', at + 1)
        if not CFG_TEST.match(lines[i]):
            continue
        j, explicit = i + 1, None
        while j < len(lines) and lines[j].lstrip().startswith('#['):
            if attr := PATH_ATTR.match(lines[j]):
                explicit = attr[1]
            j += 1
        if j < len(lines) and (decl := MOD_DECL.match(lines[j])) and decl[2] == ';':
            modules.append(explicit or decl[1])
            continue
        depth, k, opened = 0, j, False
        for k in range(j, len(lines)):
            code = code_part(lines[k])
            depth += code.count('{') - code.count('}')
            opened = opened or '{' in code
            if (opened and depth <= 0) or (not opened and ';' in code):
                break
        ranges.append((j, k))
    return ranges, modules


def child_paths(path, name):
    """Where `mod name;` in `path` finds its file; a `#[path]` value carries its own suffix."""
    parent = Path(path).parent
    if name.endswith('.rs'):
        return {str(parent / name)}
    if Path(path).name not in ('mod.rs', 'lib.rs', 'main.rs'):
        parent = parent / Path(path).stem
    return {str(parent / f'{name}.rs'), str(parent / name) + '/'}


def test_code(root, hits, *scans):
    """Test-only Rust that can contain a scanned file: test files and directories, and line ranges
    of test items. Only a file in the directory of a scanned or included file, or above it, can
    declare that file's module."""
    includes = []
    for path, rows in hits['include'].items():
        for line, body in rows:
            if INCLUDE.match(body):
                includes.append((path, line, os.path.normpath(Path(path).parent / re.search(r'"([^"]+)"', body)[1])))
    scanned = {path for scan in scans for path in hits[scan]}
    scanned.update(path for p, _, i in includes for path in (p, i))
    dirs = {str(parent) for path in scanned for parent in Path(path).parents}
    paths, ranges = set(), {}
    for path in hits['cfg_test']:
        if str(Path(path).parent) not in dirs:
            continue
        ranges[path], modules = test_items((root / path).read_text(errors='replace'))
        for name in modules:
            paths |= child_paths(path, name)
    changed = True
    while changed:
        changed = False
        for path, line, included in includes:
            if included not in paths and (test_path(path, paths)
                                          or any(a <= line <= b for a, b in ranges.get(path, ()))):
                paths.add(included)
                changed = True
    return paths, ranges


def test_path(path, test_paths):
    parts = Path(path).parts
    return ('tests' in parts or 'benches' in parts or path.endswith(('/tests.rs', '_test.rs', '_tests.rs'))
            or path in test_paths or any(path.startswith(d) for d in test_paths if d.endswith('/')))


def production_paths(root, hits, *scans):
    """(path, test ranges) for each hit file of `scans` that is not test code."""
    test_paths, ranges = test_code(root, hits, *scans)
    return {scan: [(path, ranges.get(path, ())) for path in hits[scan] if not test_path(path, test_paths)]
            for scan in scans}


def unbounded_violations(path, text, tests=()):
    lines = text.split('\n')
    def listed(budget):
        return any(path == prefix or (prefix.endswith('/') and path.startswith(prefix)) for prefix in BUDGET_SITES[budget])
    for i, line in enumerate(lines):
        code = code_part(line)
        hit = BUDGET.search(code)
        if hit and listed(hit[0]):
            continue
        if not hit and (call := MAX_READ.search(code)):
            end = closing(code, call.end())
            hit = MAX_LIMIT.search(code, call.end(), end)
        if not hit or any(a <= i <= b for a, b in tests):
            continue
        if not has_marker(lines, i, MARKERS['unbounded-read']):
            yield path, i + 1, 'unbounded-read', ' '.join(code.split())


def sigpipe_violations(path, text, tests=()):
    lines = text.split('\n')
    code = '\n'.join(code_part(line) for line in lines)
    children = [(m.end(), closing(code, m.end())) for m in PRE_EXEC.finditer(code)]
    for match in SIGPIPE_SET.finditer(code):
        end = closing(code, code.index('(', match.start()) + 1)
        if match[1] == 'sigaction' and NULL_ACTION.match(code, match.end()):
            continue
        line = code.count('\n', 0, match.start())
        if any(a <= line <= b for a, b in tests) or any(a <= match.start() < b for a, b in children):
            continue
        if not has_marker(lines, line, MARKERS['sigpipe-outside-child']):
            yield path, line + 1, 'sigpipe-outside-child', ' '.join(code[match.start():end].split())


def violations(root):
    process = grep(root)
    try:
        sources = manifest_sources(root)
    finally:
        hits = found(process)
    for path in try_send_paths(hits, sources):
        yield from try_send_violations(path, (root / path).read_text(errors='replace'))
    production = production_paths(root, hits, 'unbounded', 'sigpipe')
    for path, tests in production['unbounded']:
        yield from unbounded_violations(path, (root / path).read_text(errors='replace'), tests)
    for path, tests in production['sigpipe']:
        if not path.startswith(TRY_SEND_EXCLUDED):
            yield from sigpipe_violations(path, (root / path).read_text(errors='replace'), tests)
    for path in PLACE_LOOP_PATHS:
        yield from child_send_violations(path, (root / path).read_text(errors='replace'))


def baseline(root):
    entries = Counter()
    for row in (root / BASELINE).read_text().splitlines():
        if row.strip() and not row.startswith('#'):
            rule, path, key, _note = row.split('\t')
            entries[rule, path, key] += 1
    return entries


def check(root=ROOT):
    try:
        known = baseline(root)
        found = list(violations(root))
    except (OSError, ValueError, hcfg.ProjectionUnavailable) as error:
        print(f'check_bug_classes: {error}', file=sys.stderr)
        return False
    seen = Counter()
    ok = True
    for path, line, rule, key in sorted(found):
        seen[rule, path, key] += 1
        if seen[rule, path, key] > known[rule, path, key]:
            if rule == 'sigpipe-outside-child':
                print(f'{path}:{line}: {rule}: {key}. A process keeps Rust\'s ignored SIGPIPE and ends on a closed '
                      'standard stream in hirsel_guard::output (VN-07); only a child between fork and exec resets '
                      'it: use a pre_exec closure or `// sigpipe-child-pre-exec: <why>`.', file=sys.stderr)
            elif MARKERS[rule]:
                marker = ' or '.join(f'`// {m}: <why>`' for m in MARKERS[rule])
                print(f'{path}:{line}: {rule}: {key}. Handle the failure, or justify it with {marker}.',
                      file=sys.stderr)
            else:
                print(f'{path}:{line}: {rule}: {key}. The Place never waits on a child inbox (RUNNER-SPEC '
                      'invariant A): raise the order cell and wake with try_send.', file=sys.stderr)
            ok = False
    for (rule, path, key), count in sorted((known - seen).items()):
        print(f'{path}: {rule}: {count} baselined `{key}` no longer found. Delete it from {BASELINE}.',
              file=sys.stderr)
        ok = False
    return ok


if __name__ == '__main__':
    argparse.ArgumentParser(description=__doc__).parse_args()
    sys.exit(0 if check() else 1)
