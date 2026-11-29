"""Embed the checked-in float contract fixtures."""
import json
from pathlib import Path

from scalar_fixture import emit_scalar
from transcendental_fixture import emit_transcendental


def main():
    data = Path(__file__).with_name('more-test-cases.txt').read_text(encoding='ascii')
    if not data or not data.endswith('\n'):
        raise ValueError('expected newline-terminated float fixtures')
    print('fn nigel_parse_number_data() -> String {')
    print('    ' + json.dumps(data))
    print('}')

    rows = [line.split() for line in Path(__file__).with_name('ln_pow.txt').read_text().splitlines()]
    for op, width in [('ln', 4), ('pow', 5)]:
        cases = [row[1:] for row in rows if row[0] == op]
        if not cases or any(len(row) != width for row in cases):
            raise ValueError(f'invalid {op} fixture')
        fields = ', '.join(['u64'] * width)
        print(f'fn {op}_vectors() -> Inline[({fields}), {len(cases)}] {{')
        print('    [')
        for row in cases:
            print('        (' + ', '.join('0x' + word for word in row) + '),')
        print('    ]')
        print('}')

    emit_scalar()
    emit_transcendental()


if __name__ == '__main__':
    main()
