"""FLT-4 deploy delivery across processes.

bug: `hirsel fleet deploy` records a Place on the controller and no host ever starts it,
because nothing carries the signed Assignment from the controller process to the host process.
oracle: fleet.md FLT-4 "Deploy delivery" and RUNNER-SPEC §14.12.2. A registered group that
idled out has no serving process. After the controller process is told to deploy it to the
invited host, the host process starts a new serving process for it, reports the group
`Serving` where it reported it stopped, and its own ledger (`hirsel host show`) names the group at the order's
incarnation and generation. The host and
the controller share no state directory: the order travels only on the Fleet link.
"""
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path("core/tools").resolve()))
from operator_fixture import group_spec, listening, pin_host, submit_fixture


def address():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return f"127.0.0.1:{sock.getsockname()[1]}"


def openssl(*args, data=None):
    return subprocess.run(["openssl", *args], input=data, capture_output=True, check=True).stdout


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


def drill(hirsel, work, recipe, code):
    state, control = work / "host", work / "control"
    state.mkdir(mode=0o700)
    (control / "identity").mkdir(mode=0o700, parents=True)
    pin = work / "context.hcfg"
    env = dict(os.environ, XDG_STATE_HOME=str(work / "operator"), TMPDIR=str(work))

    def run(*args, code=0):
        p = subprocess.run([hirsel, *args], env=env, text=True, capture_output=True)
        assert p.returncode == code, (args, p.returncode, p.stdout, p.stderr)
        return json.loads(p.stdout) if "--json" in args else p.stdout

    link_identity(control / "identity", "controller")
    fleet_key = assignment_key(control / "identity")
    host_pin = link_identity(state / "fleet", "host")
    control_addr, host_addr, group_addr = address(), address(), address()
    launcher = [hirsel, "launcher", "--control", state / "launcher.sock", "--state", state,
                "--set", "host.lifecycle=leader", "--operator-listen", state / "operator.sock",
                "--admission", "tools/tests/fixtures/host-admission.hcfg", "--set", "host.max_places=4",
                "--set", "host.idle_ms=2000"]
    with process(launcher, env, state / "operator.sock") as host, \
            process([hirsel, "fleet", "control", "--state", control, "--node", "1", "--listen", control_addr],
                    env, control / "fleet.sock"):
        pin_host(state, pin)
        store = work / "web/live"
        store.mkdir(parents=True)
        registration = work / "web.hcfg"
        group_spec(registration, "web", group_addr, store, store.parent)
        submit_fixture([str(hirsel), "deploy", "--recipe", recipe, "--code-store", str(code),
                        "--context", str(pin), "--spec", str(registration), "--create", "--wait", "--json"], env=env)
        start = time.monotonic()
        while not serving(host):
            assert time.monotonic() - start < 60, "the registered group never started"
            time.sleep(.02)
        first = serving(host)
        # Nothing connects to the group, so it idles out. A connection would wake it,
        # so cold is read from the process table and never from its listener.
        while serving(host):
            assert time.monotonic() - start < 120, "the group did not idle out"
            time.sleep(.02)

        cold = run("status", "--group", "web", "--context", pin, "--json")["result"]
        assert cold["health"] in ("Cold", "Installed") and not serving(host), cold
        invited = run("fleet", "invite", "2", "--pin", host_pin, "--listen", host_addr, "--state", control, "--json")
        assert invited["node"] == 2, invited
        enrolled = run("host", "enroll", "2", "--seed", invited["seed"], "--context", pin, "--json")
        incarnation = enrolled["result"]["incarnation"]
        assert enrolled["result"]["node"] == "2" and enrolled["result"]["fleet_key"] == fleet_key, enrolled
        assert enrolled["result"]["bucket"] is None and enrolled["result"]["assignments"] == [], enrolled
        with process([hirsel, "fleet", "join", "--state", state, "--listen", host_addr,
                      "--controller", invited["seed"]], env) as link:
            deploy = ["fleet", "deploy", "web", "--place", "1", "--host", "2", "--state", control,
                      "--wait=60s", "--json"]
            # The controller places only on a host whose link is up; until then it refuses
            # and records nothing, so the same request is asked again.
            deadline = time.monotonic() + 60
            while True:
                p = subprocess.run([hirsel, *deploy], env=env, text=True, capture_output=True)
                if p.returncode == 0:
                    break
                assert link.poll() is None, "the link endpoint exited"
                assert time.monotonic() < deadline and not p.stdout, (p.returncode, p.stdout, p.stderr)
                assert not serving(host), "a refused deploy started the group"
                time.sleep(.1)
            order = json.loads(p.stdout)
            assert (order["place"], order["group"], order["host"], order["outcome"]) == (1, "web", 2, "taken"), order
            assert str(order["incarnation"]) == incarnation, (order, enrolled)
            # The host answers once the assignment row is durable; the launch follows it.
            deadline = time.monotonic() + 60
            while not (woken := serving(host)):
                assert time.monotonic() < deadline, "the assigned group never started"
                time.sleep(.02)
            assert len(woken) == 1 and woken != first, (first, woken)
            after = run("status", "--group", "web", "--context", pin, "--json")["result"]
            assert after["health"] == "Serving", (cold, after)
            ledger = run("host", "show", "--context", pin, "--json")["result"]
            assert ledger["assignments"] == [dict(group="web", incarnation=incarnation,
                                                  generation=str(order["generation"]), current=True)], ledger
        print("fleet deploy delivery: host started web at generation", order["generation"])


if __name__ == "__main__":
    hirsel = (Path(sys.argv[1]) if len(sys.argv) > 1 else Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel").resolve()
    with tempfile.TemporaryDirectory(prefix="fleet-deploy-", dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT")) as temp:
        work = Path(temp)
        package = work / "release"
        shutil.copytree("tools/tests/fixtures/store-recovery-release", package)
        code = work / "code"
        args = [hirsel, "build", package, "--entry", "hirsel.ai/recovery_drill@1/main/main",
                "--emit", "recipe", "--backend", "cranelift", "--code-store", code,
                "--dir", "live", "--set", "build.root_limit=2147483648", "--set", "place.n_place=1048576"]
        for grant in ["Net=Listen 127.0.0.0/8 0-65535", "Clock", "Random", "Telemetry", "Tasks", "Process", "Stderr"]:
            args.extend(["--grant", grant])
        recipe = subprocess.check_output(args, text=True, cwd=work).strip()
        assert re.fullmatch("[0-9a-f]{64}", recipe)
        drill(hirsel, work, recipe, code)
