"""One real operator exchange, observed independently at the listener and with desk replay."""
from base64 import b64encode
from hashlib import sha256
import json
import os
from pathlib import Path
import stat
import subprocess
import time
from urllib.request import Request, urlopen

from operator_fixture import RECORD_DIGEST, RECORD_MODE, release_artifact


def plaintext(tape, key):
    from cryptography.hazmat.primitives import hashes
    from cryptography.hazmat.primitives.ciphers.aead import ChaCha20Poly1305
    from cryptography.hazmat.primitives.kdf.hkdf import HKDF
    assert tape[:8] == b'HTSEAL1\0' and tape[40] == 1
    cipher = ChaCha20Poly1305(HKDF(hashes.SHA256(), 32, tape[8:40], tape[:8] + tape[40:73]).derive(key))
    raw = bytearray()
    for seq, at in enumerate(range(73, len(tape), 65536 + 16)):
        chunk = tape[at:at + 65536 + 16]
        last = len(chunk) < 65536 + 16
        raw.extend(cipher.decrypt(seq.to_bytes(12, 'big'), chunk, bytes([last])))
    assert last
    return raw


def capture_law(compiler, state, work, context, address, ready, env, secret_file, installed):
    original = ready()
    ordinary = (state / 'objects/assemblies' / installed['assembly']).read_bytes()
    image = release_artifact(state, original['digest'])
    original_image = sha256(image.read_bytes()).digest()
    assert ordinary[RECORD_MODE] in (0, 2) and ordinary[RECORD_DIGEST].hex() == original['digest']
    command = [compiler, 'tape', 'capture', 'app', '--context', str(context), '--for', '3s', '--json']
    received = os.urandom(24).hex().encode()
    with subprocess.Popen(command, env=env, cwd=work, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        try:
            deadline = time.monotonic() + 120
            while ready()['digest'] == original['digest']:
                assert proc.poll() is None, proc.communicate()
                assert time.monotonic() < deadline, 'recording did not become ready'
                time.sleep(0.05)
            request = Request(f'http://{address}/hirsel/status',
                              headers={'Authorization': 'Bearer ' + received.decode()})
            with urlopen(request, timeout=5) as response:
                assert json.load(response)['digest'] != original['digest']
            stdout, stderr = proc.communicate(timeout=90)
            assert proc.returncode == 0, (stdout, stderr)
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait()
    report = json.loads(stdout)
    assert report['outcome']['kind'] == 'Sealed', report
    path = Path(report['result']['path'])
    assert stat.S_IMODE(path.stat().st_mode) == 0o600
    sealed = path.read_bytes()
    assert received not in sealed and received not in stdout + stderr
    key = Path(env['HIRSEL_TAPE_KEY_FILE']).read_bytes()
    raw = plaintext(sealed, key)
    secret = secret_file.read_bytes()
    assert received in raw, 'the recorded generation did not receive the credential'
    for value in (secret, secret.hex().encode(), b64encode(secret)):
        assert value not in raw and value not in sealed and value not in stdout + stderr
    assert not list((state / 'scratch').rglob('run')), 'raw serving recording survived export'
    assert ready()['digest'] == original['digest']
    assert (state / 'objects/assemblies' / installed['assembly']).read_bytes() == ordinary
    assert sha256(image.read_bytes()).digest() == original_image
    companion = (state / 'objects/assemblies' / sealed[41:73].hex()).read_bytes()
    assert companion[:32] == ordinary[:32] and companion[RECORD_MODE] == 1
    secret_file.unlink()
    replay = subprocess.run([compiler, 'tape', 'replay', str(path), '--state', str(state), '--json'],
                            cwd=work, env=env, capture_output=True)
    assert replay.returncode == 0, (replay.stdout, replay.stderr)
    replayed = json.loads(replay.stdout)
    assert replayed['result']['verdict']['kind'] == 'Sealed'
    assert replayed['result']['build'] == 'Same'
    assert replayed['result']['assembly'] == sealed[41:73].hex()
    assert b'replay: build differs' not in replay.stderr
    assert replayed['result']['guest'] == {'exit': 0, 'signal': None}
