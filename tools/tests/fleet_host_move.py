"""FLT-10 s5. A drain moves an acknowledged cell between two installed hosts."""
import argparse
from contextlib import ExitStack
from dataclasses import dataclass
import json
import os
from pathlib import Path
import subprocess
import tempfile
from threading import Event
import time
from urllib.request import urlopen

from fleet_deploy_delivery import (
    SeatHandler, address, assignment_key, controlling_host, deploy_fixture, descendants, enroll_host,
    link_identity, pin_host, place_host, process, redeem_host, release_artifact, seal_writer, serving,
    submit_fixture, until,
)
from fleet_journal_law import build_cell_place, head_frames, kill_child, swap
from scratch_xdg import scratch_xdg
from store_archive_server import ArchiveServer, KEYS, etag


HEAD = "fleet/place/173/head"


@dataclass(frozen=True)
class BucketReply:
    at_ns: int
    method: str
    path: str
    status: int
    body_bytes: int
    conditional_put: bool
    tag: str | None
    applied_epoch: int | None


class MoveBucket(SeatHandler):
    def answer(self, code, data=b"", etag=None, span=None):
        bucket = self.server
        at_ns = time.monotonic_ns()
        epoch = None
        is_head = self.path == "/drill/" + HEAD
        conditional_put = self.command == "PUT" and (
            "If-Match" in self.headers or "If-None-Match" in self.headers
        )
        if code == 200 and self.command == "PUT" and is_head:
            head = bucket.objects[HEAD]
            epoch = int.from_bytes(head[48:56], "little")
            if epoch == bucket.stop_epoch and not bucket.claimed.is_set():
                assert conditional_put
                bucket.claimed_head = head
                bucket.held_ns = at_ns
                bucket.replies.append(BucketReply(
                    at_ns, self.command, self.path, 200, 0, conditional_put, etag, epoch,
                ))
                bucket.claimed.set()
                bucket.release.wait()
                self.close_connection = True
                return
        super().answer(code, data, etag, span)
        bucket.replies.append(BucketReply(
            at_ns, self.command, self.path, self.response_status, self.response_bytes,
            conditional_put, etag, epoch,
        ))

    def send_response(self, code, message=None):
        self.response_status = code
        super().send_response(code, message)

    def send_header(self, keyword, value):
        if keyword == "Content-Length":
            self.response_bytes = int(value) if self.command != "HEAD" else 0
        super().send_header(keyword, value)


def recovery_io_budget(bucket, started_ns, released_ns, acknowledged_ns, stale_attempted):
    replies = [reply for reply in bucket.replies if started_ns <= reply.at_ns <= acknowledged_ns]
    head = [reply for reply in replies if reply.path == "/drill/" + HEAD]
    applied = [reply for reply in head if reply.applied_epoch == bucket.stop_epoch]
    assert len(applied) == 1 and applied[0].at_ns == bucket.held_ns, head
    readbacks = [reply for reply in head if reply.at_ns >= released_ns and reply.method == "GET"
                 and reply.status in (200, 206) and reply.body_bytes
                 and reply.tag == etag(bucket.claimed_head)]
    assert readbacks, head
    recovery = [reply for reply in replies if reply.at_ns >= released_ns]
    print("fleet_move_recovery_io_budget " + json.dumps({
        "topology": "two installed hosts on one loopback machine",
        "intentional_hold_ms": (released_ns - bucket.held_ns) / 1e6,
        "release_to_ack_ms": (acknowledged_ns - released_ns) / 1e6,
        "head_attempts": sum(reply.method == "HEAD" for reply in recovery),
        "get_attempts": sum(reply.method == "GET" for reply in recovery),
        "conditional_put_attempts": sum(reply.conditional_put for reply in recovery),
        "response_body_bytes": sum(reply.body_bytes for reply in recovery),
        "applied_lost_reply_claims": len(applied),
        "claim_readbacks": len(readbacks),
        "conditional_put_refusals": sum(reply.conditional_put and reply.status == 412 for reply in recovery),
        "stale_client_write_failures": int(stale_attempted),
    }), flush=True)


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


def move(hirsel, work, receipt):
    started = time.monotonic()
    env = dict(os.environ, **scratch_xdg(work / "operator-cache", work / "operator"),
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
        bucket.replies = []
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
            redeemed = redeem_host(hirsel, state, control, endpoint, env, bucket=True,
                                   settings=host_settings)
            command = [hirsel, "dev", "launcher", "--control", state / "launcher.sock",
                       "--state", state, "--operator-listen", state / "operator.sock",
                       *host_settings, "--set", "host.fleet.listen=" + endpoint,
                       "--set", "host.bucket.cred=sealed:fleet_bucket"]
            log = state / "launcher.log"
            with log.open("wb") as errors:
                launcher = stack.enter_context(process(command, env, state / "operator.sock", stderr=errors))
            host = Host(state, state / "context.hcfg", address(), launcher)
            try:
                pin_host(state, host.context)
            except (OSError, ValueError) as error:
                error.add_note(log.read_text())
                raise
            enroll_host(state, redeemed)
            cache = state / "web/live"
            cache.mkdir(parents=True)
            spec = state / "web"
            binding = deploy_fixture(spec, "web", host.listen, cache, cache.parent)
            # Neither host opens a Store before the controller places the group.
            submit_fixture([str(hirsel), "deploy", "--recipe", recipe, "--code-store", str(code),
                            "--context", str(host.context), *binding, "--wait", "--json"],
                           env=env, placed=False)
            hosts.append(host)
        stack.callback(bucket.release.set)
        source, target = hosts

        place_host(control, catalog, "web", 173)
        opened = until("the source did not serve", lambda: (s := status(source))["health"] == "Serving" and s)
        assert not serving(target.launcher) and status(target)["store_id"] is None
        print("HIRSEL_FIRST_ASSERTION " + json.dumps(dict(
            name="destination has no Store before the drain",
            elapsed_seconds=time.monotonic() - started,
        )), flush=True)
        assert swap(hirsel, env, source.state, source.listen, 173) == 0
        with urlopen(f"http://{source.listen}/hirsel/status", timeout=5) as response:
            image = release_artifact(source.state, json.load(response)["digest"])
        epoch = int.from_bytes(bucket.objects[HEAD][48:56], "little")
        bucket.stop_epoch = epoch + 1
        started_ns = time.monotonic_ns()
        receipt["checkpoint"] = "drain and held claim reply"
        assert run("fleet", "drain", "2", "--state", control)["record"]["accepted"]
        assert bucket.claimed.wait(60), "the destination never claimed the source's Store"
        assert head_frames(bucket.claimed_head)[0x00E0][24] == 0, "handoff requires a Permit"
        assert status(target)["store_id"] is None, "PlaceOpened preceded the claim reply"
        child, = serving_pids(target.launcher)
        kill_child(target.launcher, child)
        released_ns = time.monotonic_ns()
        bucket.release.set()
        receipt["checkpoint"] = "recover the destination after the lost claim reply"
        recovered = until("the destination did not recover its lost open",
                          lambda: (s := status(target))["health"] == "Serving" and s)
        assert recovered["store_id"] == opened["store_id"] and opened["store_id"]
        recovered_head = bucket.objects[HEAD]
        assert int.from_bytes(recovered_head[48:56], "little") == epoch + 2
        origin = head_frames(recovered_head)[0x00E0]
        assert origin[24] == 1 and origin[25:49] == head_frames(bucket.claimed_head)[0x00E0][0:24]
        assert swap(hirsel, env, target.state, target.listen, 174) == 173
        acknowledged_ns = time.monotonic_ns()
        # A stale serving process must lose its next durable write. A source
        # that already observed the fence may have parked the group first.
        receipt["checkpoint"] = "depose the source and verify the destination writes"
        stale_attempted = status(source)["health"] == "Serving"
        if stale_attempted:
            stale = subprocess.run([hirsel, "call", image, "--url", f"ws://{source.listen}/hirsel",
                                    "--set", "place.n_place=1048576", "--", "main/swap", "--arg", "999"],
                                   env=env, text=True, capture_output=True)
            assert stale.returncode or json.loads(stale.stdout)["tag"] != "Returned", stale.stdout
        until("the source continued serving after handoff",
              lambda: status(source)["health"] == "StartFailed" and not serving(source.launcher))
        assert swap(hirsel, env, target.state, target.listen, 175) == 174
        assert run("fleet", "drain", "2", "--wait=60s", "--state", control)["record"]["completed"]
        assert not bucket.denied
        receipt["checkpoint"] = "verify the recovery I/O budget"
        recovery_io_budget(bucket, started_ns, released_ns, acknowledged_ns, stale_attempted)
        receipt["checkpoint"] = "assertions complete"


def main():
    name = "fleet_move_deposes_previous_holder"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", choices=[name])
    args = parser.parse_args()
    receipt = dict(case=name, verdict="fail", checkpoint="provision the source and destination")
    hirsel = (Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel").resolve()
    try:
        with tempfile.TemporaryDirectory(prefix="fleet-move-", dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT")) as temp:
            move(hirsel, Path(temp), receipt)
        receipt["verdict"] = "pass"
    finally:
        if args.case:
            print("HIRSEL_SCENARIO " + json.dumps(receipt), flush=True)
    print(name)


if __name__ == "__main__":
    main()
