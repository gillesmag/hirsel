"""Render the pinned Wycheproof ML-DSA-65 verify cases and ACVP sigVer tcId 39.

`mldsa_65_verify_test.json` is C2SP/wycheproof c0cfeee's
`testvectors_v1/mldsa_65_verify_test.json`, byte for byte. `acvp/` holds the
pure ML-DSA-65 groups of usnistgov/ACVP-Server 975de31e (`acvp/extract.py`).
"""

import json
from pathlib import Path
import struct
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))

from signature_vectors import fixture, literal, read_groups, validity

# The tcIds each law of docs/spec/core-crypto.md names, with the verdict the
# spec derives for each from FIPS 204. Every other case belongs to ML1.
NAMED = {
    2: {**{tc: False for tc in (138, 139, *range(84, 134))}, 61: True},
    3: {**{tc: False for tc in (16, 17, 18, 19, 20, 150, 151, 152, 160)}, 148: True, 149: True},
    4: {1: True, 2: True, 3: False, 4: False},
    5: {tc: False for tc in (6, 7, 157, 69, 70, 158, 159)},
}
LAW = {tc: law for law, cases in NAMED.items() for tc in cases}


def wycheproof():
    keys, rows = bytearray(), []
    for group in read_groups(HERE / 'mldsa_65_verify_test.json'):
        key = bytes.fromhex(group['publicKey'])
        key_at = len(keys)
        keys.extend(key)
        for test in group['tests']:
            tc = test['tcId']
            verdict = validity(test) and not test.get('ctx')
            law = LAW.get(tc, 1)
            if law != 1 and NAMED[law][tc] != verdict:
                raise ValueError(f'tcId {tc}: Wycheproof disagrees with ML{law}')
            rows.append((tc, verdict, law, key_at, len(key),
                         bytes.fromhex(test['msg']), bytes.fromhex(test['sig'])))
    if set(LAW) - {tc for tc, *_ in rows}:
        raise ValueError('a named tcId is missing from the file')
    return bytes(keys), rows


def records(rows):
    # Each record is tcId, verdict, law, key offset and length, message length
    # and signature length as u64 LE words, then the message and signature.
    out = bytearray()
    for tc, verdict, law, key_at, key_len, msg, sig in rows:
        out.extend(struct.pack('<7Q', tc, verdict, law, key_at, key_len, len(msg), len(sig)))
        out.extend(msg + sig)
    return bytes(out)


def acvp_sigver_39():
    name = HERE / 'acvp/ML-DSA-sigVer-FIPS204'
    prompt = json.loads((name / 'prompt.json').read_bytes())
    expected = json.loads((name / 'expectedResults.json').read_bytes())
    test = next(t for g in prompt['testGroups'] if g['tgId'] == 3 for t in g['tests'] if t['tcId'] == 39)
    passed = next(t for g in expected['testGroups'] if g['tgId'] == 3
                  for t in g['tests'] if t['tcId'] == 39)['testPassed']
    if test['context'] or passed:
        raise ValueError('sigVer tgId 3 tcId 39 is no longer the empty-context failure')
    return bytes.fromhex(test['pk']), bytes.fromhex(test['message']), bytes.fromhex(test['signature'])


def main():
    keys, rows = wycheproof()
    print(f'fn wycheproof_keys() -> Bytes {{ {literal(keys)} }}')
    print(f'fn wycheproof_cases() -> Bytes {{ {literal(records(rows))} }}')
    _, _, _, key_at, key_len, msg, sig = next(row for row in rows if row[0] == 1)
    fixture('tc1', keys[key_at:key_at + key_len], msg, sig)
    fixture('acvp_sigver_39', *acvp_sigver_39())


if __name__ == '__main__':
    main()
