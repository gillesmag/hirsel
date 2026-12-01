"""Extract the pure ML-DSA-65 groups of NIST's ACVP ML-DSA files.

Run with a checkout of usnistgov/ACVP-Server (975de31e) as the argument. Each
output is its source `prompt.json` or `expectedResults.json` with every other
test group removed; nothing else changes. The other ML-DSA-65 groups are
HashML-DSA and external-mu groups, which nothing here offers, and the whole
files are about 11 MB.
"""

import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
GROUPS = {'keyGen': {2}, 'sigGen': {3, 10, 15, 22}, 'sigVer': {3, 10}}


def main(server):
    for mode, groups in GROUPS.items():
        for part in ('prompt', 'expectedResults'):
            name = f'ML-DSA-{mode}-FIPS204'
            source = json.loads((server / 'gen-val/json-files' / name / f'{part}.json').read_bytes())
            source['testGroups'] = [g for g in source['testGroups'] if g['tgId'] in groups]
            if {g['tgId'] for g in source['testGroups']} != groups:
                raise ValueError(f'{name}/{part}.json: missing groups')
            target = HERE / name / f'{part}.json'
            target.parent.mkdir(exist_ok=True)
            target.write_text(json.dumps(source, indent=2) + '\n')


if __name__ == '__main__':
    main(Path(sys.argv[1]))
