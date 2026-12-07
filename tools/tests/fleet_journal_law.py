"""FLT-10. A force-ended Place releases its acknowledged stream batch across helper loss."""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import shutil
import signal
import struct
import subprocess
import tempfile
from threading import Event
from urllib.request import urlopen

from fleet_deploy_delivery import (
    SeatHandler, address, assignment_key, controlling_host, descendants, enroll_host, place_host, deploy_fixture, link_identity, pin_host,
    process, redeem_host, release_artifact, seal_writer, serving, submit_fixture, until,
)
from scratch_xdg import scratch_xdg
from store_object_server import ObjectServer, KEYS


PLAN = ('store.StreamPlan(sid: HostStreamId(hi: 9141, lo: 1), prefix: "journals", '
        'batching: Batching(max_wait_ms: Some(0), max_batch_bytes: Some(16781392)), '
        'stream: StreamSettings(max_slots: Some(3), max_pins: Some(2), hold_ms: Some(20000), '
        'idle_poll_ms: Some(250), index_every: Some(10000), pin_ttl_s: Some(0), '
        'slot_bytes: Some(131072), max_parked: Some(64)), '
        'pool: StreamPool(lanes: Some(2), reserve: Some(1)))')
HEAD = "fleet/place/1/head"


def head_frames(head):
    assert head[16:24] == b"HIRSTORE" and head[28] == 7
    frames = {}
    at = 72
    while at < len(head):
        kind, flags, size = struct.unpack_from("<HHI", head, at)
        at += 16
        assert flags == 1 and at + size <= len(head) and kind not in frames
        frames[kind] = head[at:at + size]
        at += size
    return frames


def sealed_batches(attach):
    assert attach[8] in (0, 1)
    count_at = 9 + 36 * attach[8]
    count = attach[count_at]
    assert len(attach) == count_at + 1 + 60 * count
    for at in range(count_at + 1, len(attach), 60):
        hi, lo, inc, start, _, _epoch, cutoff, _ = struct.unpack_from("<QQQQIQQQ", attach, at)
        if (hi, lo) == (9141, 1):
            yield inc, start, cutoff


class CrashPoint(SeatHandler):
    def answer(self, code, data=b"", etag=None, span=None):
        s = self.server
        if self.path == "/drill/" + HEAD:
            if self.command == "GET" and s.pause_poll.is_set():
                return super().answer(503)
            if self.command == "PUT" and code == 200:
                head = s.objects[HEAD]
                epoch = int.from_bytes(head[48:56], "little")
                frames = head_frames(head)
                s.place_heads.append((epoch, 0x0100 in frames))
                if epoch == s.stop_epoch:
                    s.interrupted_head = frames
                    s.claimed.set()
                    # The PUT applied. Its writer cannot issue settle until the reply.
                    s.release_claim.wait()
        super().answer(code, data, etag, span)


def kill_child(host, pid):
    assert pid in {child for child, _ in descendants(host.pid)}
    comm = subprocess.check_output(["ps", "-o", "comm=", "-p", str(pid)], text=True).strip()
    assert comm and comm not in {"systemd", "dbus-daemon", "sshd", "tmux", "t3", "orca-ide", "claude", "codex"}
    os.kill(pid, signal.SIGKILL)


def serving_pids(host):
    pids = serving(host)
    if pids:
        return pids
    return [pid for pid, argv in descendants(host.pid) if argv and argv[0].endswith("/pack_host")]


def build_cell_place(hirsel, work, env, *, packed=False, **kwargs):
    code, package = work / "code", work / "release"
    shutil.copytree("tools/tests/fixtures/fleet-journal", package, ignore=shutil.ignore_patterns("hirsel.lock"))
    if "user" in kwargs:
        for path in [package, *package.rglob("*")]:
            os.chown(path, kwargs["user"], kwargs["group"])
    entry = 'packed' if packed else 'main'
    build = [hirsel, "build", package, "--entry", f"hirsel.ai/fleet_journal_law@1/main/{entry}",
             "--emit", "recipe", "--backend", "cranelift", "--code-store", code,
             "--set", "build.root_limit=2147483648", "--set", "place.n_place=1048576"]
    for grant in ["Net=Listen 127.0.0.0/8 0-65535", "Clock", "Random", "Telemetry",
                  "Tasks", "Process", "Stderr"]:
        build.extend(["--grant", grant])
    if not packed:
        # Stdin forces a dedicated executor for the process fault and move laws.
        build.extend(["--grant", "Stdin"])
    recipe = subprocess.check_output(build, env=env, cwd=work, text=True, **kwargs).strip()
    return recipe, code


def swap(hirsel, env, state, addr, value, **kwargs):
    with urlopen(f"http://{addr}/hirsel/status", timeout=60) as response:
        image = release_artifact(state, json.load(response)["digest"])
    reply = json.loads(subprocess.check_output(
        [hirsel, "call", image, "--url", f"ws://{addr}/hirsel", "--set", "place.n_place=1048576",
         "--", "main/swap", "--arg", str(value)], env=env, **kwargs))
    assert reply["tag"] == "Returned" and reply["value"]["tag"] == "Ok", reply
    return int(reply["value"]["value"])


def run_case(hirsel, work, interrupt_close):
    state, control = work / "host", work / "controlling"
    state.mkdir(mode=0o700)
    control.mkdir(mode=0o700)
    identity = control / "identity"
    link_identity(identity, "controller")
    assignment_key(identity)
    link_identity(state / "fleet", "host")
    (identity / "bucket.key").write_bytes(KEYS["reader"])
    (identity / "bucket.key").chmod(0o600)
    env = dict(os.environ, **scratch_xdg(work / "operator-cache", work / "operator"),
               XDG_CONFIG_HOME=str(work / "config"), TMPDIR=str(work))
    seal_writer(hirsel, control, env)
    host_addr, controller_addr = address(), address()
    pin = work / "context.hcfg"
    fixture = work / "objects.json"
    fixture.write_text("{}")
    log = work / "host.log"
    with ExitStack() as stack:
        bucket = stack.enter_context(ObjectServer(fixture))
        bucket.RequestHandlerClass = CrashPoint
        bucket.uploads = {}
        bucket.conditions, bucket.controller_reads, bucket.writer_responses = [], [], []
        bucket.pause_poll = Event()
        bucket.claimed, bucket.release_claim = Event(), Event()
        bucket.interrupted_head = None
        bucket.stop_epoch = None
        bucket.place_heads = []
        command = [hirsel, "dev", "launcher", "--control", state / "launcher.sock", "--state", state,
                   "--operator-listen", state / "operator.sock"]
        for setting in ("host.max_places=4", "host.idle_ms=8000",
                        "host.journal=" + PLAN, "host.journal.op_ms=5000",
                        "host.journal.lanes=1,1048576", "host.journal.janitor_share=2147483648",
                        "host.bucket.cred=sealed:fleet_bucket",
                        "host.fleet.listen=" + host_addr):
            command.extend(["--set", setting])
        control_env = dict(env, HIRSEL_FLEET_BUCKET_ENDPOINT=f"http://127.0.0.1:{bucket.server_port}",
                           HIRSEL_FLEET_BUCKET_REGION="us-east-1", HIRSEL_FLEET_BUCKET_NAME="drill",
                           HIRSEL_FLEET_BUCKET_PREFIX="fleet/", HIRSEL_FLEET_BUCKET_ACCESS="reader")
        catalog = stack.enter_context(controlling_host(hirsel, control, env))
        stack.enter_context(process([hirsel, "fleet", "control", "--state", control,
                                     "--listen", controller_addr], control_env, control / "fleet.sock"))
        receipt = redeem_host(hirsel, state, control, host_addr, env, bucket=True,
                              settings=("--set", "host.max_places=4", "--set", "host.idle_ms=8000"))
        with log.open("wb") as err:
            try:
                host = stack.enter_context(process(command, env, state / "operator.sock", stderr=err))
            except AssertionError as e:
                raise AssertionError(log.read_text()) from e
        stack.callback(bucket.release_claim.set)
        stack.callback(bucket.pause_poll.clear)
        pin_host(state, pin)

        def run(*args):
            return json.loads(subprocess.check_output([hirsel, *args], env=env, text=True))

        enroll_host(state, receipt)

        def helper():
            pids = [pid for pid, argv in descendants(host.pid) if argv[0].endswith("/fleet_janitor")]
            assert len(pids) <= 1, pids
            return next(iter(pids), None)

        first = until("catalog did not start fleet_janitor", helper)
        recipe, code = build_cell_place(hirsel, work, env)
        addrs = {name: address() for name in ("web", "other")}
        for name, addr in addrs.items():
            spec = work / f"manifest-{name}"
            binding = deploy_fixture(spec, name, addr)
            # Neither group opens a Store before the controller places it.
            submit_fixture([str(hirsel), "deploy", "--recipe", recipe, "--code-store", str(code),
                            "--context", str(pin), *binding, "--wait", "--json"],
                           env=env, placed=False)

        def deploy(name, number):
            place_host(control, catalog, name, number)

        def status(name):
            return run("status", "--group", name, "--context", pin, "--json")["result"]

        assert status("web")["store_id"] is None and status("other")["store_id"] is None
        deploy("web", 1)
        try:
            opened = until("PlaceOpened missing", lambda: (s := status("web"))["health"] == "Serving" and s)
        except AssertionError as e:
            raise AssertionError(f"{e}\n{log.read_text()}") from e
        assert opened["store_id"]
        before = set(bucket.objects)
        assert swap(hirsel, env, state, addrs["web"], 9141) == 0
        batches = {key for key in set(bucket.objects) - before if "/b-" in key}
        assert batches and not any("/x-" in k for k in bucket.objects)
        epoch = int.from_bytes(bucket.objects[HEAD][48:56], "little")
        bucket.pause_poll.set()
        child, = serving_pids(host)
        kill_child(host, int(child))
        kill_child(host, first)
        replacement = until("helper failed to restart", lambda: (p := helper()) and p != first and p)
        deploy("other", 2)
        until("ordinary admission did not refuse Full(Pins)", lambda: "Full(Pins" in log.read_text())
        assert batches <= bucket.objects.keys() and "fleet/place/2/head" not in bucket.objects
        if interrupt_close:
            bucket.stop_epoch = epoch + 1
        bucket.pause_poll.clear()
        if interrupt_close:
            assert bucket.claimed.wait(60), "janitor did not win Continue"
            frames = bucket.interrupted_head
            assert frames[0x00E0][24] == 1, "head was not claimed by Continue"
            sealed = list(sealed_batches(frames[0x0100]))
            for key in batches:
                _, inc, seq = key.rsplit("/", 1)[-1].split("-")
                assert any(i == int(inc) and lo <= int(seq) <= hi for i, lo, hi in sealed), (key, sealed)
            assert batches <= bucket.objects.keys() and status("web")["health"] != "Serving"
            kill_child(host, replacement)
            bucket.release_claim.set()
            until("helper failed to restart after Continue", lambda: (p := helper()) and p != replacement)
        # A cut drops ATTACH. Physical object deletion waits for index_every.
        until("janitor failed to settle the pinned head", lambda: any(
            old_epoch > epoch and not attached for old_epoch, attached in bucket.place_heads))
        until("ordinary pin admission did not recover", lambda: status("other")["health"] == "Serving")
        # A fresh call wakes the first Place after both groups have idled.
        until("groups did not idle",
              lambda: status("web")["health"] != "Serving" and status("other")["health"] != "Serving", 180)
        assert swap(hirsel, env, state, addrs["web"], 9142) == 9141
        assert not bucket.denied, bucket.denied


def fleet_force_end_releases_stream_pin(hirsel):
    for interrupt_close in (False, True):
        with tempfile.TemporaryDirectory(prefix="fleet-journal-", dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT")) as work:
            run_case(hirsel, Path(work), interrupt_close)
    print("fleet_force_end_releases_stream_pin")


if __name__ == "__main__":
    kit = Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"])
    fleet_force_end_releases_stream_pin((kit / "hirsel").resolve())
