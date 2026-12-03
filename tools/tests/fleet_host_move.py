"""FLT-10 s5. A drain moves an acknowledged cell between two installed hosts."""
from contextlib import ExitStack
from dataclasses import dataclass
import json
import os
from pathlib import Path
import subprocess
import tempfile
from threading import Event
from urllib.request import urlopen

from fleet_deploy_delivery import (
    SeatHandler, address, assignment_key, controlling_host, deploy_fixture, descendants, enroll_host,
    link_identity, pin_host, place_host, process, redeem_host, release_artifact, seal_writer, serving,
    submit_fixture, until,
)
from fleet_journal_law import build_cell_place, head_frames, kill_child, swap
from store_archive_server import ArchiveServer, KEYS


HEAD = "fleet/place/173/head"


class MoveBucket(SeatHandler):
    def answer(self, code, data=b"", etag=None, span=None):
        bucket = self.server
        if code == 200 and self.command == "PUT" and self.path == "/drill/" + HEAD:
            head = bucket.objects[HEAD]
            epoch = int.from_bytes(head[48:56], "little")
            if epoch == bucket.stop_epoch and not bucket.claimed.is_set():
                bucket.claimed_head = head
                bucket.claimed.set()
                bucket.release.wait()
        super().answer(code, data, etag, span)


@dataclass
class Host:
    state: Path
    context: Path
    listen: str
    launcher: subprocess.Popen


def key_file(path, role):
    path.write_bytes(KEYS[role])
    path.chmod(0o600)


def serving_pids(host):
    dedicated = [int(pid) for pid in serving(host)]
    if dedicated:
        return dedicated
    return [pid for pid, argv in descendants(host.pid) if argv[0].endswith("/pack_host")]


def move(hirsel, work):
    env = dict(os.environ, XDG_STATE_HOME=str(work / "operator"),
               XDG_CONFIG_HOME=str(work / "config"), TMPDIR=str(work))

    def run(*args):
        return json.loads(subprocess.check_output([hirsel, *args, "--json"], env=env))

    def status(host):
        return run("status", "--group", "web", "--context", host.context)["result"]

    recipe, code = build_cell_place(hirsel, work, env)
    fixture = work / "objects.json"
    fixture.write_text("{}")
    control = work / "control"
    control.mkdir(mode=0o700)
    identity = control / "identity"
    link_identity(identity, "controller")
    assignment_key(identity)
    key_file(identity / "bucket.key", "reader")
    seal_writer(hirsel, control, env)
    with ExitStack() as stack:
        bucket = stack.enter_context(ArchiveServer(fixture))
        bucket.RequestHandlerClass = MoveBucket
        bucket.uploads = {}
        bucket.conditions, bucket.controller_reads, bucket.writer_responses = [], [], []
        bucket.stop_epoch = None
        bucket.claimed, bucket.release = Event(), Event()
        control_env = dict(env, HIRSEL_FLEET_BUCKET_ENDPOINT=f"http://127.0.0.1:{bucket.server_port}",
                           HIRSEL_FLEET_BUCKET_REGION="us-east-1", HIRSEL_FLEET_BUCKET_NAME="drill",
                           HIRSEL_FLEET_BUCKET_PREFIX="fleet/", HIRSEL_FLEET_BUCKET_ACCESS="reader")
        catalog = stack.enter_context(controlling_host(hirsel, control, env))
        stack.enter_context(process([hirsel, "fleet", "control", "--state", control,
                                     "--listen", address()], control_env, control / "fleet.sock"))
        hosts = []
        for node in (2, 3):
            state = work / str(node)
            state.mkdir(mode=0o700)
            link_identity(state / "fleet", f"host-{node}")
            endpoint = address()
            host_settings = ("--set", "host.max_places=4", "--set", "host.idle_ms=300000")
            receipt = redeem_host(hirsel, state, control, endpoint, env, bucket=True,
                                  settings=host_settings)
            command = [hirsel, "dev", "launcher", "--control", state / "launcher.sock",
                       "--state", state, "--operator-listen", state / "operator.sock",
                       *host_settings, "--set", "host.fleet.listen=" + endpoint,
                       "--set", "host.bucket.cred=sealed:fleet_bucket"]
            launcher = stack.enter_context(process(command, env, state / "operator.sock"))
            host = Host(state, state / "context.hcfg", address(), launcher)
            pin_host(state, host.context)
            enroll_host(state, receipt)
            cache = state / "web/live"
            cache.mkdir(parents=True)
            spec = state / "web"
            binding = deploy_fixture(spec, "web", host.listen, cache, cache.parent)
            submit_fixture([str(hirsel), "deploy", "--recipe", recipe, "--code-store", str(code),
                            "--context", str(host.context), *binding, "--wait", "--json"], env=env)
            hosts.append(host)
        stack.callback(bucket.release.set)
        source, target = hosts

        place_host(control, catalog, "web", 173)
        opened = until("the source did not serve", lambda: (s := status(source))["health"] == "Serving" and s)
        assert not serving(target.launcher) and status(target)["store_id"] is None
        assert swap(hirsel, env, source.state, source.listen, 173) == 0
        with urlopen(f"http://{source.listen}/hirsel/status", timeout=5) as response:
            image = release_artifact(source.state, json.load(response)["digest"])
        epoch = int.from_bytes(bucket.objects[HEAD][48:56], "little")
        bucket.stop_epoch = epoch + 1
        assert run("fleet", "drain", "2", "--state", control)["record"]["accepted"]
        assert bucket.claimed.wait(60), "the destination never claimed the source's Store"
        assert head_frames(bucket.claimed_head)[0x00E0][24] == 0, "handoff requires a Permit"
        assert status(target)["store_id"] is None, "PlaceOpened preceded the claim reply"
        child, = serving_pids(target.launcher)
        kill_child(target.launcher, child)
        bucket.release.set()
        recovered = until("the destination did not recover its lost open",
                          lambda: (s := status(target))["health"] == "Serving" and s)
        assert recovered["store_id"] == opened["store_id"] and opened["store_id"]
        recovered_head = bucket.objects[HEAD]
        assert int.from_bytes(recovered_head[48:56], "little") == epoch + 2
        origin = head_frames(recovered_head)[0x00E0]
        assert origin[24] == 1 and origin[25:49] == head_frames(bucket.claimed_head)[0x00E0][0:24]
        assert swap(hirsel, env, target.state, target.listen, 174) == 173
        # A stale serving process must lose its next durable write. A source
        # that already observed the fence may have parked the group first.
        if status(source)["health"] == "Serving":
            stale = subprocess.run([hirsel, "call", image, "--url", f"ws://{source.listen}/hirsel",
                                    "--set", "place.n_place=1048576", "--", "main/swap", "--arg", "999"],
                                   env=env, text=True, capture_output=True)
            assert stale.returncode or json.loads(stale.stdout)["tag"] != "Returned", stale.stdout
        until("the source continued serving after handoff",
              lambda: status(source)["health"] == "StartFailed" and not serving(source.launcher))
        assert swap(hirsel, env, target.state, target.listen, 175) == 174
        assert run("fleet", "drain", "2", "--wait=60s", "--state", control)["record"]["completed"]
        assert not bucket.denied


if __name__ == "__main__":
    hirsel = (Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel").resolve()
    with tempfile.TemporaryDirectory(prefix="fleet-move-", dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT")) as temp:
        move(hirsel, Path(temp))
    print("fleet_move_deposes_previous_holder")
