"""The installed Fleet link can bind only the launcher-configured UDP endpoint."""

import errno
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile

from fleet_deploy_delivery import (
    address, assignment_key, controlling_host, descendants, enroll_host, link_identity, process,
    redeem_host, until,
)
from fleet_deploy_delivery import external_bucket_env, seal_writer
from store_object_server import ObjectServer
from scratch_xdg import scratch_xdg


def udp_address():
    with socket.socket(type=socket.SOCK_DGRAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()


def bound(endpoint):
    with socket.socket(type=socket.SOCK_DGRAM) as sock:
        try:
            sock.bind(endpoint)
        except OSError as error:
            if error.errno != errno.EADDRINUSE:
                raise
            return True
    return False


def check(hirsel, work):
    sys.path.insert(0, str(Path("tools/toolchain-dist").resolve()))
    from hcfg import product

    declaration = product(Path("tools/toolchain-dist/product.hcfg"))
    grants = declaration["helpers"]["fleet_link"]["grants"]
    udp = [grant["fields"][0]["case"] for grant in grants if grant["case"] == "Net"
           and grant["fields"][0]["case"].startswith("Udp")]
    assert not udp, ("the installed link must receive its UDP socket from the launcher", udp)
    state, control = work / "host", work / "controlling"
    state.mkdir(mode=0o700)
    control.mkdir(mode=0o700)
    (control / "identity").mkdir(mode=0o700)
    env = dict(os.environ, **scratch_xdg(work / "operator-cache", work / "operator"), TMPDIR=str(work))

    link_identity(control / "identity", "controller")
    assignment_key(control / "identity")
    link_identity(state / "fleet", "host")
    local = udp_address()
    listen = f"{local[0]}:{local[1]}"
    launcher = [hirsel, "dev", "launcher", "--control", state / "launcher.sock", "--state", state,
                "--operator-listen", state / "operator.sock",
                "--set", "host.max_places=4",
                "--set", f"host.fleet.listen={listen}"]
    fixture = work / "objects.json"
    fixture.write_text("{}")
    seal_writer(hirsel, control, env)
    with ObjectServer(fixture) as objects, controlling_host(hirsel, control, env), \
            process([hirsel, "fleet", "control", "--state", control, "--listen", address(), "--founder"],
                    external_bucket_env(env, objects), control / "fleet.sock"):
        receipt = redeem_host(hirsel, state, control, listen, env)
        with process(launcher, env, state / "operator.sock") as host:
            enroll_host(state, receipt)
            until("the link helper did not bind host.fleet.listen", lambda: bound(local))
            argv = until("the launcher did not start fleet_link", lambda: next(
                (args for _, args in descendants(host.pid) if args[0].endswith("/fleet_link")), None))
            assert argv[1] == listen, argv[1]

            # Reusing the same launch words in a process without the launcher's descriptor
            # grants no socket. The running helper retains the configured listener.
            result = subprocess.run(argv[:6], cwd=state, env=env, capture_output=True, timeout=5)
            assert result.returncode == 71 and b"missing launcher UDP socket" in result.stderr, result
            assert bound(local)
    print("fleet link served on the launcher socket and refused a start without it")


if __name__ == "__main__":
    hirsel = (Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel").resolve()
    with tempfile.TemporaryDirectory(prefix="fleet-link-grant-", dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT")) as temp:
        check(hirsel, Path(temp))
