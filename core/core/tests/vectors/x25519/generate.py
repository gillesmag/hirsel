"""Pack all Wycheproof X25519 agreements, including low-order refusals."""
import hmac
from pathlib import Path
import struct
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from signature_vectors import literal, read_groups

# C2SP/Wycheproof c0cfeee0654850a5f407628a00381e6e685227cd.
records = bytearray()
for group in read_groups(HERE / 'x25519_test.json', expected_count=518):
    for case in group['tests']:
        secret, peer, shared = (bytes.fromhex(case[field]) for field in ('private', 'public', 'shared'))
        if not (len(secret) == len(peer) == len(shared) == 32):
            raise ValueError(f'unexpected raw key length in tcId {case["tcId"]}')
        refuse = 'ZeroSharedSecret' in case['flags']
        if refuse != (shared == bytes(32)) or case['result'] not in ('acceptable', 'valid'):
            raise ValueError(f'unexpected contributory verdict in tcId {case["tcId"]}')
        records.extend(struct.pack('<HB', case['tcId'], refuse))
        records.extend(secret + peer + hmac.digest(shared, b'x', 'sha256'))
print(f'fn vectors() -> Bytes {{ {literal(bytes(records))} }}')
