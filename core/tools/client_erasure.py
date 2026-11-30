"""CAP-9 erasure gate: a plain client artifact contains no Tap machinery.

Two checks, both usable on any language's artifacts:

* `graph` resolves the import graph of emitted JavaScript from its entry files, without a
  bundler, and scans every reached file.
* `scan` reads compiled artifacts (object files, libraries, executables) as bytes.

Each takes a positive Tap artifact. Every needle must occur there, so a needle that no
longer names real Tap machinery fails the gate instead of passing it silently.
"""
import argparse
import json
from pathlib import Path
import re
import sys

# Names that exist only in the TypeScript Tap product, and the callbacks 4A deleted.
TS_TAP = ('hirsel.tap.v1', 'hirsel.repro.v1', 'exportRepro', 'callTimings', 'TappedClient',
          'CaptureEscalation', 'enqueuedAt', 'admittedAt', 'outcomeAt')
TS_DELETED = ('onDiagnostic', 'onCallTiming', 'onRecovered', 'onHttpRecovered', 'onState', 'timeCall')
# Symbol and string fragments that exist only in the Swift Tap product.
SWIFT_TAP = ('hirsel.tap.v1', 'hirsel.repro.v1', 'TapRecorder', 'installTap', 'tapHook')

IMPORT = re.compile(r'''(?:\bfrom\s*|\bimport\s*\(\s*|\bimport\s*)(['"])([^'"\n]+)\1''')


class Erasure(ValueError):
    pass


def resolve(specifier, importer, packages):
    """The file a specifier names, or None for a platform or third-party module."""
    if specifier.startswith('.'):
        return (importer.parent / specifier).resolve()
    for name, root in packages.items():
        if specifier != name and not specifier.startswith(name + '/'):
            continue
        exports = json.loads((root / 'package.json').read_text())['exports']
        target = exports['.' + specifier[len(name):]]
        while isinstance(target, dict):
            target = target.get('default') or target.get('import')
        return (root / target).resolve()
    return None


def graph(entries, packages=None):
    """Every JavaScript file reachable from `entries` through static and dynamic imports."""
    packages = {name: Path(root) for name, root in (packages or {}).items()}
    seen, todo = set(), [Path(entry).resolve() for entry in entries]
    while todo:
        file = todo.pop()
        if file in seen:
            continue
        if not file.is_file():
            raise Erasure(f'import graph names a missing file: {file}')
        seen.add(file)
        for _, specifier in IMPORT.findall(file.read_text()):
            target = resolve(specifier, file, packages)
            if target is not None:
                todo.append(target)
    return seen


def hits(files, needles):
    found = {}
    for file in sorted(files):
        data = Path(file).read_bytes()
        for needle in needles:
            if needle.encode() in data:
                found.setdefault(needle, []).append(str(file))
    return found


def check(plain, tap, erased, positive, *, what):
    """`plain` holds none of `erased`; `tap` holds each of `positive`."""
    present = hits(tap, positive)
    missing = [needle for needle in positive if needle not in present]
    if missing:
        raise Erasure(f'{what}: the positive Tap artifact lacks {missing}; the erasure check would detect nothing')
    leaked = hits(plain, erased)
    if leaked:
        raise Erasure(f'{what}: the plain artifact contains recording machinery: {leaked}')


def check_graph(plain_entries, tap_entries, packages=None, *, erased=TS_TAP + TS_DELETED, positive=TS_TAP,
                what='emitted JS'):
    plain, tap = graph(plain_entries, packages), graph(tap_entries, packages)
    named = [str(file) for file in plain if file.name.split('.')[0] == 'tap']
    if named:
        raise Erasure(f'{what}: the plain import graph reaches the Tap module: {named}')
    if not plain < tap:
        raise Erasure(f'{what}: the Tap graph does not wrap the plain client it was compared with')
    check(plain, tap - plain, erased, positive, what=what)
    return len(plain), len(tap)


def check_artifacts(plain, tap, *, needles=SWIFT_TAP, what='compiled artifact'):
    check([Path(p) for p in plain], [Path(p) for p in tap], needles, needles, what=what)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=('graph', 'scan'))
    parser.add_argument('--plain', nargs='+', required=True, type=Path)
    parser.add_argument('--tap', nargs='+', required=True, type=Path)
    parser.add_argument('--needle', action='append')
    parser.add_argument('--package', action='append', default=[], metavar='NAME=ROOT')
    args = parser.parse_args()
    try:
        if args.mode == 'graph':
            packages = dict(item.split('=', 1) for item in args.package)
            extra = {'erased': tuple(args.needle), 'positive': tuple(args.needle)} if args.needle else {}
            print('erasure graph: %d plain files, %d with Tap' % check_graph(args.plain, args.tap, packages, **extra))
        else:
            check_artifacts(args.plain, args.tap, **({'needles': tuple(args.needle)} if args.needle else {}))
            print(f'erasure scan: {len(args.plain)} plain, {len(args.tap)} with Tap')
    except Erasure as error:
        sys.exit(f'client_erasure: {error}')


if __name__ == '__main__':
    main()
