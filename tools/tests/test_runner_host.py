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
    status, _ = response_headers(token, method, path, body)
    return status


def response_headers(token, method, path, body=None):
    tls = ssl.create_default_context(cafile=str(CONFIG / "tls.pem"))
    conn = http.client.HTTPSConnection("localhost", 8443, context=tls, timeout=15)
    try:
        conn.request(method, "/v1/test-attempts/" + path, body, {
            "Authorization": "Bearer " + token,
            "Content-Type": "application/vnd.hirsel.test-workspace.v1",
        })
        response = conn.getresponse()
        return response.status, response.headers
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


def signing_depot(root):
    import hashlib
    from http.server import BaseHTTPRequestHandler, HTTPServer
    from threading import Thread
    token = secrets.token_hex(32)
    objects = {}

    class Depot(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def reply(self, status, data=b"", etag=None):
            self.send_response(status)
            if etag:
                self.send_header("ETag", etag)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            if self.path not in objects:
                return self.reply(404)
            data, tag = objects[self.path]
            if self.headers.get("If-None-Match") == tag:
                return self.reply(304)
            if section := self.headers.get("Range"):
                start, end = map(int, section.removeprefix("bytes=").split("-"))
                return self.reply(206, data[start:end+1], tag)
            self.reply(200, data, tag)

        def do_PUT(self):
            if self.headers.get("Authorization") != "Bearer " + token:
                return self.reply(403)
            length = int(self.headers["Content-Length"])
            assert 0 < length <= 16 << 20
            if self.path in objects:
                if self.headers.get("If-Match") != objects[self.path][1]:
                    return self.reply(412)
            elif self.headers.get("If-None-Match") != "*":
                return self.reply(412)
            data = self.rfile.read(length)
            objects[self.path] = (data, '"' + hashlib.sha256(data).hexdigest() + '"')
            self.reply(201)

    server = HTTPServer(("127.0.0.1", 0), Depot)
    Thread(target=server.serve_forever, daemon=True).start()
    run("openssl", "genpkey", "-algorithm", "ed25519", "-outform", "DER", "-out", CONFIG / "signing_key")
    pub = run("openssl", "pkey", "-in", CONFIG / "signing_key", "-inform", "DER", "-pubout", "-outform", "DER")[-32:].hex()
    settings = f'url: "http://127.0.0.1:{server.server_port}", trusted: [], trusted_checkers: [], trusted_testers: [Tester(key: "{pub}", tier: Sentinel)], verdict_epochs: [], settings: Some(RemoteSettings(record_bytes: Some(1048576), blob_bytes: Some(8388608), work_bytes: Some(16777216)))'
    def config(extra):
        return f'user_v1.Config(routes: [], cache: Some(Remote({settings}{extra})))\n'
    (CONFIG / "depot-token").write_text(token)
    (CONFIG / "verdict.hcfg").write_text(config(', write_auth: Some(Bearer(File("depot-token")))'))
    for name in ("signing_key", "depot-token", "verdict.hcfg"):
        (CONFIG / name).chmod(0o600)
    reader = root / "reader-config/hirsel"
    reader.mkdir(parents=True)
    (reader / "config.hcfg").write_text(config(""))
    return server, objects, reader.parent


def signed_hit(driver, package, root, env, objects, reader):
    deadline = time.monotonic() + 10
    while not any(path.startswith("/c/") for path in objects):
        if time.monotonic() > deadline:
            raise AssertionError(f"runner did not publish a completed signed verdict: {list(objects)}")
        time.sleep(0.05)
    args = [driver, "test", package, "--json", "--backend", "cranelift",
            "--exact", "local/check@1/main/a_pass", "--sim", "--seeds", "3", "--seed-base", "11", "-j", "1"]
    fresh = dict(env, XDG_CONFIG_HOME=str(reader), XDG_CACHE_HOME=str(root / "verdict-reader"))
    rows = json.loads(run(*args, env=fresh))["result"]["tests"]
    assert [(row["seed"], row["source"], row["passed"]) for row in rows] == [
        (11, "cached", True), (12, "cached", True), (13, "cached", True)], rows


def remote_hit(driver, package, env, objects):
    # The next attempt on the unchanged test reads the supervisor's signed
    # mirror and executes nothing; reading it publishes nothing.
    before = dict(objects)
    args = [driver, "test", package, "--remote", URL, "--json", "--backend", "cranelift",
            "--exact", "local/check@1/main/a_pass", "--sim", "--seeds", "3", "--seed-base", "11", "-j", "1"]
    rows = json.loads(run(*args, env=env))["result"]["tests"]
    assert [(row["seed"], row["source"], row["passed"]) for row in rows] == [
        (11, "cached", True), (12, "cached", True), (13, "cached", True)], rows
    assert objects == before, "a cached remote attempt changed the tester Depot"


def linked_seeds(driver, package, env):
    # FAN_OPEN_EXEC counts actual linker processes, including short-lived ones.
    # The disposable system manager already owns the privileges needed to watch it.
    import ctypes
    import struct
    libc = ctypes.CDLL(None, use_errno=True)
    watch = libc.fanotify_init(3, os.O_RDONLY | os.O_CLOEXEC)
    if watch < 0:
        raise OSError(ctypes.get_errno(), "fanotify_init")
    try:
        linker = Path(driver).parent / "bin/ld.lld"
        if libc.fanotify_mark(watch, 1, ctypes.c_uint64(0x1000), -100, os.fsencode(linker)) < 0:
            raise OSError(ctypes.get_errno(), "watch installed ld.lld")
        args = [driver, "test", package, "--remote", URL, "--json", "--backend", "cranelift",
                "--exact", "local/check@1/main/a_pass", "--sim", "--seeds", "3", "--seed-base", "11", "-j", "1"]
        rows = json.loads(run(*args, env=env))["result"]["tests"]
        assert [(row["seed"], row["source"], row["passed"]) for row in rows] == [
            (11, "executed", True), (12, "executed", True), (13, "executed", True)], rows
        events = os.read(watch, 8192)
        pids = []
        while events:
            length, version, _, _, mask, fd, pid = struct.unpack_from("=IBBHQii", events)
            assert length >= 24 and version == 3 and mask == 0x1000 and fd >= 0
            os.close(fd)
            pids.append(pid)
            events = events[length:]
        assert len(pids) == 1, f"three executed seeds started {len(pids)} linkers"
    finally:
        os.close(watch)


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
    depot, objects, reader = signing_depot(root)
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
    # Exercise the compiler unit's actual user, mount and network namespaces.
    (override / "isolation.conf").write_text(
        "[Service]\nExecStartPre=/bin/sh -ec 'test ! -r /etc/hirsel-runner/signing_key; "
        "test ! -r /etc/hirsel-runner/depot-token; "
        "test ! -r /run/credentials/hirsel-runner.service/signing_key; "
        "test ! -r /run/credentials/hirsel-runner.service/depot-token; "
        "test ! -e /var/lib/hirsel-runner/collected; "
        "test -r /var/cache/hirsel-runner/trust.hcfg; "
        "test ! -w /var/cache/hirsel-runner/trust.hcfg'\n")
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
    rows = json.loads(run(*args, env=env, code=1))["result"]["tests"]
    assert [(r["definition"], r["passed"]) for r in rows] == [
        ("local/check@1/main/a_pass", True), ("local/check@1/main/b_fail", False)], rows
    assert rows[0]["source"] == "executed" and rows[1]["failure"]["detail"] == "runner original", rows
    run(driver, "test", package, "--backend", "cranelift", "--exact", rows[1]["definition"],
        "--seed", "17", "--replay", "--tape", rows[1]["tape"], env=env)
    print("ordered HTTPS rows and original tape replay passed", flush=True)

    plain = [arg for arg in args if arg != "--debug"]
    run(*plain, env=env, code=1)
    assert not objects, "signed an attempt containing a failing row"
    linked_seeds(driver, package, env)
    signed_hit(driver, package, root, env, objects, reader)
    remote_hit(driver, package, env, objects)
    completed = dict(objects)
    print("fresh reader verified the supervisor's signed passes", flush=True)
    print("a second remote attempt was served from the signed mirror", flush=True)
    print("three executed seeds shared one target-native link", flush=True)

    # Keep a process tree alive after the real worker, in the same service.
    # This also makes cancellation deterministic on a fast compiler.
    (override / "hold.conf").write_text('[Service]\nExecStartPost=/bin/sh -c "sleep 300 & sleep 301 & wait"\n')
    run("systemctl", "daemon-reload")
    live = plain + ["--exact", rows[0]["definition"]]
    with subprocess.Popen(live, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as client:
        pids = await_descendants()
        assert Path("/var/lib/hirsel-runner/collected").stat().st_size > 36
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
    profile = root / "runner-profile.hcfg"
    profile.write_text("runner_profile_v1.RunnerProfileV1(memory_bytes: 1610612736, cpu_percent: 150,"
                       " scratch_bytes: 805306368, scratch_inodes: 32768, tasks: 80, nofile: 384,"
                       " file_bytes: 671088640, execution_ms: 120000, custody_ms: 150000, stop_ms: 1000)")
    install = [driver, "up", "--role", "runner", "--runner-profile", profile]
    original = (CONFIG / "profile.hcfg").read_bytes()
    inode = (CONFIG / "admission.lock").stat().st_ino
    pid = run("systemctl", "show", "-p", "MainPID", "--value", SUPERVISOR)
    run(driver, "up", "--role", "runner")
    busy = subprocess.run(install, capture_output=True)
    assert busy.returncode and b"RunnerBusy" in busy.stderr, busy
    assert run("systemctl", "show", "-p", "MainPID", "--value", SUPERVISOR) == pid
    assert (CONFIG / "profile.hcfg").read_bytes() == original
    assert all(Path("/proc", pid).exists() for pid in pids), pids
    run("systemctl", "restart", SUPERVISOR)
    empty(pids)
    assert request(token, "PUT", attempt, body) == 409
    assert request(token, "GET", attempt+"/results?after=0") == 503
    attempt = secrets.token_hex(16)
    assert request(token, "PUT", attempt, body) == 202
    assert request(token, "DELETE", attempt) == 204
    run(*install)
    assert (CONFIG / "admission.lock").stat().st_ino == inode
    assert request(token, "PUT", attempt, body) == 409
    attempt = secrets.token_hex(16)
    status, headers = response_headers(token, "PUT", attempt, body)
    assert status == 202 and 0 < int(headers["Hirsel-Custody-Remaining-Ms"]) <= 150000
    pids = await_descendants()
    assert (GROUP / "memory.max").read_text().strip() == "1610612736"
    assert (GROUP / "memory.swap.max").read_text().strip() == "0"
    assert (GROUP / "pids.max").read_text().strip() == "80"
    quota, period = map(int, (GROUP / "cpu.max").read_text().split())
    assert 2 * quota == 3 * period
    volume = os.statvfs("/run/hirselwork")
    assert volume.f_blocks * volume.f_frsize == 805306368
    assert volume.f_files == 32768
    for pid in pids:
        limits = Path("/proc", pid, "limits").read_text().splitlines()
        for label, amount in [("Max open files", "384"), ("Max file size", "671088640")]:
            limit, = (line.removeprefix(label).split() for line in limits if line.startswith(label))
            assert limit[:2] == [amount, amount], (pid, label, limit)
    assert request(token, "DELETE", attempt) == 204
    empty(pids)
    assert objects == completed, "an interrupted attempt changed the tester Depot"
    depot.shutdown()
    depot.server_close()
    print("scope refusal, disconnect, cancel, descendant reaping and restart fence passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        exercise(str(Path(sys.argv[1]).resolve()), Path(work))
