"""Pack Wycheproof HKDF-SHA256 inputs and independent HMAC oracles."""
import hmac
from pathlib import Path
import struct
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))

from signature_vectors import read_groups, validity

# C2SP/Wycheproof commit 65ca494727a52944c204441c860b039e6786b99b.
data = bytearray()
for group in read_groups(HERE / 'hkdf_sha256_test.json', expected_count=86):
    for test in group['tests']:
        ikm, salt, info = (bytes.fromhex(test[name]) for name in ('ikm', 'salt', 'info'))
        tag = (
            hmac.digest(bytes.fromhex(test['okm']), b'x', 'sha256')
            if validity(test)
            else b''
        )
        data.extend(struct.pack('<6H', test['tcId'], test['size'], len(ikm),
                                len(salt), len(info), len(tag)))
        data.extend(ikm + salt + info + tag)
literal = ''.join(f'\\x{byte:02x}' for byte in data)
print(f'fn wycheproof_data() -> Bytes {{ b"{literal}" }}')
