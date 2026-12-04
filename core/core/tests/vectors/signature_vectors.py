"""Render independent signature fixtures for the core contract walker."""

import json
import struct


def read_groups(path, *, expected_count=None):
    source = json.loads(path.read_bytes())
    groups = source['testGroups']
    count = sum(len(group['tests']) for group in groups)
    if count != source['numberOfTests']:
        raise ValueError(f'{path}: test count mismatch')
    if expected_count is not None:
        ids = {test['tcId'] for group in groups for test in group['tests']}
        if count != expected_count or ids != set(range(1, expected_count + 1)):
            raise ValueError(f'{path}: expected one test for each tcId 1–{expected_count}')
        if any(not group['tests'] for group in groups):
            raise ValueError(f'{path}: empty test group')
    return groups


def literal(value):
    if isinstance(value, bytes):
        return 'b"' + ''.join(f'\\x{byte:02x}' for byte in value) + '"'
    if isinstance(value, bool):
        return str(value).lower()
    return str(value)


def tuple_literal(row):
    return '(' + ', '.join(map(literal, row)) + ')'


def table(name, rows):
    # Each row starts with its ID, verdict and lengths as u64 LE words,
    # followed by the key components, message and signature bytes.
    records = bytearray()
    for case_id, *parts, verdict in rows:
        header = (case_id, verdict, *(len(part) for part in parts))
        records.extend(struct.pack('<' + 'Q' * len(header), *header))
        records.extend(b''.join(parts))
    print(f'fn {name}() -> Bytes {{ {literal(bytes(records))} }}')


def fixture(name, *parts):
    types = ', '.join(['Bytes'] * len(parts))
    print(f'fn {name}() -> ({types}) {{ {tuple_literal(parts)} }}')


def validity(test):
    return {'valid': True, 'invalid': False}[test['result']]
