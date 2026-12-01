"""Render the pinned Wycheproof ML-DSA-65 verify and sign_seed cases and ACVP
sigVer tcId 39 and keyGen tgId 2.

`mldsa_65_verify_test.json` and `mldsa_65_sign_seed_test.json` are
C2SP/wycheproof c0cfeee's files of those names in `testvectors_v1/`, byte for
byte. `acvp/` holds the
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


def sign_seed():
    # ML8's cases: every valid one with a msg and no ctx, whose rnd is its own
    # or, without one, 32 zero bytes (FIPS 204's deterministic variant), and
    # the seeds of the wrong length, which give Invalid. Each group's seed and
    # public key sit together in the first blob.
    groups, rows = bytearray(), []
    for group in read_groups(HERE / 'mldsa_65_sign_seed_test.json'):
        seed = bytes.fromhex(group['privateSeed'] or '')
        public = bytes.fromhex(group['publicKey'] or '')
        seed_at = len(groups)
        groups.extend(seed + public)
        for test in group['tests']:
            if 'msg' not in test or test.get('ctx'):
                continue
            bad_seed = 'IncorrectPrivateKeyLength' in test['flags']
            if not bad_seed and not validity(test):
                continue
            if bad_seed == (len(seed) == 32 and len(public) == 1952):
                raise ValueError(f"tcId {test['tcId']}: seed length disagrees with its flag")
            rnd = bytes.fromhex(test.get('rnd', '00' * 32))
            sig = b'' if bad_seed else bytes.fromhex(test['sig'])
            rows.append((test['tcId'], bad_seed, seed_at, len(seed), len(public),
                         bytes.fromhex(test['msg']), rnd, sig))
    ids = {row[0] for row in rows}
    if not {91, 92, 93, 109} <= ids:
        raise ValueError('a tcId ML8 names is missing from the file')
    out = bytearray()
    for tc, bad, seed_at, seed_len, public_len, msg, rnd, sig in rows:
        out.extend(struct.pack('<8Q', tc, bad, seed_at, seed_len, public_len,
                               len(msg), len(rnd), len(sig)))
        out.extend(msg + rnd + sig)
    return bytes(groups), bytes(out)


def keygen():
    # keyGen tgId 2: tcId, then the seed and public key lengths as u64 LE
    # words, then the seed and the expected pk.
    name = HERE / 'acvp/ML-DSA-keyGen-FIPS204'
    prompt = json.loads((name / 'prompt.json').read_bytes())
    expected = json.loads((name / 'expectedResults.json').read_bytes())
    seeds = {t['tcId']: t['seed'] for g in prompt['testGroups'] if g['tgId'] == 2 for t in g['tests']}
    out, cases = bytearray(), 0
    for group in expected['testGroups']:
        if group['tgId'] != 2:
            continue
        for test in group['tests']:
            seed, public = bytes.fromhex(seeds[test['tcId']]), bytes.fromhex(test['pk'])
            out.extend(struct.pack('<3Q', test['tcId'], len(seed), len(public)))
            out.extend(seed + public)
            cases += 1
    if 26 not in seeds or cases != len(seeds):
        raise ValueError('keyGen tgId 2 is not the pinned group')
    return bytes(out)


def main():
    keys, rows = wycheproof()
    print(f'fn wycheproof_keys() -> Bytes {{ {literal(keys)} }}')
    print(f'fn wycheproof_cases() -> Bytes {{ {literal(records(rows))} }}')
    _, _, _, key_at, key_len, msg, sig = next(row for row in rows if row[0] == 1)
    fixture('tc1', keys[key_at:key_at + key_len], msg, sig)
    fixture('acvp_sigver_39', *acvp_sigver_39())
    groups, cases = sign_seed()
    print(f'fn sign_seed_groups() -> Bytes {{ {literal(groups)} }}')
    print(f'fn sign_seed_cases() -> Bytes {{ {literal(cases)} }}')
    print(f'fn keygen_cases() -> Bytes {{ {literal(keygen())} }}')


if __name__ == '__main__':
    main()
