"""Exercise the installed launcher's directory and Fleet Bucket erasers."""
from hashlib import sha256
from hmac import digest
import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile
from urllib.parse import urlsplit
from urllib.request import Request, urlopen

# Anchored to this file: the host re-runs it as `ctl` from its own state directory.
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "core/tools"))
from scratch_xdg import scratch_xdg


def enum_tags(relpath, type_name):
    lines = (ROOT / relpath).read_text(encoding="utf-8").splitlines()
    prefix = f"pub type {type_name}"
    start = next(i for i, line in enumerate(lines)
                 if line.startswith(prefix) and len(line) > len(prefix) and line[len(prefix)] in ": =")
    rhs = lines[start].split("=", 1)[1].split("//", 1)[0].strip()
    if rhs:
        names = [part.strip().split("(")[0].strip() for part in rhs.split("|")]
        return {name: idx for idx, name in enumerate(names)}
    names = []
    for line in lines[start + 1:]:
        if not line.strip():
            break
        stripped = line.split("//", 1)[0].strip()
        if not stripped:
            continue
        if not line.startswith("    "):
            break
        if stripped.startswith("|"):
            stripped = stripped[1:].strip()
        elif names:
            continue
        names.append(stripped.split("(")[0].strip())
    return {name: idx for idx, name in enumerate(names)}


OPERATOR_ASK = enum_tags("core/programs/fleet/live_control.hirsel", "OperatorAsk")
OPERATOR_ANSWER = enum_tags("core/programs/fleet/live_control.hirsel", "OperatorAnswer")
REMOVAL_PHASE = enum_tags("core/programs/fleet/live_removal.hirsel", "RemovalPhase")
LAUNCHER_REQUEST = enum_tags("core/programs/platform/launcher.hirsel", "Request")
LAUNCHER_EVENT = enum_tags("core/programs/platform/launcher.hirsel", "Event")


def field(value):
    return struct.pack("<I", len(value)) + value


def event(stream):
    header = stream.read(4)
    assert len(header) == 4, "launcher closed its catalog session before completion"
    width, = struct.unpack("<I", header)
    body = stream.read(width)
    assert len(body) == width, "truncated launcher event"
    return body


def exchange(ctl, stream, request, completion):
    ctl.sendall(field(request))
    while event(stream) != completion:
        pass


def remove_wait_json(hirsel, state, env, wait, phases):
    state.mkdir(mode=0o700)
    place, generation = 71, 8
    command = [hirsel, "fleet", "remove", "--place", str(place), "--state", state,
               wait, "--json"]
    with socket.socket(socket.AF_UNIX) as controller:
        controller.bind(str(state / "fleet.sock"))
        controller.listen()
        controller.settimeout(10)
        with subprocess.Popen(command, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, text=True) as client:
            for phase, until_ms, has_window in phases:
                peer, _ = controller.accept()
                with peer, peer.makefile("rb") as stream:
                    peer.settimeout(10)
                    assert event(stream) == struct.pack("<IQ", OPERATOR_ASK["RemovePlace"], place)
                    reply = struct.pack("<IQI", OPERATOR_ANSWER["RemovalRecorded"],
                                        generation, REMOVAL_PHASE[phase])
                    if until_ms is not None:
                        reply += struct.pack("<Q", until_ms)
                    peer.sendall(field(reply + struct.pack("<?", has_window)))
                peer, _ = controller.accept()
                with peer, peer.makefile("rb") as stream:
                    peer.settimeout(10)
                    assert event(stream) == struct.pack(
                        "<IQQI", OPERATOR_ASK["RemovalStream"], place, generation, 0)
                    peer.sendall(field(struct.pack("<II", OPERATOR_ANSWER["PendingStream"], 0)))  # None
            output, error = client.communicate(timeout=10)
            assert client.returncode == 0, (output, error)
    phase, until_ms, _ = phases[-1]
    expected = dict(place=place, generation=generation, phase=phase, state=phase,
                    outstanding_streams=[])
    if until_ms is not None:
        expected["until_ms"] = until_ms
    response = json.loads(output)
    assert response["command"] == "fleet remove" and response["contract"] == "wait", output
    assert response["result"] == expected, output


def removal_wait_law(hirsel, work, env):
    prompt = ("Retained", 1700000000000, False)
    window = ("Retained", 1700086400000, True)
    removed = ("Removed", None, False)
    remove_wait_json(hirsel, work / "prompt", env, "--wait=5s",
                     [("ReadyToErase", None, False), prompt, removed])
    remove_wait_json(hirsel, work / "window", env, "--wait=5s", [window])
    remove_wait_json(hirsel, work / "erased", env, "--wait=erased",
                     [window, ("Removed", None, True)])

def erase_claim(designation=1, step=0, pinned_holder=None):
    # EraseClaim(designation, step, store=None, expect=None, expect_progress=None,
    # attempt=0..16, class=Permit, retirement=None, pinned, finish=None).
    pinned = (
        struct.pack("<I", 0)
        if pinned_holder is None
        else struct.pack("<IQ", 1, 1) + field(pinned_holder)
    )
    return (
        struct.pack("<QIIII", designation, step, 0, 0, 0)
        + field(bytes(range(16)))
        + struct.pack("<II", 0, 0)
        + pinned
        + struct.pack("<I", 0)
    )


def fetch_object(endpoint, key, *, bucket="drill", access="reader", secret=None,
                 region="us-east-1", stamp="20260101T000000Z"):
    if secret is None:
        from store_object_server import KEYS
        secret = KEYS[access]
    parsed = urlsplit(endpoint)
    path = f"/{bucket}/{key}"
    date, service, last = stamp[:8], "s3", "aws4_request"
    payload = "UNSIGNED-PAYLOAD"
    headers = {
        "host": parsed.netloc,
        "x-amz-content-sha256": payload,
        "x-amz-date": stamp,
    }
    names = ";".join(sorted(headers))
    signed = "".join(f"{k}:{headers[k]}\n" for k in sorted(headers))
    canonical = "\n".join(["GET", path, "", signed, names, payload])
    scope = "/".join([date, region, service, last])
    msg = "\n".join([
        "AWS4-HMAC-SHA256", stamp, scope, sha256(canonical.encode()).hexdigest(),
    ])
    signing = b"AWS4" + secret
    for part in [date, region, service, last]:
        signing = digest(signing, part.encode(), "sha256")
    sig = digest(signing, msg.encode(), "sha256").hex()
    auth = (
        f"AWS4-HMAC-SHA256 Credential={access}/{scope}, "
        f"SignedHeaders={names}, Signature={sig}"
    )
    req = Request(
        f"{endpoint}{path}",
        headers={
            "X-Amz-Date": stamp,
            "X-Amz-Content-Sha256": payload,
            "Authorization": auth,
        },
    )
    with urlopen(req, timeout=10) as resp:
        return resp.read()


def catalog(control):
    # The native launcher admits only its own catalog process to this socket.
    with socket.socket(socket.AF_UNIX) as ctl:
        ctl.settimeout(20)
        ctl.connect(control)
        with ctl.makefile("rb") as stream:
            ctl.sendall(field(struct.pack("<I", LAUNCHER_REQUEST["Hello"])))
            assert event(stream).startswith(struct.pack("<I", LAUNCHER_EVENT["Inventory"])), "expected Inventory"

            # A class child with a Disk store owes its group's directory after drain; the
            # launcher derives it from the group's name.
            directory = Path("groups", "child").resolve()
            delete_store = struct.pack("<I", LAUNCHER_REQUEST["DeleteStore"]) + field(b"child")
            store_deleted = struct.pack("<I", LAUNCHER_EVENT["StoreDeleted"]) + field(b"child")
            exchange(ctl, stream, delete_store, store_deleted)
            assert not directory.exists(), "StoreDeleted preceded directory removal"

            # EraseSeat runs Detach to install the permanent tombstone, then FinishErase
            # carrying the pinned terminal pair to sweep non-head objects while keeping head.
            endpoint = Path("endpoint").read_text(encoding="utf-8")
            seat = b"".join(map(field, (endpoint.encode(), b"us-east-1", b"drill", b"fleet/place/2/")))
            detach = erase_claim(designation=1, step=0)
            detach_order = struct.pack("<IQQ", LAUNCHER_REQUEST["EraseSeat"], 2, 8) + seat + field(detach)
            detach_done = struct.pack("<IQQ", LAUNCHER_EVENT["SeatStoreDeleted"], 2, 8) + field(detach)
            exchange(ctl, stream, detach_order, detach_done)

            head = fetch_object(endpoint, "fleet/place/2/head")
            assert len(head) >= 104, f"unexpected tombstone length {len(head)}"
            holder = head[88:104]

            finish = erase_claim(designation=2, step=1, pinned_holder=holder)
            finish_order = struct.pack("<IQQ", LAUNCHER_REQUEST["EraseSeat"], 2, 8) + seat + field(finish)
            finish_done = struct.pack("<IQQ", LAUNCHER_EVENT["SeatStoreDeleted"], 2, 8) + field(finish)
            exchange(ctl, stream, finish_order, finish_done)
            Path("completed").touch()


def main():
    from store_object_server import ObjectServer, KEYS

    hirsel = (Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel").resolve()
    with tempfile.TemporaryDirectory(dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT")) as root:
        work = Path(root)
        state = work / "host"
        state.mkdir(mode=0o700)
        (state / "ctl").symlink_to(Path(__file__).resolve())
        (state / "ingress").write_text("import signal\nsignal.pause()\n")
        # The class child's Store is its group's directory (launch.md "Group directories").
        directory = state / "groups" / "child"
        directory.mkdir(parents=True)
        (directory / "data").write_bytes(b"retired")
        fixture = work / "objects.json"
        fixture.write_text("{}")
        env = dict(os.environ, XDG_CONFIG_HOME=str(work / "config"), **scratch_xdg(work / "operator-cache", work / "operator"))
        removal_wait_law(hirsel, work, env)
        eraser = hirsel.parent / "libexec/hirsel/store_erase"
        without_job = subprocess.run([eraser, erase_claim().hex()], env=env, timeout=10)
        assert without_job.returncode == 64, "the eraser accepted argv without a private job"
        recovery = subprocess.check_output([hirsel, "secret", "recovery-public"], input=os.urandom(32), env=env)
        subprocess.run([hirsel, "secret", "init", "--state", state, "--recovery-recipient",
                        recovery.decode().strip()], check=True, env=env)
        credential = json.dumps({"AccessKeyId": "expiry", "SecretAccessKey": KEYS["expiry"].decode(),
                                 "Token": "erase-test", "Expiration": "2099-01-01T00:00:00Z"}).encode()
        subprocess.run([hirsel, "secret", "set", "fleet_bucket", "--state", state], input=credential,
                       check=True, env=env)
        with ObjectServer(fixture) as objects:
            objects.objects.update({"fleet/place/2/orphan": b"remove", "fleet/place/3/keep": b"keep"})
            (state / "endpoint").write_text(f"http://127.0.0.1:{objects.server_port}")
            result = subprocess.run([
                hirsel, "dev", "launcher", "--control", state / "launcher.sock", "--state", state,
                "--operator-listen", state / "operator.sock", "--platform-host", sys.executable,
                "--set", "host.max_places=1", "--set", "host.bucket.cred=sealed:fleet_bucket",
            ], timeout=40, env=env)
            assert result.returncode == 64 and (state / "completed").is_file(), (result.returncode, objects.requests)
            assert set(objects.objects) == {"fleet/place/2/head", "fleet/place/3/keep"}, list(objects.objects)
            assert objects.objects["fleet/place/3/keep"] == b"keep"
            assert not objects.denied, objects.denied
            assert any(r[:3] == ("expiry", "PUT", "fleet/place/2/head") for r in objects.requests)
            assert any(r[:3] == ("expiry", "DELETE", "fleet/place/2/orphan") for r in objects.requests)
            assert not any(r[:3] == ("expiry", "DELETE", "fleet/place/2/head") for r in objects.requests)


if __name__ == "__main__":
    if Path(sys.argv[0]).name == "ctl":
        try:
            catalog(sys.argv[1])
        except Exception:
            import traceback
            traceback.print_exc()
            sys.exit(74)
        sys.exit(64)
    main()
