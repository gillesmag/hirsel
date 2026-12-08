"""Read the Place HEAD over the local bucket protocol and test an old conditional write."""
from datetime import datetime, timezone
from hashlib import sha256
from hmac import digest
import json
from pathlib import Path
import struct
import sys
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import Request, urlopen

state, endpoint, bucket, region, key, *prior = sys.argv[1:]
keys = json.loads((Path(state) / "credentials.json").read_bytes())
assert len({role["secret_access_key"] for role in keys.values()}) == 3
path = f"/{bucket}/{key}"
host = urlsplit(endpoint).netloc


def request(method, role, data=None, etag=None):
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    payload = sha256(data or b"").hexdigest()
    headers = {"host": host, "x-amz-date": stamp, "x-amz-content-sha256": payload}
    if etag is not None:
        headers["if-match"] = etag
    names = ";".join(sorted(headers))
    canonical = "".join(f"{name}:{headers[name]}\n" for name in sorted(headers))
    message = "\n".join([method, path, "", canonical, names, payload])
    scope = f"{stamp[:8]}/{region}/s3/aws4_request"
    signing = b"AWS4" + keys[role]["secret_access_key"].encode()
    for component in scope.split("/"):
        signing = digest(signing, component.encode(), "sha256")
    proof = "\n".join(["AWS4-HMAC-SHA256", stamp, scope, sha256(message.encode()).hexdigest()])
    signature = digest(signing, proof.encode(), "sha256").hex()
    access = keys[role]["access_key_id"]
    headers["authorization"] = (f"AWS4-HMAC-SHA256 Credential={access}/{scope}, "
                                f"SignedHeaders={names}, Signature={signature}")
    return urlopen(Request(endpoint + path, data=data, headers=headers, method=method), timeout=10)


with request("GET", "restore") as response:
    head = response.read()
    etag = response.headers["etag"]
assert head[16:24] == b"HIRSTORE" and head[28] == 7
hi, lo, epoch = struct.unpack_from("<QQQ", head, 32)
frames = {}
at = 72
while at < len(head):
    kind, flags, size = struct.unpack_from("<HHI", head, at)
    at += 16
    assert flags == 1 and at + size <= len(head) and kind not in frames
    frames[kind] = head[at:at + size]
    at += size
assert 0x0100 in frames, "the Place HEAD has no streamed attachment"
assert frames[0x0100][8] == 1, "the serving Place has no live stream"

print(json.dumps([hi, lo]))
if prior:
    saved = Path(prior[0])
    if saved.is_file():
        previous = json.loads(saved.read_bytes())
        assert (hi, lo) == (previous["hi"], previous["lo"])
        assert epoch > previous["epoch"]
        try:
            with request("PUT", "worker", bytes.fromhex(previous["head"]), previous["etag"]):
                raise AssertionError("the bucket accepted the deposed writer's HEAD")
        except HTTPError as refused:
            assert refused.code == 412, refused.code
        with request("GET", "restore") as response:
            assert response.read() == head
    else:
        saved.write_text(json.dumps(dict(hi=hi, lo=lo, epoch=epoch, etag=etag, head=head.hex())))
