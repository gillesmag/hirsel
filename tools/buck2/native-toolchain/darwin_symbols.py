#!/usr/bin/env python3
# /// script
# dependencies = ["PyYAML==6.0.3"]
# ///
"""Extract Hirsel's Mach-O import lists from the floor SDK. No SDK text is copied."""
import argparse
import json
from pathlib import Path, PurePosixPath
import subprocess
import sys
import tempfile

import yaml

from link_kit import check_darwin_owner, refused_darwin_symbol

TOOLCHAIN = Path(__file__).resolve().parents[2] / 'native-toolchain'


# TBD names are strings: do not apply YAML 1.1's implicit scalar typing to them.
TbdLoader = yaml.BaseLoader


def rows(section, target):
    return (row for row in section if target in row.get('targets', [target]))


def mac_target(targets):
    # SDK dylibs (unlike relocatable objects) may ship only the arm64e subtype.
    # Never union arm64e-only symbols into an existing arm64 slice.
    return next((t for t in ('arm64-macos', 'arm64e-macos') if t in targets), None)


PREFIXES = {'objc_class': ['_OBJC_CLASS_$_', '_OBJC_METACLASS_$_'],
            'objc_eh_type': ['_OBJC_EHTYPE_$_'], 'objc_ivar': ['_OBJC_IVAR_$_']}


def add_group(exports, group, names, kind):
    if group not in {*PREFIXES, 'global', 'weak', 'thread_local'}:
        raise ValueError(f'unknown TBD symbol group: {group}')
    for prefix in PREFIXES.get(group, ['']):
        for name in names:
            symbol = prefix + name
            # $ld$ records are linker directives, not exports. The FFI loader and
            # sync bans apply even if a framework reexports such a name.
            if refused_darwin_symbol(symbol):
                continue
            entry = {'kind': 'object' if prefix or group == 'thread_local' else kind}
            if group in ('weak', 'thread_local'):
                entry['binding'] = group
            exports[symbol] = entry


def documents(path):
    text = path.read_text()
    if text.lstrip().startswith('{'):
        tbd = json.loads(text)
        if tbd['tapi_tbd_version'] != 5:
            raise ValueError(f'{path}: expected TBD v5')
        for doc in [tbd['main_library'], *tbd.get('libraries', [])]:
            target = mac_target([row['target'] for row in doc['target_info']])
            if not target:
                continue
            name, = [row['name'] for row in rows(doc['install_names'], target)]
            defined, forwarded = {}, {}
            for key, exports in [('exported_symbols', defined), ('reexported_symbols', forwarded)]:
                for row in rows(doc.get(key, []), target):
                    for seg, kind in [('data', 'object'), ('text', 'function')]:
                        for group, names in row.get(seg, {}).items():
                            add_group(exports, group, names, kind)
            edges = {n for row in rows(doc.get('reexported_libraries', []), target) for n in row['names']}
            yield name, (defined, forwarded, edges)
    else:
        groups = {'symbols': 'global', 'weak-symbols': 'weak', 'thread-local-symbols': 'thread_local',
                  'objc-classes': 'objc_class', 'objc-eh-types': 'objc_eh_type', 'objc-ivars': 'objc_ivar'}
        for doc in yaml.load_all(text, Loader=TbdLoader):
            if doc['tbd-version'] != '4':
                raise ValueError(f'{path}: expected TBD v4')
            target = mac_target(doc['targets'])
            if not target:
                continue
            defined, forwarded = {}, {}
            for key, exports in [('exports', defined), ('reexports', forwarded)]:
                for row in rows(doc.get(key, []), target):
                    for group, names in row.items():
                        if group != 'targets':
                            # TBD v4 does not distinguish code from ordinary data.
                            add_group(exports, groups[group], names, None)
            edges = {n for row in rows(doc.get('reexported-libraries', []), target) for n in row['libraries']}
            yield doc['install-name'], (defined, forwarded, edges)


class SDK:
    def __init__(self, root):
        self.root = root
        self.loaded = {}

    def load(self, name):
        if name not in self.loaded:
            path = (self.root / name.lstrip('/')).with_suffix('.tbd')
            for install, doc in documents(path):
                if self.loaded.setdefault(install, doc) != doc:
                    raise ValueError(f'{path}: conflicting stubs for {install}')
        if name not in self.loaded:
            raise ValueError(f'{name}: no arm64 macOS install name in floor SDK')
        return self.loaded[name]

    def exports(self, owner, *, libsystem=False):
        defined, forwarded, seen = {}, {}, set()
        pending = [owner]
        umbrella = str(PurePosixPath(owner).parent) + '/Frameworks/'
        while pending:
            name = pending.pop()
            if name in seen:
                continue
            seen.add(name)
            direct, indirect, reexports = self.load(name)
            for dest, symbols in ((defined, direct), (forwarded, indirect)):
                for symbol, entry in symbols.items():
                    if dest.setdefault(symbol, entry) != entry:
                        raise ValueError(f'{owner}: inconsistent reexport of {symbol} through {name}')
            # Follow declared reexports, not every sibling .tbd found on disk.
            # Separately linkable public frameworks keep their own symbols.
            pending.extend(sorted(child for child in reexports if child.startswith((
                umbrella, '/System/Library/PrivateFrameworks/')) or (libsystem and child.startswith('/usr/lib/system/'))))
        return defined, forwarded


def extract(sdk, registry, floor):
    version = json.loads((sdk / 'SDKSettings.json').read_text())['Version']
    if version != floor:
        raise ValueError(f'expected macOS {floor} SDK, got {version}')
    reader = SDK(sdk)
    library_exports = {lib: reader.exports(record['install_name']) for lib, record in registry['darwin'].items()}
    direct, forwarded = reader.exports(registry['darwin_runtime_only']['libSystem']['install_name'], libsystem=True)
    base = direct.keys() | forwarded.keys()
    top_level = {lib: reader.load(record['install_name'])[0] for lib, record in registry['darwin'].items()}
    top_level_names = {symbol for symbols in top_level.values() for symbol in symbols}
    definitions = base | {symbol for direct, _ in library_exports.values() for symbol in direct}
    output, owners_by_symbol = {}, {}
    for lib, record in sorted(registry['darwin'].items()):
        name = record['install_name']
        direct, forwarded = library_exports[lib]
        # A definition in an admitted library owns the name over copies reached
        # through another umbrella (e.g. Foundation vs CoreServices/Metadata).
        symbols = (top_level[lib] | {s: row for s, row in direct.items() if s not in top_level_names} |
                   {s: row for s, row in forwarded.items() if s not in definitions})
        for symbol, entry in symbols.items():
            check_darwin_owner(owners_by_symbol, lib, symbol, entry)
        output[lib] = {'install_name': name, 'floor': floor, 'symbols': dict(sorted(symbols.items()))}
    mutable_data = '_OBJC_CLASS_$_NSMutableData'
    owners = [lib for lib, row in output.items() if mutable_data in row['symbols']]
    if owners not in (['Foundation'], ['CoreFoundation']):
        raise ValueError(f'{mutable_data}: expected one Foundation or CoreFoundation owner, found {owners}')
    print(f'{mutable_data}: owned by {owners[0]}')
    for lib, symbol in [('AudioToolbox', '_AudioUnitRender'), ('CoreFoundation', '_NSRunLoopCommonModes')]:
        if [owner for owner, row in output.items() if symbol in row['symbols']] != [lib]:
            raise ValueError(f'{symbol}: expected sole owner {lib}')
    for required in ('_realpath', '_umask'):
        if required not in base:
            raise ValueError(f'{required}: missing exact libSystem export at {floor}')
    return output


def verify_arm64_libsystem(sdk, floor):
    # A matching arm64e stub row alone cannot establish that ld accepts the
    # literal spellings for arm64. Link relocations (not C header aliases).
    with tempfile.TemporaryDirectory() as tmp:
        subprocess.run(['xcrun', 'clang', '-target', f'arm64-apple-macos{floor}', '-isysroot', str(sdk),
                        '-dynamiclib', '-nostdlib', '-x', 'assembler', '-', '-lSystem',
                        '-o', str(Path(tmp) / 'probe.dylib')], check=True, text=True,
                       input='.section __DATA,__data\n.globl _probe\n_probe:\n.quad _realpath\n.quad _umask\n')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--sdk', type=Path, required=True)
    parser.add_argument('--output', type=Path, default=TOOLCHAIN / 'darwin')
    parser.add_argument('--check', action='store_true', help='compare rather than write')
    args = parser.parse_args()
    registry = json.loads((TOOLCHAIN / 'system-libraries.json').read_text())
    floor = json.loads((TOOLCHAIN / 'apple-targets.json').read_text())['targets']['macos']['floor']
    output = extract(args.sdk, registry, floor)
    verify_arm64_libsystem(args.sdk, floor)
    for lib, row in output.items():
        path = args.output / f'{lib}.symbols'
        encoded = (json.dumps(row, indent=2, ensure_ascii=True) + '\n').encode()
        if args.check:
            if path.read_bytes() != encoded:
                sys.exit(f'{path}: differs from macOS {floor} SDK')
        else:
            args.output.mkdir(parents=True, exist_ok=True)
            path.write_bytes(encoded)


if __name__ == '__main__':
    main()
