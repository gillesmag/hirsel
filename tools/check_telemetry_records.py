#!/usr/bin/env python3
"""Hold the Runner's telemetry records free of byte arrays (telemetry DESIGN §8 L4).

    tools/check_telemetry_records.py    check the Runner and Store telemetry modules

A Runner record is a `plain` type, so the compiler already refuses `Bytes`, `String` and
`Secret` in one. What it admits is an `Inline[u8, N]`: a fixed byte array that an unsealed
credential (a `Hello` token, a header value) can be copied into. The Runner's records hold
no byte array; their trace and span ids are the opaque `std.telemetry.Context` and `u64`
words. So:

1. Every `telemetry.emit` and `telemetry.close` call in the Runner and Store packages is in
   a telemetry module (`*telemetry.hirsel`), where the record types are declared.
2. No type declared in those modules has an `Inline[u8, _]` field.

Runs in `fmt.py --check`.
"""
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
PACKAGES = ('core/programs/runner', 'core/programs/store')
SINK_CALL = re.compile(r'\btelemetry\.(emit|close)\(')
TYPE_DECL = re.compile(r'^(?:pub )?(?:resource )?type (\w+)[^{=\n]*\{(.*?)^\}', re.S | re.M)
BYTE_ARRAY = re.compile(r'Inline\[\s*u8\s*,')


def is_module(path):
    return path.name.endswith('telemetry.hirsel')


def problems(root):
    found = []
    for package in PACKAGES:
        for path in sorted((root / package).glob('*.hirsel')):
            text = path.read_text()
            rel = path.relative_to(root)
            if not is_module(path):
                for line, row in enumerate(text.splitlines(), 1):
                    if SINK_CALL.search(row) and not row.lstrip().startswith('//'):
                        found.append(f'{rel}:{line}: a telemetry record is sent outside a '
                                     'telemetry module; declare and send it in *telemetry.hirsel')
                continue
            for decl in TYPE_DECL.finditer(text):
                if BYTE_ARRAY.search(decl.group(2)):
                    line = text.count('\n', 0, decl.start()) + 1
                    found.append(f'{rel}:{line}: record type `{decl.group(1)}` has an '
                                 'Inline[u8, _] field; a Runner record holds no byte array')
    return found


def check(root=ROOT):
    found = problems(root)
    for problem in found:
        print(f'check_telemetry_records: {problem}', file=sys.stderr)
    return not found


if __name__ == '__main__':
    sys.exit(0 if check() else 1)
