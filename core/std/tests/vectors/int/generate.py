"""Embed the checked-in exact number theory vectors."""

from collections import defaultdict
from pathlib import Path


def emit():
    groups = defaultdict(list)
    shape = {'ilog': (2, 2), 'ilog10': (1, 2), 'isqrt': (1, 1), 'factors': (2, 3)}
    for line in Path(__file__).with_name('number_theory.txt').read_text(encoding='ascii').splitlines():
        op, arguments, expected, parity = line.split()
        args, result = arguments.split(','), parity.split(',')
        if shape[op] != (len(args), len(result)) or expected != parity:
            raise ValueError(f'invalid number theory row: {line}')
        groups[op].append(args + result)
    if groups.keys() != shape.keys():
        raise ValueError('missing number theory workload')
    for op, rows in groups.items():
        columns = ', '.join(['u64'] * sum(shape[op]))
        print(f'fn {op}_vectors() -> Inline[({columns}), {len(rows)}] {{')
        print('    [')
        for row in rows:
            print('        (' + ', '.join('0x' + value for value in row) + '),')
        print('    ]\n}')


if __name__ == '__main__':
    emit()
