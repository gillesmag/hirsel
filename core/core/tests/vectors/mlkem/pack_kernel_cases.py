"""Pack fixed-size FIPS 203 inputs for the private-kernel native ABI law.

Run with a directory containing the pinned source JSON files. ACVP keyGen uses
prompt.json and expectedResults.json from ML-KEM-keyGen-FIPS203; encapDecap
uses internalProjection.json from ML-KEM-encapDecap-FIPS203. Both come from
usnistgov/ACVP-Server@c719d09ba78c58c8a2083f0967c23fafb2e088bc.
Wycheproof files come from C2SP/wycheproof@c0cfeee0654850a5f407628a00381e6e685227cd.
"""
import hashlib
import json
from pathlib import Path
import struct
import sys

source = Path(sys.argv[1])
files = {'G': 'keygen', 'E': 'encapsulation', 'D': 'decapsulation', 'S': 'seed-decapsulation'}
output = {kind: bytearray() for kind in files}

def cases(name, group=None):
    rows = json.loads((source / name).read_bytes())['testGroups']
    return [t for g in rows if group is None or g['tgId'] == group for t in g['tests']]

def save(kind, t, *fields):
    widths = {'G': (64, 1184, 2400), 'E': (32, 1184, 32, 1088, 32),
              'D': (2400, 1088, 32), 'S': (64, 1184, 32, 1088, 32)}
    data = [bytes.fromhex(f) for f in fields]
    if tuple(map(len, data)) != widths[kind]:
        raise ValueError(f'{kind}: incorrect shape for {t["tcId"]}')
    output[kind].extend(struct.pack('<cH', kind.encode(), t['tcId']))
    for part in data:
        output[kind].extend(part)

def h(ek):
    return hashlib.sha3_256(bytes.fromhex(ek)).hexdigest()

expected = {t['tcId']: t for t in cases('keyGen-expectedResults.json', 2)}
for t in cases('keyGen-prompt.json', 2):
    oracle = expected[t['tcId']]
    save('G', t, t['d'] + t['z'], oracle['ek'], oracle['dk'])
for t in cases('kem-internal.json', 2):
    save('E', t, t['m'], t['ek'], h(t['ek']), t['c'], t['k'])
for t in cases('kem-internal.json', 5):
    save('D', t, t['dk'], t['c'], t['k'])

# Variable-length rejections and structural key checks belong to the owning
# public API. The fixed-size ABI takes admitted operands.
for t in cases('mlkem_768_keygen_seed.json'):
    save('G', t, t['seed'], t['ek'], t['dk'])
for t in cases('mlkem_768_encaps.json'):
    if t['result'] == 'valid':
        save('E', t, t['m'], t['ek'], h(t['ek']), t['c'], t['K'])
for t in cases('mlkem_768.json'):
    if t['result'] == 'valid':
        save('S', t, t['seed'], t['ek'], h(t['ek']), t['c'], t['K'])
for t in cases('mlkem_768_semi_expanded_decaps.json'):
    if t['result'] == 'valid':
        save('D', t, t['dk'], t['c'], t['K'])
for kind, name in files.items():
    Path(__file__).with_name(name + '.bin').write_bytes(output[kind])

# FIPS 203 section 7.3, separate from ciphertext admission. Content under
# dkPKE and z does not participate in the hash check.
checks = bytearray()
def key_check(t, valid):
    key = bytes.fromhex(t['dk'])
    checks.extend(struct.pack('<cHBH', b'K', t['tcId'], valid, len(key)) + key)

for t in cases('kem-internal.json', 9):
    key_check(t, t['testPassed'])
for t in cases('mlkem_768_semi_expanded_decaps.json'):
    # Two cases test a malformed ciphertext with a well-formed expanded key.
    key_check(t, t['result'] == 'valid' or t['comment'].startswith('Ciphertext too'))
Path(__file__).with_name('expanded-key-check.bin').write_bytes(checks)
