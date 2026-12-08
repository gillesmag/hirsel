"""Public-key admission vectors for ML-KEM-768."""
import gzip
import json
from pathlib import Path
import struct
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from signature_vectors import literal, validity

# C2SP/wycheproof@c0cfeee0654850a5f407628a00381e6e685227cd, testvectors_v1.
# Every invalid encaps case in this revision has an invalid public key.
with gzip.open(HERE / 'mlkem_768_encaps.json.gz', 'rt') as source:
    groups = json.load(source)['testGroups']
wycheproof = []
for group in groups:
    for case in group['tests']:
        valid = validity(case)
        if not valid and not ('ModulusOverflow' in case['flags'] or case.get('comment') in
                              ('Public key not reduced', 'Public key is too short', 'Public key is too long')):
            raise ValueError(f'unrecognized invalid case {case["tcId"]}')
        wycheproof.append((case['tcId'], valid, bytes.fromhex(case['ek'])))
if sorted(row[0] for row in wycheproof) != list(range(2, 267)):
    raise ValueError('incomplete Wycheproof encapsulation corpus')

# usnistgov/ACVP-Server@c719d09ba78c58c8a2083f0967c23fafb2e088bc,
# ML-KEM-encapDecap-FIPS203/internalProjection.json. Keep only the public fields.
group = json.loads((HERE / 'encapsulationKeyCheck.json').read_bytes())
acvp = [(case['tcId'], case['testPassed'], bytes.fromhex(case['ek'])) for case in group['tests']]
if [row[0] for row in acvp] != list(range(136, 146)):
    raise ValueError('incomplete ACVP encapsulationKeyCheck group')

for name, cases in [('wycheproof', wycheproof), ('acvp', acvp)]:
    records = bytearray()
    for tc_id, valid, wire in cases:
        records.extend(struct.pack('<HBH', tc_id, valid, len(wire)))
        records.extend(wire)
    print(f'fn {name}_keys() -> Bytes {{ {literal(bytes(records))} }}')
