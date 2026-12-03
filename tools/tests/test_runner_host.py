#!/usr/bin/env python3
"""Run the dedicated HTTPS runner law as root in a disposable Linux system manager."""
import http.client
import json
import os
from pathlib import Path
import secrets
import signal
import ssl
import subprocess
import sys
import tempfile
import time

UNIT = "hirsel-test-attempt.service"
SUPERVISOR = "hirsel-runner.service"
GROUP = Path("/sys/fs/cgroup/system.slice") / UNIT
CONFIG = Path("/etc/hirsel-runner")
UNITS = Path("/etc/systemd/system")
URL = "https://localhost:8443"


def run(*words, code=0, **kwargs):
    got = subprocess.run(words, capture_output=True, timeout=100, **kwargs)
    assert got.returncode == code, (words, got.returncode, got.stdout, got.stderr)
    return got.stdout


def credentials():
    CONFIG.mkdir(mode=0o700)
    run("openssl", "req", "-x509", "-nodes", "-newkey", "rsa:2048", "-days", "1",
        "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost",
        "-addext", "basicConstraints=critical,CA:FALSE",
        "-keyout", CONFIG / "tls.key", "-out", CONFIG / "tls.pem")
    tokens = ["ht1_" + secrets.token_hex(32) for _ in range(2)]
    (CONFIG / "tokens").write_text("\n".join(tokens) + "\n")
    (CONFIG / "tokens").chmod(0o600)
    return tokens


def request(token, method, path, body=None):
    tls = ssl.create_default_context(cafile=str(CONFIG / "tls.pem"))
    conn = http.client.HTTPSConnection("localhost", 8443, context=tls, timeout=15)
    try:
        conn.request(method, "/v1/test-attempts/" + path, body, {
            "Authorization": "Bearer " + token,
            "Content-Type": "application/vnd.hirsel.test-workspace.v1",
        })
        return conn.getresponse().status
    finally:
        conn.close()


def await_descendants():
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        try:
            pids = (GROUP / "cgroup.procs").read_text().split()
            if len(pids) >= 3 and sum(Path("/proc", pid, "comm").read_text().strip() == "sleep" for pid in pids) >= 2:
                return pids
        except FileNotFoundError:
            pass
        time.sleep(0.05)
    raise AssertionError("test attempt did not retain its descendants")


def empty(pids):
    assert not GROUP.exists() or "populated 0" in (GROUP / "cgroup.events").read_text()
    assert all(not Path("/proc", pid).exists() for pid in pids), pids


def exercise(driver, root):
    if any(path.exists() for path in (CONFIG, UNITS / UNIT, UNITS / SUPERVISOR, Path("/var/lib/hirsel"), Path("/var/lib/hirsel-runner"))):
        raise ValueError("the runner law requires a fresh disposable system manager")
    for options in (["--role", "runner", "--join", "invalid"], ["--join", "invalid", "--role", "runner"]):
        mixed = subprocess.run([driver, "up", *options], capture_output=True)
        assert mixed.returncode and b"cannot be combined" in mixed.stderr, mixed
    serving = Path("/var/lib/hirsel")
    serving.mkdir()
    try:
        conflict = subprocess.run([driver, "up", "--role", "runner"], capture_output=True)
        assert conflict.returncode and b"other role" in conflict.stderr, conflict
        assert not (UNITS / SUPERVISOR).exists()
    finally:
        serving.rmdir()
    token, stranger = credentials()
    run(driver, "up", "--role", "runner")
    run(driver, "up", "--role", "runner")
    refused = subprocess.run([driver, "up"], capture_output=True)
    assert refused.returncode and b"other role" in refused.stderr, refused
    assert not (UNITS / "hirsel.service").exists()
    assert [request(invalid, "GET", "0"*32 + "/results?after=0") for invalid in ("hj1_"+"a"*64, "ht1_"+"b"*64)] == [401, 401]
    # Keep the accepted worker start queued behind a real system-manager job.
    delay = "hirsel-9212-start-delay.service"
    (UNITS / delay).write_text("[Service]\nType=oneshot\nRemainAfterExit=yes\nExecStart=/bin/sleep 1\n")
    override = UNITS / (UNIT + ".d")
    override.mkdir()
    (override / "queue.conf").write_text(f"[Unit]\nRequires={delay}\nAfter={delay}\n")
    run("systemctl", "daemon-reload")
    package = root / "pkg"
    package.mkdir()
    (package / "hirsel.hcfg").write_text('pkg_v1.Package(name: "local/check", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [], tests: Some(Tests(sources: [("checks.hirsel", "main")], root_limit: Some(67108864), grants: [], runs: [])))\n')
    (package / "main.hirsel").write_text("fn value() -> u64 { 1u64 }\n")
    (package / "checks.hirsel").write_text('@test fn a_pass() -> Result[(), ()] { Ok(()) }\n@test fn b_fail() -> Result[(), ()] { fail("runner original") }\n')
    env = dict(os.environ, SSL_CERT_FILE=str(CONFIG / "tls.pem"), HIRSEL_TEST_REMOTE_TOKEN=token,
               XDG_CACHE_HOME=str(root / "client-cache"))
    args = [driver, "test", package, "--remote", URL, "--json", "--debug", "--backend", "cranelift", "--seed", "17", "-j", "1"]
    rows = json.loads(run(*args, env=env, code=1))["tests"]
    assert [(r["definition"], r["passed"]) for r in rows] == [
        ("local/check@1/main/a_pass", True), ("local/check@1/main/b_fail", False)], rows
    assert rows[0]["source"] == "executed" and rows[1]["failure"]["detail"] == "runner original", rows
    run(driver, "test", package, "--backend", "cranelift", "--exact", rows[1]["definition"],
        "--seed", "17", "--replay", "--tape", rows[1]["tape"], env=env)
    print("ordered HTTPS rows and original tape replay passed", flush=True)

    # Keep a process tree alive after the real worker, in the same service.
    # This also makes cancellation deterministic on a fast compiler.
    (override / "hold.conf").write_text('[Service]\nExecStartPost=/bin/sh -c "sleep 300 & sleep 301 & wait"\n')
    run("systemctl", "daemon-reload")
    with subprocess.Popen(args, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as client:
        pids = await_descendants()
        body = Path("/run/hirsel-runner/input").read_bytes()
        client.send_signal(signal.SIGINT)
        out, err = client.communicate(timeout=25)
        assert client.returncode == 130, (client.returncode, out, err)
        empty(pids)
    attempt = secrets.token_hex(16)
    assert request(token, "PUT", attempt, body) == 202
    pids = await_descendants()
    assert request(stranger, "DELETE", attempt) == 404
    assert request(stranger, "GET", attempt+"/results?after=0") == 404
    assert request(token, "PUT", secrets.token_hex(16), body) == 429
    assert (GROUP / "memory.max").read_text().strip() == str(2 << 30)
    assert (GROUP / "pids.max").read_text().strip() == "128"
    run("systemctl", "restart", SUPERVISOR)
    empty(pids)
    assert request(token, "PUT", attempt, body) == 409
    assert request(token, "GET", attempt+"/results?after=0") == 503
    attempt = secrets.token_hex(16)
    assert request(token, "PUT", attempt, body) == 202
    assert request(token, "DELETE", attempt) == 204
    print("scope refusal, disconnect, cancel, descendant reaping and restart fence passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        exercise(str(Path(sys.argv[1]).resolve()), Path(work))
