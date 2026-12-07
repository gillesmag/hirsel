"""Exercise the installed launcher's directory and Fleet Bucket erasers."""
import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile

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


def remove_wait_json(hirsel, state, env):
    state.mkdir(mode=0o700)
    place, generation = 71, 8
    command = [hirsel, "fleet", "remove", "--place", str(place), "--state", state,
               "--wait=5s", "--json"]
    with socket.socket(socket.AF_UNIX) as controller:
        controller.bind(str(state / "fleet.sock"))
        controller.listen()
        controller.settimeout(10)
        with subprocess.Popen(command, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, text=True) as client:
            for phase in [REMOVAL_PHASE["ReadyToErase"], REMOVAL_PHASE["Removed"]]:
                peer, _ = controller.accept()
                with peer, peer.makefile("rb") as stream:
                    peer.settimeout(10)
                    assert event(stream) == struct.pack("<IQ", OPERATOR_ASK["RemovePlace"], place)
                    peer.sendall(field(struct.pack(
                        "<IQI", OPERATOR_ANSWER["RemovalRecorded"], generation, phase)))
                peer, _ = controller.accept()
                with peer, peer.makefile("rb") as stream:
                    peer.settimeout(10)
                    assert event(stream) == struct.pack(
                        "<IQQI", OPERATOR_ASK["RemovalStream"], place, generation, 0)
                    peer.sendall(field(struct.pack("<II", OPERATOR_ANSWER["PendingStream"], 0)))  # None
            output, error = client.communicate(timeout=10)
            assert client.returncode == 0, (output, error)
    assert json.loads(output) == dict(place=place, generation=generation, phase="Removed",
                                     state="Removed", outstanding_streams=[])


def erase_claim():
    # designation=1, step=FinishErase, store=None, expect=None, expect_progress=None,
    # attempt=0..16, class=Permit, retirement=None, pinned=None, finish=None.
    return (
        struct.pack("<QIIII", 1, 1, 0, 0, 0)
        + field(bytes(range(16)))
        + struct.pack("<IIII", 0, 0, 0, 0)
    )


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

            # EraseSeat carries the exact controller-authorized unbound FinishErase.
            endpoint = Path("endpoint").read_bytes()
            seat = b"".join(map(field, (endpoint, b"us-east-1", b"drill", b"fleet/place/2/")))
            claim = erase_claim()
            order = struct.pack("<IQQ", LAUNCHER_REQUEST["EraseSeat"], 2, 8) + seat + field(claim)
            completion = struct.pack("<IQQ", LAUNCHER_EVENT["SeatStoreDeleted"], 2, 8) + field(claim)
            exchange(ctl, stream, order, completion)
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
        remove_wait_json(hirsel, work / "controller", env)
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
            assert objects.objects == {"fleet/place/3/keep": b"keep"}, objects.objects
            assert not objects.denied, objects.denied
            assert any(r[:3] == ("expiry", "DELETE", "fleet/place/2/orphan") for r in objects.requests)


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
