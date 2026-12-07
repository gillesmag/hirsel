"""FLT-4 deploy delivery across processes, through the host's own link helper (FLT-10 slice 3).

bug: Fleet placement records a Place on the controller and no host ever starts it,
because nothing carries the signed Assignment from the controller process to the host process;
or the link needs an operator command beside the host, dies with the host's incarnation and
must be joined again by hand, or a link fault raises the node's incarnation.
oracle: fleet.md FLT-4 "Deploy delivery", FLT-10 "The link endpoint is a helper the host
starts" and RUNNER-SPEC §14.12.2. A registered group that idled out has no serving process.
The host is started with `host.fleet.listen` and no operator command runs beside it. Once it is
enrolled and the controller is told to deploy the group to it, the host starts a new serving
process for it, reports the group `Serving` where it reported it stopped, and its own ledger
(`hirsel host show`) names the group at the order's incarnation and generation. Killing the
link helper leaves the node's incarnation as it was and the host starts the helper again.
After the host process restarts, no order is taken at the earlier incarnation and a deploy of a
second group is taken at the new one with no operator action. The host and the controller share
no state directory: the orders travel only on the Fleet link.
"""
from contextlib import ExitStack, contextmanager, nullcontext
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time
from urllib.parse import parse_qsl, unquote, urlsplit
from urllib.request import urlopen
from uuid import uuid4
from xml.etree import ElementTree as xml

sys.path.insert(0, str(Path("core/tools").resolve()))
from scratch_xdg import scratch_xdg
from operator_fixture import deploy_fixture, group_dir, listening, pin_host, release_artifact, submit_fixture
from store_object_server import ObjectHandler, ObjectServer, KEYS, etag
from tools.tests._support.harness import free_address as address, run_openssl as openssl


def link_identity(directory, name):
    """A P-256 link identity as FLT-4 reads it, and the SPKI pin the roster holds for it."""
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    key, cert = directory / "key.pem", directory / "cert.der"
    openssl("req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-keyout", key,
            "-outform", "DER", "-out", cert, "-days", "1", "-subj", "/CN=" + name)
    openssl("pkcs8", "-topk8", "-nocrypt", "-in", key, "-outform", "DER", "-out", directory / "key.der")
    key.unlink()
    public = openssl("x509", "-inform", "DER", "-in", cert, "-noout", "-pubkey")
    return hashlib.sha256(openssl("pkey", "-pubin", "-outform", "DER", data=public)).hexdigest()


def assignment_key(directory):
    """The Fleet's Ed25519 assignment key and its 32 raw public bytes."""
    openssl("genpkey", "-algorithm", "ed25519", "-outform", "DER", "-out", directory / "assign.der")
    public = openssl("pkey", "-inform", "DER", "-in", directory / "assign.der", "-pubout", "-outform", "DER")[-32:]
    (directory / "assign.pub").write_bytes(public)
    return public.hex()


@contextmanager
def process(command, env, ready=None, **kwargs):
    child = subprocess.Popen(command, env=env, **kwargs)
    try:
        start = time.monotonic()
        while ready is not None and not listening(ready):
            assert child.poll() is None and time.monotonic() - start < 60, command
            time.sleep(.05)
        yield child
    finally:
        if child.poll() is None:
            child.terminate()
        child.wait(timeout=15)


def serving(host):
    """The pids under the host process that serve a group."""
    found, queue = [], [str(host.pid)]
    while queue:
        pid = queue.pop()
        try:
            queue.extend(Path(f"/proc/{pid}/task/{pid}/children").read_text().split())
            if b"--hirsel-wake" in Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0"):
                found.append(pid)
        except FileNotFoundError:
            pass
    return found


def descendants(root):
    """(pid, argv) of every process under `root`."""
    found, queue = [], [str(root)]
    while queue:
        pid = queue.pop()
        try:
            children = Path(f"/proc/{pid}/task/{pid}/children").read_text().split()
            argv = Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")
        except FileNotFoundError:
            continue
        queue.extend(children)
        if pid != str(root):
            found.append((int(pid), [a.decode(errors="replace") for a in argv]))
    return found


def link_helpers(host):
    """{pid: incarnation} of the host's link helpers: `fleet_link LISTEN NODE INCARNATION ROW BATCH`."""
    return {pid: argv[3] for pid, argv in descendants(host.pid) if argv[0].endswith("/fleet_link")}


def platform_host(host):
    """The pid of the launcher's platform host child: `platform_main ctl ...`."""
    hosts = [pid for pid, argv in descendants(host.pid) if argv[1:2] == ["ctl"]]
    assert len(hosts) == 1, hosts
    return hosts[0]


def local_store(directory):
    """The local Store files in a group's directory: what is left besides the child's own
    proof directory and XDG bases. A seated group keeps its Store in its Bucket."""
    if not directory.is_dir():
        return []
    return sorted(p.name for p in directory.iterdir() if p.name not in ("proof", ".xdg"))


def until(what, check, limit=60):
    deadline = time.monotonic() + limit
    while not (found := check()):
        assert time.monotonic() < deadline, what
        time.sleep(.02)
    return found


def field(body):
    return struct.pack("<I", len(body)) + body


def exchange(path, body):
    with socket.socket(socket.AF_UNIX) as peer:
        peer.settimeout(10)
        peer.connect(str(path))
        peer.sendall(field(body))
        with peer.makefile("rb") as stream:
            size, = struct.unpack("<I", stream.read(4))
            reply = stream.read(size)
            assert len(reply) == size
            return reply


@contextmanager
def controlling_host(hirsel, state, env):
    command = [hirsel, "dev", "launcher", "--control", state / "launcher.sock", "--state", state,
               "--operator-listen", state / "operator.sock", "--set", "host.max_places=1"]
    with process(command, env, state / "operator.sock"):
        identity = pin_host(state, state / "context.hcfg")
        yield struct.pack("<QQ", int(identity[:16], 16), int(identity[16:], 16))


def staging_catalog(hirsel, state, env, settings=()):
    return process([hirsel, "dev", "launcher", "--state", state, "--control", state / "launcher.sock",
                    "--operator-listen", state / "operator.sock", *settings], env, state / "operator.sock")


def redeem_host(hirsel, worker, control, listen, env, bucket=False, settings=(), recipient=None):
    invite = subprocess.check_output([hirsel, "fleet", "invite", "--state", control, "--json"],
                                     text=True, env=env)
    token = json.loads(invite)["result"]["token"]
    assert token.startswith("hj1_")
    helper = hirsel.parent / "libexec/hirsel/fleet_redeem"
    args = [helper, listen]
    if bucket:
        recovery = subprocess.check_output([hirsel, "secret", "recovery-public"], input=os.urandom(32), env=env)
        info = subprocess.check_output([hirsel, "secret", "init", "--state", worker,
                                        "--recovery-recipient", recovery.decode().strip()], text=True, env=env)
        recipient = dict(word.split("=") for word in info.split())["recipient"]
    if recipient is not None:
        args.append(recipient)
    with staging_catalog(hirsel, worker, env, settings) if recipient is not None else nullcontext():
        reply = subprocess.check_output(args, input=token.encode(), cwd=worker, env=env)
    request_size, = struct.unpack_from("<I", reply)
    signed = reply[4:4 + request_size]
    delivery = reply[4 + request_size:]
    if bucket:
        assert len(delivery) > 1152, "the session credential must exercise multi-packet delivery"
        assert KEYS["expiry"] not in reply
        envelope = delivery[32:]
        subprocess.run([hirsel, "secret", "set", "fleet_bucket", "--encrypted", "--state", worker],
                       env=env, input=envelope, check=True, capture_output=True)
    else:
        assert not delivery
    return signed


def enroll_host(worker, receipt):
    answer = exchange(worker / "operator.sock", receipt)
    assert answer[:4] == struct.pack("<I", 16), "Fleet enrollment failed"


def place_host(control, catalog, group, place, expected="taken", *, target=2):
    """Read the recorded host delivery after the controlling catalog accepts placement."""
    operator = control / "operator.sock"
    def request():
        request_id = uuid4().bytes
        # The Catalog replaces this empty horizon scope with the group's own scope.
        body = (struct.pack("<I", 32) + field(request_id) + field(group.encode())
                + struct.pack("<QIIQ?", place, 1, 1, target, False) + field(b""))
        pinned = struct.pack("<I", 11) + catalog + field(body)
        for unauthorized in (body, pinned):
            denied = exchange(control / "fleet-link.sock", unauthorized)
            assert denied.startswith(struct.pack("<II", 4, 1)), denied.hex()
        answer = exchange(operator, pinned)
        prefix = struct.pack("<I", 23) + field(request_id)
        assert answer.startswith(prefix), answer.hex()
        result = answer[len(prefix):]
        if result.startswith(struct.pack("<I", 1)):
            reason = result[8:]
            assert reason in [field(v) for v in (b"TargetUnhealthy", b"TargetNotServing", b"TargetFull")], result
            return None
        assert exchange(operator, pinned) == answer
        kind, node, incarnation = struct.unpack("<IQQ", result)
        assert kind == 0 and node == target
        return node, incarnation
    node, incarnation = until("the controller could not place the group", request)

    def delivered():
        reply = io.BytesIO(exchange(control / "fleet.sock", struct.pack("<IQ", 4, place)))
        def number(fmt):
            return struct.unpack(fmt, reply.read(struct.calcsize(fmt)))[0]
        def word():
            return reply.read(number("<I")).decode()
        assert number("<I") == 10  # DeployRecorded(Order, Option[Outcome])
        order = dict(group=word(), place=number("<Q"), host=number("<Q"),
                     incarnation=number("<Q"), generation=number("<Q"))
        assert (order["group"], order["place"], order["host"], order["incarnation"]) == (
            group, place, node, incarnation), order
        scope_len = number("<I")
        assert scope_len and len(reply.read(scope_len)) == scope_len, 'no signed horizon scope'
        if number("<I") == 0:
            return None
        if number("<I") == 0:
            assert expected == "taken", order
        else:
            assert expected == "refused", order
            order["refusal"] = word()
        assert not reply.read()
        return order
    return until("the host did not answer the signed order", delivered)


CODE_STORE_DIRS = {
    "groups": "group",
    "bodies": "body",
    "annexes": "annex",
    "archives": "archive",
    "values": "value",
}


def verify_code_closure(objects_map, code_dir, recipe, prefix="fleet/code/"):
    """Walk `code_dir` directly (without decoding the recipe) and assert every emitted
    closure object and the recipe itself exist under `prefix` with matching bytes."""
    code_dir = Path(code_dir)
    count = 0
    for subdir, kind in CODE_STORE_DIRS.items():
        folder = code_dir / subdir
        if not folder.is_dir():
            continue
        for entry in sorted(folder.iterdir()):
            if entry.name.startswith(".") or not entry.is_file():
                continue
            key = f"{prefix}objects/{kind}/{entry.name}"
            assert key in objects_map, f"code closure missing {key}"
            assert objects_map[key] == entry.read_bytes(), f"code closure bytes mismatch for {key}"
            count += 1
    recipe_path = code_dir / "recipes" / recipe
    assert recipe_path.is_file(), f"missing emitted recipe file {recipe_path}"
    recipe_key = f"{prefix}objects/recipe/{recipe}"
    assert recipe_key in objects_map, f"code closure missing recipe {recipe_key}"
    assert objects_map[recipe_key] == recipe_path.read_bytes(), f"recipe bytes mismatch for {recipe_key}"
    assert count > 0, f"expected at least one closure object under {code_dir}"


class SeatHandler(ObjectHandler):
    def code_denied(self, key):
        if not key.startswith("fleet/code/"):
            return False
        if self.command == "DELETE":
            return True
        return self.command in ("PUT", "POST") and getattr(self.server, "deny_code_put", False)

    def answer(self, code, data=b"", etag=None, span=None):
        if code == 200 and self.command in ("GET", "HEAD") and etag is not None:
            if self.headers.get("If-None-Match") == etag:
                code, data = 304, b""
            elif self.headers.get("If-Match") not in (None, "*", etag):
                code, data = 412, b""
        if self.role == "expiry":
            self.server.writer_responses.append((self.command, self.path, code, len(data),
                                                 self.headers.get("Range"), span))
        super().answer(code, data, etag, span)
        if code in (200, 206) and self.role == "reader":
            self.server.controller_reads.append(self.path)

    def do_PUT(self):
        self.server.conditions.append((self.path, self.headers.get("If-None-Match"),
                                       self.headers.get("If-Match")))
        if "uploadId" in self.multipart_query():
            return self.multipart()
        key = unquote(urlsplit(self.path).path.removeprefix("/drill/"))
        if self.code_denied(key):
            body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
            self.role = self.principal(body)
            self.server.denied.append((self.role, self.command, key, self.headers.get("Range")))
            return self.answer(403)
        super().do_PUT()

    def do_DELETE(self):
        if "uploadId" in self.multipart_query():
            return self.multipart()
        key = unquote(urlsplit(self.path).path.removeprefix("/drill/"))
        if self.code_denied(key):
            body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
            self.role = self.principal(body)
            self.server.denied.append((self.role, self.command, key, self.headers.get("Range")))
            return self.answer(403)
        super().do_DELETE()

    def multipart_query(self):
        return dict(parse_qsl(urlsplit(self.path).query, keep_blank_values=True))

    def multipart_allowed(self, key):
        if self.code_denied(key):
            return False
        return self.role == "expiry" and key.startswith(("fleet/place/", "fleet/code/"))

    def multipart(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.role = self.principal(body)
        key = unquote(urlsplit(self.path).path.removeprefix("/drill/"))
        request = (self.role, self.command, key, self.headers.get("Range"))
        if not self.multipart_allowed(key):
            self.server.denied.append(request)
            return self.answer(403)
        self.server.requests.append(request)
        query = self.multipart_query()
        uploads = self.server.uploads
        if self.command == "POST" and query == {"uploads": ""}:
            upload_id = uuid4().hex
            uploads[key, upload_id] = {}
            result = xml.Element("InitiateMultipartUploadResult")
            xml.SubElement(result, "Key").text = key
            xml.SubElement(result, "UploadId").text = upload_id
            return self.answer(200, xml.tostring(result))
        target = (key, query.get("uploadId"))
        parts = uploads.get(target)
        if parts is None:
            return self.answer(404)
        if self.command == "DELETE":
            del uploads[target]
            return self.answer(204)
        if self.command == "PUT":
            try:
                number = int(query.get("partNumber", ""))
            except ValueError:
                return self.answer(400)
            if not 1 <= number <= 10_000:
                return self.answer(400)
            parts[number] = body
            return self.answer(200, etag=etag(body))

        try:
            complete = xml.fromstring(body)
            selected = [(int(part.findtext("PartNumber", "")), part.findtext("ETag"))
                        for part in complete]
        except (ValueError, xml.ParseError):
            return self.answer(400)
        if complete.tag != "CompleteMultipartUpload" or any(part.tag != "Part" for part in complete):
            return self.answer(400)
        numbers = [number for number, _ in selected]
        if not numbers or numbers != sorted(set(numbers)):
            return self.answer(400)
        if any(number not in parts or etag(parts[number]) != tag for number, tag in selected):
            return self.answer(400)
        if self.headers.get("If-None-Match") == "*" and key in self.server.objects:
            return self.answer(412)
        data = b"".join(parts[number] for number in numbers)
        self.server.objects[key] = data
        del uploads[target]
        result = xml.Element("CompleteMultipartUploadResult")
        xml.SubElement(result, "Key").text = key
        xml.SubElement(result, "ETag").text = etag(data)
        return self.answer(200, xml.tostring(result))

    do_POST = multipart


def seal_writer(hirsel, state, env):
    def secret(*args, data=None, check=True):
        return subprocess.run([hirsel, "secret", *args], input=data, capture_output=True,
                              env=env, check=check)

    recovery = secret("recovery-public", data=os.urandom(32)).stdout.decode().strip()
    secret("init", "--state", state, "--recovery-recipient", recovery)
    # An envelope addressed to a different recipient must never become launchable.
    credential = json.dumps(dict(AccessKeyId="expiry", SecretAccessKey=KEYS["expiry"].decode(),
                                 Token="session" * 250, Expiration="2099-01-01T00:00:00Z")).encode()
    foreign = secret("encrypt", "fleet_bucket", "--recipient", recovery, "--generation", "1",
                     data=credential).stdout
    refused = secret("set", "fleet_bucket", "--state", state, "--encrypted", data=foreign, check=False)
    assert refused.returncode and b"HostSealRefused" in refused.stderr
    assert not (state / "sealed/values/fleet_bucket").exists()
    secret("set", "fleet_bucket", "--state", state, data=credential)
    assert KEYS["expiry"] not in (state / "sealed/values/fleet_bucket").read_bytes()
    return credential


def refuse_legacy_seat(hirsel, work):
    state = work / "refused-host"
    for setting in ("host.bucket.access=expiry", "host.bucket.key=file:unused"):
        result = subprocess.run([hirsel, "dev", "launcher", "--state", state,
                                 "--control", state / "launcher.sock", "--set", setting],
                                capture_output=True, text=True)
        key = setting.split("=")[0]
        assert result.returncode and f"unknown setting for this command: {key}" in result.stderr, result.stderr
        assert not state.exists()


def fleet_host_seat_opens_under_claim(hirsel, work, recipe, code):
    refuse_legacy_seat(hirsel, work)
    fixture = work / "objects.json"
    fixture.write_text("{}")
    with ObjectServer(fixture) as objects:
        objects.RequestHandlerClass = SeatHandler
        objects.conditions = []
        objects.controller_reads = []
        objects.writer_responses = []
        objects.uploads = {}
        drill(hirsel, work, recipe, code, objects)
    without = work / "without"
    without.mkdir()
    with ObjectServer(fixture) as objects:
        drill(hirsel, without, recipe, code, objects, credentials=False)
    retrofit = work / "retrofit"
    retrofit.mkdir()
    with ObjectServer(fixture) as objects:
        objects.RequestHandlerClass = SeatHandler
        objects.conditions = []
        objects.controller_reads = []
        objects.writer_responses = []
        objects.uploads = {}
        drill(hirsel, retrofit, recipe, code, objects, retrofit=True)
    (work / "proof").mkdir()
    standalone = work / "standalone"
    subprocess.run([hirsel, "build", "--recipe", recipe, "--code-store", code, "-o", standalone],
                   cwd=work, check=True)
    ended = subprocess.run([standalone], cwd=work, text=True, capture_output=True)
    assert ended.returncode == 1 and "NoSeat" in ended.stderr, (ended.returncode, ended.stderr)
    print("fleet_host_seat_opens_under_claim")


def drill(hirsel, work, recipe, code, objects=None, credentials=True, retrofit=False):
    state, control = work / "host", work / "controlling"
    state.mkdir(mode=0o700)
    control.mkdir(mode=0o700)
    (control / "identity").mkdir(mode=0o700, parents=True)
    pin = work / "context.hcfg"
    env = dict(os.environ, **scratch_xdg(work / "operator-cache", work / "operator"), XDG_CONFIG_HOME=str(work / "config"), TMPDIR=str(work))

    def run(*args, code=0):
        p = subprocess.run([hirsel, *args], env=env, text=True, capture_output=True)
        assert p.returncode == code, (args, p.returncode, p.stdout, p.stderr)
        return json.loads(p.stdout) if "--json" in args else p.stdout

    link_identity(control / "identity", "controller")
    fleet_key = assignment_key(control / "identity")
    link_identity(state / "fleet", "host")
    control_addr, host_addr, group_addr, api_addr = address(), address(), address(), address()
    launcher = [hirsel, "dev", "launcher", "--control", state / "launcher.sock", "--state", state, "--operator-listen", state / "operator.sock", "--set", "host.max_places=4",
                "--set", "host.idle_ms=2000", "--set", f"host.fleet.listen={host_addr}"]
    control_env = env.copy()
    if objects is not None:
        reader_key = control / "identity" / "bucket.key"
        reader_key.write_bytes(KEYS["reader"])
        reader_key.chmod(0o600)
        worker_material = seal_writer(hirsel, control, env)
        if credentials and not retrofit:
            launcher.extend(["--set", "host.bucket.cred=sealed:fleet_bucket"])
        control_env.update(HIRSEL_FLEET_BUCKET_ENDPOINT=f"http://127.0.0.1:{objects.server_port}",
                           HIRSEL_FLEET_BUCKET_REGION="us-east-1", HIRSEL_FLEET_BUCKET_NAME="drill",
                           HIRSEL_FLEET_BUCKET_PREFIX="fleet/", HIRSEL_FLEET_BUCKET_ACCESS="reader")
    with ExitStack() as stack:
        catalog = stack.enter_context(controlling_host(hirsel, control, env))
        controllers = stack.enter_context(ExitStack())
        controller = [hirsel, "fleet", "control", "--state", control, "--listen", control_addr]
        controllers.enter_context(process(controller, env if retrofit else control_env, control / "fleet.sock"))
        recipient = None
        if retrofit:
            recovery = subprocess.check_output([hirsel, "secret", "recovery-public"], input=os.urandom(32), env=env)
            status = run("secret", "init", "--state", state, "--recovery-recipient", recovery.decode().strip())
            recipient = dict(word.split("=") for word in status.split())["recipient"]
        receipt = None
        if objects is not None:
            receipt = redeem_host(hirsel, state, control, host_addr, env, bucket=not retrofit,
                                  settings=("--set", "host.max_places=4", "--set", "host.idle_ms=2000"),
                                  recipient=recipient)
        host = stack.enter_context(process(launcher, env, state / "operator.sock"))
        pin_host(state, pin)

        def enroll():
            enroll_host(state, receipt if receipt is not None else redeem_host(hirsel, state, control, host_addr, env))
            enrolled = run("host", "show", "--context", pin, "--json")
            assert enrolled["result"]["node"] == "2" and enrolled["result"]["fleet_key"] == fleet_key, enrolled
            assert (enrolled["result"]["bucket"] is None) == (objects is None or retrofit), enrolled
            assert enrolled["result"]["assignments"] == [], enrolled
            return enrolled["result"]["incarnation"]

        def group_states(web, api):
            rows = {name: run("status", "--group", name, "--context", pin, "--json")["result"]
                    for name in ("web", "api")}
            if rows["web"]["health"] == web and rows["api"]["health"] == api:
                return rows

        def register(name, listen, words=(), exit=0):
            registration = work / f"manifest-{name}"
            binding = deploy_fixture(registration, name, listen)
            if objects is not None:
                (group_dir(state, name) / "proof").mkdir(parents=True, exist_ok=True)
                binding.extend(["--set", f"deploy.arguments={json.dumps(words)}"])
            return submit_fixture([str(hirsel), "deploy", "--recipe", recipe, "--code-store", str(code),
                                   "--context", str(pin), *binding, "--wait",
                                   "--json"], env=env, exit=exit)

        if objects is not None:
            incarnation = enroll()
            if retrofit:
                def serving_worker():
                    status = run("fleet", "status", "--state", control, "--json")["result"]
                    return any(n["node"] == 2 and n["state"] == "serving" for n in status["nodes"])

                until("pre-Bucket worker did not join the roster", serving_worker)
                helper = hirsel.parent / "libexec/hirsel/fleet_ask"
                keys = json.loads(subprocess.check_output([helper, "bucket-recipients", "json"], cwd=control, env=env))
                assert keys == [dict(node=2, recipient=recipient)], keys
                controllers.close()
                path = control / "identity/bucket-workers"
                path.mkdir(mode=0o700)
                encrypted = subprocess.check_output([hirsel, "secret", "encrypt", "fleet_bucket",
                    "--recipient", recipient, "--generation", "1"], input=worker_material, env=env)
                assert len(encrypted) > 1024 and KEYS["expiry"] not in encrypted
                (path / f"2-{recipient}").write_bytes(encrypted)
                controllers.enter_context(process(controller, control_env, control / "fleet.sock"))

                def pinned_bucket():
                    node = run("host", "show", "--context", pin, "--json")["result"]
                    assert node["node"] == "2" and node["incarnation"] == incarnation
                    return node["bucket"]

                assert until("existing Catalog did not pin the signed Bucket", pinned_bucket)
                assert (state / "sealed/values/fleet_bucket").read_bytes() == encrypted.rstrip(b"\n")
            if not credentials:
                refused = register("web", group_addr, [f"127.0.0.1:{objects.server_port}"], exit=1)
                assert refused["outcome"]["kind"] == "Failed", refused
                assert refused["result"]["class"] == "store" and "NoCredentials" in refused["result"]["detail"], refused
                assert run("host", "show", "--context", pin, "--json")["result"]["assignments"] == []
                assert not objects.objects
                assert all(role != "expiry" for role, *_ in objects.requests)
                return
            register("web", group_addr, [f"127.0.0.1:{objects.server_port}"])
            row = run("status", "--group", "web", "--context", pin, "--json")["result"]
            assert row["activation"] == "0" and row["store_id"] is None, row
            assert row["health"] in ("Cold", "Installed") and row["generation"] == "0", row
            assert not serving(host) and not any(k.startswith("fleet/place/") for k in objects.objects)
            verify_code_closure(objects.objects, code, recipe)
            assert not local_store(group_dir(state, "web"))
        else:
            register("web", group_addr)
            register("api", api_addr)
            def ready_groups():
                for endpoint in (group_addr, api_addr):
                    with urlopen(f"http://{endpoint}/hirsel/status", timeout=30) as reply:
                        assert json.load(reply)["phase"] == "ready", endpoint
                return group_states("Serving", "Serving")

            first = until("the registered groups never served", ready_groups)
            cold = until("the groups did not idle out", lambda: group_states("Cold", "Cold"), 120)
            assert not link_helpers(host), "an unenrolled host started its link helper"
            incarnation = enroll()
        # No operator command runs beside the host: enrolling it starts the link helper.
        helper = until("the enrolled host never started its link helper", lambda: link_helpers(host))
        assert list(helper.values()) == [incarnation], (helper, incarnation)

        def deploy(group, place, holder, outcome="taken"):
            assert holder.poll() is None
            return place_host(control, catalog, group, place, outcome)

        if objects is not None:
            place = 173
            assert not serving(host) and not any(k.startswith("fleet/place/") for k in objects.objects)
            order = deploy("web", place, host)
            assert (order["place"], order["group"], order["host"]) == (place, "web", 2), order
            assert str(order["incarnation"]) == incarnation, order
            key = "fleet/place/173/head"
            head = "/drill/" + key

            def seated_status():
                row = run("status", "--group", "web", "--context", pin, "--json")["result"]
                refusal = group_dir(state, "web") / "proof" / "refusal"
                assert not refusal.is_file(), refusal.read_text() if refusal.is_file() else row
                return row if row["health"] == "Serving" else None

            try:
                seated = until("the seated group never served", seated_status)
            except AssertionError as error:
                refusal = group_dir(state, "web") / "proof" / "refusal"
                detail = refusal.read_text() if refusal.is_file() else None
                row = run("status", "--group", "web", "--context", pin, "--json")["result"]
                raise AssertionError((row, detail, objects.writer_responses[-16:], objects.denied[-8:])) from error
            assert seated["activation"] == "1" and seated["store_id"] is not None, seated
            place_keys = [k for k in objects.objects if k.startswith("fleet/place/")]
            assert key in objects.objects and all(k.startswith("fleet/place/173/") for k in place_keys)
            assert next(row for row in objects.conditions if row[0] == head) == (head, "*", None), objects.conditions
            assert not objects.denied, objects.denied
            until("the controller never read the new head", lambda: head in objects.controller_reads)
            assert not local_store(group_dir(state, "web"))
            until("the seated group did not idle", lambda: run("status", "--group", "web", "--context",
                  pin, "--json")["result"]["health"] in ("Cold", "Installed"), 120)
            before = len(objects.conditions)
            with socket.create_connection(("127.0.0.1", int(group_addr.rsplit(":", 1)[1]))):
                until("the Store never reopened under Continue", lambda: any(
                    path == head and not absent and match for path, absent, match in objects.conditions[before:]))
            register("api", api_addr, ["wrong-backing"])
            deploy("api", 827, host)
            refusal = group_dir(state, "api") / "proof" / "refusal"
            until("the child did not report Seated", refusal.is_file)
            assert refusal.read_text().strip() == "place: Seated"
            assert not any(key.startswith("fleet/place/827/") for key in objects.objects)
            return

        order = deploy("web", 1, host)
        assert (order["place"], order["group"], order["host"]) == (1, "web", 2), order
        assert str(order["incarnation"]) == incarnation, (order, incarnation)
        # The host answers once the assignment row is durable; the launch follows it.
        after = until("the assigned group never served", lambda: group_states("Serving", "Cold"))
        assert int(after["web"]["generation"]) > int(first["web"]["generation"]), (first, after)
        assert after["api"]["generation"] == cold["api"]["generation"], (cold, after)
        ledger = run("host", "show", "--context", pin, "--json")["result"]
        assert ledger["assignments"] == [dict(group="web", incarnation=incarnation,
                                              generation=str(order["generation"]), current=True)], ledger

        # A helper crash changes no host state: the host starts it again, as the same incarnation.
        (killed,) = helper
        os.kill(killed, signal.SIGKILL)
        again = until("the host did not start its link helper again",
                      lambda: (h := link_helpers(host)) and killed not in h and h)
        assert list(again.values()) == [incarnation], (again, incarnation)
        assert run("host", "show", "--context", pin, "--json")["result"]["incarnation"] == incarnation

        # A restarted host runs as the next incarnation; its helper replaces the earlier one's.
        os.kill(platform_host(host), signal.SIGKILL)

        def restarted():
            p = subprocess.run([hirsel, "host", "show", "--context", pin, "--json"], env=env, text=True,
                               capture_output=True)
            if p.returncode != 0:
                return None
            now = json.loads(p.stdout)["result"]["incarnation"]
            return now if now != incarnation else None
        later = until("the host did not restart", restarted)
        until("the restarted host did not replace its link helper",
              lambda: list(link_helpers(host).values()) == [later])
        def controller_sees_restart():
            nodes = run("fleet", "status", "--state", control, "--json")["result"]["nodes"]
            return any(row["node"] == 2 and row["incarnation"] == int(later) and row["state"] == "serving"
                       for row in nodes)

        until("the controller did not observe the restarted host", controller_sees_restart)
        # No order is taken at the earlier incarnation, and the new one's link needs no operator.
        order = deploy("api", 2, host)
        assert (order["group"], str(order["incarnation"])) == ("api", later), (order, incarnation, later)
        until("the group assigned after the restart never started",
              lambda: run("status", "--group", "api", "--context", pin, "--json")["result"]["health"] == "Serving")
        assigned = run("host", "show", "--context", pin, "--json")["result"]["assignments"]
        assert dict(group="api", incarnation=later, generation=str(order["generation"]), current=True) in assigned, assigned
        print("fleet deploy delivery: host started api at incarnation", later, "generation", order["generation"])


if __name__ == "__main__":
    seated = "--seat" in sys.argv[1:]
    paths = [arg for arg in sys.argv[1:] if arg != "--seat"]
    hirsel = (Path(paths[0]) if paths else Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel").resolve()
    with tempfile.TemporaryDirectory(prefix="fleet-deploy-", dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT")) as temp:
        work = Path(temp)
        package = work / "release"
        fixture = "fleet-seat" if seated else "store-recovery-release"
        shutil.copytree(Path("tools/tests/fixtures") / fixture, package)
        code = work / "code"
        entry = "hirsel.ai/fleet_seat@1/main/main" if seated else "hirsel.ai/recovery_drill@1/main/main"
        args = [hirsel, "build", package, "--entry", entry,
                "--emit", "recipe", "--backend", "cranelift", "--code-store", code,
                "--set", "build.root_limit=2147483648", "--set", "place.n_place=1048576"]
        args.extend(["--dir", "proof" if seated else "."])
        for grant in ["Net=Listen 127.0.0.0/8 0-65535", "Clock", "Random", "Telemetry", "Tasks", "Process", "Stderr"]:
            args.extend(["--grant", grant])
        recipe = subprocess.check_output(args, text=True, cwd=work).strip()
        assert re.fullmatch("[0-9a-f]{64}", recipe)
        if seated:
            fleet_host_seat_opens_under_claim(hirsel, work, recipe, code)
        else:
            drill(hirsel, work, recipe, code)
