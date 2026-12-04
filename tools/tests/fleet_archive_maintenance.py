"""Run the installed periodic maintenance owner against active and retired Store lineages."""
import argparse
import json
import os
from pathlib import Path
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
from urllib.parse import parse_qs, urlsplit

from fleet_deploy_delivery import SeatHandler, address, assignment_key, link_identity, openssl, process, until
from store_archive_server import ArchiveServer, KEYS

FIXTURES = Path(__file__).resolve().parent / "fixtures/fleet-archive-maintenance"


def word(value):
    return struct.pack("<I", value)


def number(value):
    return struct.pack("<Q", value)


def blob(data):
    return word(len(data)) + data


def record(group, field, policy, value):
    return struct.pack("<QH", group << 32 | field, len(policy)) + policy + blob(value)


def credential(role):
    return json.dumps(dict(AccessKeyId=role, SecretAccessKey=KEYS[role].decode(), Token="",
                           Expiration="never")).encode()


def serving_rights(group, name, who, port):
    policy = f"Resolve 127.0.0.1;Connect 127.0.0.1/32 {port}-{port}".encode()
    return (record(group, 5, b"net", policy)
            + record(group, 7, b"kdf", b"sealed:fleet_archive_" + name)
            + record(group, 9, b"kdf", credential(who)))


class ManagedArchive(SeatHandler):
    def multipart_allowed(self, key):
        return self.role in ("write", "expiry") and key.startswith("fleet/archive/")

    def answer(self, code, data=b"", etag=None, span=None):
        target = urlsplit(self.path)
        if (self.role == "write" and code == 200 and self.command == "PUT"
                and target.path.endswith("/archive-head")):
            self.server.serving_heads.append((target.path, self.headers.get("If-Match"), etag))
        if self.role == "expiry" and code == 200:
            if self.command == "PUT" and target.path.endswith("/archive-head"):
                self.server.applied.append((target.path, self.headers.get("If-Match"), etag))
            if self.command == "GET" and "list-type" in parse_qs(target.query):
                for prefix in parse_qs(target.query).get("prefix", []):
                    self.server.scanned.append((prefix, len(self.server.applied)))
        super().answer(code, data, etag, span)


def build_fixtures(compiler, runtime, work):
    # These two entries need module-private access. Compile them into temporary
    # copies of the same Runner and controller modules used by the installed helpers.
    sys.path.insert(0, str(Path("tools/toolchain-dist").resolve()))
    from toolchain_programs import stage_helper
    from hcfg import product

    members = product(Path("tools/toolchain-dist/product.hcfg"))["helpers"]["fleet_archive_expiry"]["source_workspace"]
    fleet, _, libraries = stage_helper(compiler, Path("core/programs"), work, "fleet", members, None)
    outputs = []
    for package, fixture, module, entry, grants in [
        ("runner", "enroll", "runner", "runner@1/runner/maintenance_fixture",
         ["--dir", "/proc/self/cwd/source", "--dir", "/proc/self/cwd/scratch", "--grant", "Stderr",
          "--grant", "Telemetry", "--grant", "Net=Connect 127.0.0.1/32 1-65535"]),
        ("fleet", "inventory", "fleet_control", "hirsel.ai/fleet@1/fleet_control/archive_seed_fixture",
         ["--dir", "/proc/self/cwd", "--grant", "Stdin"]),
    ]:
        source = fleet.parent / package
        shutil.copyfile(FIXTURES / f"{fixture}.hirsel", source / f"{fixture}.hirsel")
        manifest = source / "hirsel.hcfg"
        manifest.write_text(manifest.read_text().replace("sources: [", f'sources: [\n        ("{fixture}.hirsel", "{module}"),', 1))
        output = work / fixture
        subprocess.run([compiler, "build", source, "--entry", entry, *libraries, *grants,
                        "--grant", "Clock", "--grant", "Random", "--grant", "Tasks",
                        *(["--runtime", runtime] if runtime else []),
                        "--set", "build.root_limit=1073741824", "-o", output], check=True)
        outputs.append(output)
    return outputs


def offer(control, replies, command):
    control.sendall(blob(command))
    return read_reply(replies)


def read_reply(replies):
    header = replies.read(4)
    assert len(header) == 4, "Runner closed the private stream before replying"
    size = struct.unpack("<I", header)[0]
    assert 4 <= size <= 16 * 1024 * 1024, size
    frame = replies.read(size)
    assert len(frame) == size, (size, frame)
    return frame


def signed_policy(state, scratch, decision):
    message = scratch / "message"
    message.write_bytes(b"hirsel fleet archive policy decision v1\0" + decision)
    signature = openssl("pkeyutl", "-sign", "-rawin", "-keyform", "DER", "-inkey",
                        state / "identity/assign.der", "-in", message)
    return decision + blob(signature)


def install_policy(objects, state, scratch, place, control, replies, binding, wrong_binding, policy):
    opened = read_reply(replies)
    assert opened[:4] == word(0), opened
    actual = opened[12:28]
    receipt_start = len(opened) - len(binding) - 36
    assert opened[receipt_start:-16] == word(1) + binding + actual, opened

    request = blob(bytes([place]) * 16)
    cut = number(time.time_ns() // 1_000_000)
    decision = request + binding + actual + policy + cut
    proof = signed_policy(state, scratch, decision)
    refused = word(22) + word(1) + blob(b"Archive policy does not match the open Store")
    ordinary = word(2) + blob(b"Store acceptance required")
    before = len(objects.serving_heads)
    assert offer(control, replies, word(8)) == ordinary
    assert offer(control, replies, word(14) + blob(word(2))) == ordinary
    wrong_store = bytes([actual[0] ^ 1]) + actual[1:]
    for different in (wrong_binding + actual, binding + wrong_store):
        wrong = signed_policy(state, scratch, request + different + policy + cut)
        assert offer(control, replies, word(15) + wrong) == refused
    forged = proof[:-1] + bytes([proof[-1] ^ 1])
    assert offer(control, replies, word(15) + forged) == word(22) + word(1) + blob(b"Foreign")
    assert len(objects.serving_heads) == before
    assert offer(control, replies, word(8)) == ordinary

    command = word(15) + proof
    # Discard the first result before the issuer observes it, then repeat the exact request.
    dropped = offer(control, replies, command)
    retry = offer(control, replies, command)
    prefix = word(22) + word(0) + decision
    assert retry == dropped and retry.startswith(prefix), (dropped, retry)
    (_, prior, etag), = objects.serving_heads[before:]
    assert prior and prior != etag and retry[len(prefix) + 8:] == blob(etag.encode()), retry
    assert offer(control, replies, word(8)) == ordinary
    control.sendall(blob(word(4)))
    snapshot = offer(control, replies, word(8))
    assert snapshot[:4] == word(15) and len(snapshot) > 8, snapshot
    assert offer(control, replies, command) == word(22) + word(1) + blob(b"Store already accepted")
    assert offer(control, replies, word(12)) == word(21)
    return proof


def enroll(executable, objects, state, place, signer):
    home = state / f"place-{place}"
    scratch = home / "scratch"
    scratch.mkdir(parents=True)
    (home / "source").mkdir()
    sink = b"".join(blob(field.encode()) for field in
                    (f"http://127.0.0.1:{objects.server_port}", "us-east-1", "drill", f"fleet/archive/{place}/"))
    lineage = number(place) + blob(signer) + number(place)
    target = sink + word(0)
    binding = lineage + number(1) + target
    wrong_binding = lineage + number(2) + target
    policy = number(1) + word(1) + word(2)
    handle = blob(bytes([17]) * 32) + number(1)
    opening = binding + policy + handle * 2 + number(5000)
    records = (record(10, 0, b"codec", opening) + serving_rights(8, b"read", "reader", objects.server_port)
               + serving_rights(7, b"write", "write", objects.server_port))
    read, write = os.pipe()
    try:
        with os.fdopen(write, "wb") as stream:
            stream.write(b"\x01" + records)
        env = dict(os.environ, HIRSEL_SECRET_RIGHTS=f"{os.getpid()}:{read}")
        with socket.create_server(("127.0.0.1", 0)) as listener:
            port = str(listener.getsockname()[1])
            listener.settimeout(30)
            with process([executable, port], env, cwd=home, pass_fds=(read,)) as serving:
                with listener.accept()[0], listener.accept()[0] as control:
                    control.settimeout(30)
                    with control.makefile("rb") as replies:
                        proof = install_policy(objects, state, scratch, place, control, replies,
                                               binding, wrong_binding, policy)
                assert serving.wait(timeout=30) == 0
                return proof
    finally:
        os.close(read)


def check(hirsel, fixtures, state):
    (state / "store").mkdir(mode=0o700)
    link_identity(state / "identity", "controller")
    fleet = bytes.fromhex(assignment_key(state / "identity"))
    empty = state / "objects.json"
    empty.write_text("{}")
    KEYS["write"] = b"writer-fixture-test"
    with ArchiveServer(empty) as objects:
        objects.RequestHandlerClass = ManagedArchive
        objects.uploads, objects.controller_reads, objects.writer_responses, objects.conditions = {}, [], [], []
        objects.applied, objects.scanned, objects.serving_heads = [], [], []
        proofs = [enroll(fixtures[0], objects, state, place, fleet) for place in (1, 2)]
        env = dict(os.environ, XDG_CONFIG_HOME=str(state / "cfg"))

        def secret(*args, data=None):
            return subprocess.check_output([hirsel, "secret", *args], input=data, env=env)

        recovery = secret("recovery-public", data=os.urandom(32)).decode().strip()
        info = secret("init", "--state", state, "--recovery-recipient", recovery)
        recipient = dict(pair.split("=") for pair in info.decode().split())["recipient"]
        secret("set", "fleet_archive_expire", "--state", state, data=credential("expiry"))
        handle = blob(bytes.fromhex(recipient)) + number(1)
        rows = [number(place) + handle + number(5000) + proof for place, proof in enumerate(proofs, 1)]
        subprocess.run([fixtures[1]], cwd=state, input=word(len(rows)) + b"".join(rows), check=True)
        (state / "place-2/source").rename(state / "removed-directory")
        with process([hirsel, "fleet", "control", "--state", state, "--listen", address()], env, state / "fleet.sock") as controller:
            for place in (1, 2):
                namespace = f"fleet/archive/{place}/"
                def collected():
                    assert controller.poll() is None, controller.returncode
                    return any(prefix.startswith(namespace)
                               and sum(path.startswith("/drill/" + namespace) for path, _, _ in objects.applied[:count]) == 2
                               for prefix, count in objects.scanned)

                until(f"the expiry role never listed {namespace} after Store floor readback", collected)
                clock, floor = [row for row in objects.applied if row[0].startswith("/drill/" + namespace)]
                assert clock[0] == floor[0] and clock[1] and clock[2] == floor[1] and floor[2] != floor[1]
        assert not objects.denied, objects.denied
    print("Periodic active and retired expiry each installed Fleet time, applied the exact floor and scanned the retained lineage.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path)
    parser.add_argument("--runtime", type=Path)
    args = parser.parse_args()
    hirsel = (Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel").resolve()
    with tempfile.TemporaryDirectory(prefix="fleet-archive-", dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT")) as tmp:
        home = Path(tmp)
        fixtures = build_fixtures((args.compiler or hirsel).resolve(), args.runtime, home)
        check(hirsel, fixtures, home)
