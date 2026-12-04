"""Pack the TLS-5 AEAD vectors for the shared core law runner."""
from pathlib import Path
import re
import struct
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))

from signature_vectors import read_groups, validity

CHACHA, AES128, AES256 = range(3)
SEAL, OPEN, BOTH, TAMPERED, INVALID = range(5)


def cavp():
    # NIST gcmtestvectors.zip, all IVlen=96 and Taglen=128 records.
    # The excerpts retain the original group headers, field values and Count.
    for size, alg in [(128, AES128), (256, AES256)]:
        for name, mode in [('gcmEncryptExtIV', SEAL), ('gcmDecrypt', OPEN)]:
            source = HERE / f'{name}{size}.rsp'
            groups = re.split(r'^\[Keylen = (\d+)\]$', source.read_text(), flags=re.M)
            expected_groups = {(pt, aad) for pt in (0, 104, 128, 256, 408)
                               for aad in (0, 128, 160, 384, 720)}
            for keylen, group in zip(groups[1::2], groups[2::2], strict=True):
                header, *rows = re.split(r'^Count = (\d+)\n', group, flags=re.M)
                dimensions = dict(re.findall(r'^\[(IVlen|PTlen|AADlen|Taglen) = (\d+)\]$', header, re.M))
                shape = (int(dimensions['PTlen']), int(dimensions['AADlen']))
                if int(keylen) != size or dimensions['IVlen'] != '96' or dimensions['Taglen'] != '128':
                    raise ValueError(f'{source.name}: unexpected key, IV or tag size')
                if shape not in expected_groups or list(map(int, rows[::2])) != list(range(15)):
                    raise ValueError(f'{source.name}: unexpected group or Count sequence for {shape}')
                expected_groups.remove(shape)
                for row in rows[1::2]:
                    fields = dict(re.findall(r'^(Key|IV|AAD|PT|CT|Tag) = ?([\da-f]*)$', row, re.M))
                    outcome = TAMPERED if re.search(r'^FAIL$', row, re.M) else mode
                    if outcome == TAMPERED and mode != OPEN:
                        raise ValueError(f'{source.name}: unexpected FAIL in encryption group {shape}')
                    plain = '' if outcome == TAMPERED else fields['PT']
                    yield alg, outcome, [fields['Key'], fields['IV'], fields['AAD'],
                                         plain, fields['CT'] + fields['Tag']]
            if expected_groups:
                raise ValueError(f'{source.name}: missing groups {sorted(expected_groups)}')


def wycheproof():
    # C2SP/Wycheproof commit 65ca494727a52944c204441c860b039e6786b99b.
    for name, count in [('aes_gcm', 316), ('chacha20_poly1305', 325)]:
        for group in read_groups(HERE / f'{name}_test.json', expected_count=count):
            key_size = group['keySize']
            expected_algs = (
                [CHACHA] if name != 'aes_gcm' else
                {128: [AES128], 192: [AES128, AES256], 256: [AES256]}[key_size]
            )
            for test in group['tests']:
                valid = validity(test)
                if group['ivSize'] != 96 or key_size == 192:
                    mode = INVALID
                else:
                    mode = BOTH if valid else TAMPERED
                fields = [test[field] for field in ['key', 'iv', 'aad', 'msg']]
                fields.append(test['ct'] + test['tag'])
                for alg in expected_algs:
                    yield alg, mode, fields


def emit(name, vectors):
    data = bytearray()
    for alg, mode, fields in vectors:
        fields = [bytes.fromhex(value) for value in fields]
        data.extend(struct.pack('<BB5H', alg, mode, *map(len, fields)))
        for field in fields:
            data.extend(field)
    literal = ''.join(f'\\x{byte:02x}' for byte in data)
    print(f'fn {name}() -> Bytes {{ b"{literal}" }}')


emit('cavp_data', cavp())
emit('wycheproof_data', wycheproof())
