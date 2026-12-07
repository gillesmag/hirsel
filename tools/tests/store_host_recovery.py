"""L-A9. Back up a serving Place, admit its restored child, and write through it."""
from contextlib import contextmanager
import fcntl
import http.client
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tempfile
import time
from urllib.request import ProxyHandler, Request, build_opener

from store_object_server import ObjectServer, KEYS

sys.path.insert(0, str(Path("core/tools").resolve()))
from scratch_xdg import scratch_xdg
from operator_fixture import deploy_fixture, group_dir, listening, pin_host, release_artifact, submit_fixture
from tools.tests._support.harness import free_address as address, run_hirsel_json


LAUNCHER_START_TIMEOUT_S = 90.0
READY_TIMEOUT_S = 120.0
READY_PROBE_TIMEOUT_S = 10.0
START_FAILED_PROBE_TIMEOUT_S = 2.0
START_FAILED_GRACE_S = 5.0
STATUS_POLL_INTERVAL_S = 1.0


def _tail(path, limit=8192):
    try:
        text = path.read_text(errors="replace")
    except OSError as error:
        return f"<unable to read {path}: {error}>"
    return text[-limit:] if len(text) > limit else text


def seal_bucket_writer(hirsel, state, env):
    recipient = subprocess.check_output([hirsel, "secret", "recovery-public"],
                                        input=os.urandom(32), env=env).decode().strip()
    subprocess.run([hirsel, "secret", "init", "--state", state, "--recovery-recipient", recipient],
                   stdout=subprocess.DEVNULL, env=env, check=True)
    credentials = json.dumps({
        "AccessKeyId": "child", "SecretAccessKey": KEYS["child"].decode(),
        "Token": "recovery-drill", "Expiration": "2099-01-01T00:00:00Z",
    }).encode()
    subprocess.run([hirsel, "secret", "set", "restored_bucket", "--state", state],
                   input=credentials, stdout=subprocess.DEVNULL, env=env, check=True)
    subprocess.run([hirsel, "store", "custody-init", "--state", state,
                    "--deployment", "dep/host-recovery", "--tenant", "ten/host-recovery"],
                   stdout=subprocess.DEVNULL, env=env, check=True)


@contextmanager
def launcher(hirsel, state, env):
    command = [hirsel, "dev", "launcher", "--control", state / "launcher.sock",
               "--state", state, "--operator-listen", state / "operator.sock",
               "--set", "host.max_places=4", "--set", "host.bucket.cred=sealed:restored_bucket"]
    platform_host = hirsel.parent / "libexec/hirsel/platform_main"
    if platform_host.is_file():
        command.extend(["--platform-host", platform_host])
    log_path = state.parent / "launcher.log"
    with log_path.open("wb") as log_file:
        host = subprocess.Popen(command, env=env, stdout=log_file, stderr=subprocess.STDOUT)
    try:
        deadline = time.monotonic() + LAUNCHER_START_TIMEOUT_S
        while not listening(state / "operator.sock"):
            if host.poll() is not None:
                raise AssertionError(
                    f"launcher exited with code {host.returncode} before {state / 'operator.sock'} listened:\n"
                    f"{_tail(log_path)}"
                )
            if time.monotonic() >= deadline:
                raise AssertionError(
                    f"launcher did not listen on {state / 'operator.sock'} within {LAUNCHER_START_TIMEOUT_S:.0f}s:\n"
                    f"{_tail(log_path)}"
                )
            time.sleep(.05)
        yield host, log_path
    finally:
        if host.poll() is None:
            comm = subprocess.run(
                ["ps", "-o", "comm=", "-p", str(host.pid)],
                text=True, capture_output=True, check=False,
            ).stdout.strip()
            if host.poll() is None:
                assert comm == "hirsel", f"unexpected launcher pid {host.pid} comm {comm!r}"
                host.terminate()
        try:
            host.wait(timeout=15)
        except subprocess.TimeoutExpired:
            if host.poll() is None:
                host.kill()
                host.wait(timeout=5)
            if sys.exc_info()[0] is None:
                raise


def wait_ready(
    hirsel,
    state,
    pin,
    env,
    host,
    launcher_log,
    group,
    addr,
    *,
    timeout=READY_TIMEOUT_S,
    probe_timeout=READY_PROBE_TIMEOUT_S,
    start_failed_grace=START_FAILED_GRACE_S,
    status_poll_interval=STATUS_POLL_INTERVAL_S,
):
    """Poll `/hirsel/status` until `phase == "ready"`, checking launcher liveness and `StartFailed`."""
    opener = build_opener(ProxyHandler({}))
    request = Request(f"http://{addr}/hirsel/status", headers={"Connection": "close"})

    def capture(*args):
        proc = subprocess.run([hirsel, *args], env=env, text=True, capture_output=True, check=False)
        return {"exit": proc.returncode, "stdout": proc.stdout, "stderr": proc.stderr}

    def diagnostics():
        return {
            "launcher_exit": host.poll(),
            "status": capture("status", "--context", pin, "--group", group, "--json"),
            "logs": capture("logs", "--context", pin, "--group", group, "--json"),
            "launcher_log": _tail(launcher_log),
        }

    def check_launcher(last):
        if host.poll() is not None:
            raise AssertionError(
                f"{group} ({addr}) launcher exited with code {host.returncode} while waiting for ready: "
                f"last={last!r}, launcher_log={_tail(launcher_log)!r}"
            )

    last = None
    deadline = time.monotonic() + timeout
    next_status_at = 0.0
    start_failed_since = None
    while True:
        check_launcher(last)
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        per_probe = (
            min(START_FAILED_PROBE_TIMEOUT_S, max(0.5, remaining))
            if start_failed_since is not None
            else min(probe_timeout, max(1.0, remaining))
        )
        try:
            with opener.open(request, timeout=per_probe) as response:
                status = json.load(response)
            if isinstance(status, dict) and status.get("phase") == "ready":
                return release_artifact(state, status["digest"])
            last = status
        except (OSError, http.client.HTTPException, json.JSONDecodeError) as error:
            last = f"{type(error).__name__}: {error}"
        check_launcher(last)
        now = time.monotonic()
        if now >= next_status_at:
            next_status_at = now + status_poll_interval
            probe = capture("status", "--context", pin, "--group", group, "--json")
            health = None
            if probe["exit"] == 0:
                try:
                    health = json.loads(probe["stdout"]).get("result", {}).get("health")
                except json.JSONDecodeError:
                    health = None
            if health == "StartFailed":
                if start_failed_since is None:
                    start_failed_since = now
                elif now - start_failed_since >= start_failed_grace:
                    raise AssertionError(
                        f"{group} ({addr}) remained in StartFailed for {now - start_failed_since:.1f}s: "
                        f"last={last!r}, diagnostics={diagnostics()!r}"
                    )
            else:
                start_failed_since = None
        sleep_for = min(.05, max(0.0, deadline - time.monotonic()))
        if sleep_for > 0:
            time.sleep(sleep_for)
    raise AssertionError(
        f"{group} ({addr}) failed to become ready within {timeout:.0f}s: "
        f"last={last!r}, diagnostics={diagnostics()!r}"
    )


BUCKET_TOOL_CRED = 7
BUCKET_READER = 0
BUCKET_WRITER = 1
RIGHTS_SLOT = 10


def credential_right(number, access, secret, token="", expiration="never"):
    """One bucket helper key pair as the launcher sends it: a set 7 `kdf` credential document."""
    document = json.dumps({
        "AccessKeyId": access, "SecretAccessKey": secret, "Token": token, "Expiration": expiration,
    }, separators=(",", ":")).encode()
    policy = b"kdf"
    return (((BUCKET_TOOL_CRED << 32) | number).to_bytes(8, "little")
            + len(policy).to_bytes(2, "little") + policy
            + len(document).to_bytes(4, "little") + document)


def check_bucket_tool_env(hirsel, work, objects):
    """Verify bucket_tool takes its key pairs only from its secret-rights pipe and every Exit(2)
    names the refused setting or right."""
    bucket_tool = hirsel.parent / "libexec/hirsel/bucket_tool"
    from_dir = work / "tool-from"
    tool_work = work / "tool-work"
    from_dir.mkdir(exist_ok=True)
    tool_work.mkdir(exist_ok=True)

    def run_tool(extra_env, rights, *args):
        """Runs bucket_tool with `rights` (encoded records) on its pipe, or no pipe for None."""
        from_fd = os.open(from_dir, os.O_RDONLY | os.O_DIRECTORY)
        work_fd = os.open(tool_work, os.O_RDONLY | os.O_DIRECTORY)
        res_parent, res_child = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
        rights_read = None
        env = {**extra_env, "HIRSEL_RESOLVER_INSTANCE": "0" * 32}
        if rights is not None:
            rights_read, rights_write = os.pipe()
            os.write(rights_write, bytes([1]) + b"".join(rights))
            os.close(rights_write)
            env["HIRSEL_SECRET_RIGHTS"] = f"{os.getpid()}:{RIGHTS_SLOT}"
        try:
            res_fd = res_child.fileno()

            def place_fds():
                r_hi = fcntl.fcntl(res_fd, fcntl.F_DUPFD_CLOEXEC, 16)
                f_hi = fcntl.fcntl(from_fd, fcntl.F_DUPFD_CLOEXEC, 16)
                w_hi = fcntl.fcntl(work_fd, fcntl.F_DUPFD_CLOEXEC, 16)
                k_hi = None if rights_read is None else fcntl.fcntl(rights_read, fcntl.F_DUPFD_CLOEXEC, 16)
                os.dup2(r_hi, 4)
                os.dup2(f_hi, 8)
                os.dup2(w_hi, 9)
                if k_hi is not None:
                    os.dup2(k_hi, RIGHTS_SLOT)

            return subprocess.run(
                [bucket_tool, *args],
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                close_fds=False,
                preexec_fn=place_fds,
                check=False,
            )
        finally:
            res_parent.close()
            res_child.close()
            os.close(from_fd)
            os.close(work_fd)
            if rights_read is not None:
                os.close(rights_read)

    def assert_refused(res, expected_name):
        assert res.returncode == 2, f"expected exit 2 for {expected_name}, got {res}"
        lines = [line for line in res.stderr.splitlines() if line.strip()]
        assert len(lines) == 1 and expected_name in lines[0], (
            f"expected one-line stderr naming {expected_name}, got {res.stderr!r}"
        )

    key = KEYS["child"].decode()
    writer = [credential_right(BUCKET_WRITER, "child", key)]
    reader = [credential_right(BUCKET_READER, "child", key)]
    child_base = {
        "PATH": os.environ.get("PATH", ""),
        "TMPDIR": str(work),
        "BUCKET_TOOL_CHILD_ENDPOINT": f"http://127.0.0.1:{objects.server_port}",
        "BUCKET_TOOL_CHILD_REGION": "us-east-1",
        "BUCKET_TOOL_CHILD_BUCKET": "drill",
        "BUCKET_TOOL_CHILD_PREFIX": "children/env-law/",
        "BUCKET_TOOL_CHILD_LEVEL": "bucket",
        "BUCKET_TOOL_SOURCE_PLACE_ENDPOINT": "",
        "BUCKET_TOOL_HOST_STREAM_ENDPOINT": "",
        "BUCKET_TOOL_PLACE_MODE": "",
    }
    # A static writer and a temporary one both reach the Bucket (exits 74 reading the missing
    # inventory, not 2).
    for label, rights in (
        ("static writer", writer),
        ("temporary writer", [credential_right(BUCKET_WRITER, "child", key, "drill-token",
                                               "2099-01-01T00:00:00Z")]),
    ):
        res = run_tool(child_base, rights, "fleet-commit")
        assert res.returncode == 74, f"{label} failed: {res}"

    place_base = {
        "PATH": os.environ.get("PATH", ""),
        "TMPDIR": str(work),
        "BUCKET_TOOL_PLACE_MODE": "place",
        "BUCKET_TOOL_PLACE_ENDPOINT": f"http://127.0.0.1:{objects.server_port}",
        "BUCKET_TOOL_PLACE_REGION": "us-east-1",
        "BUCKET_TOOL_PLACE_BUCKET": "drill",
        "BUCKET_TOOL_PLACE_PREFIX": "place/1/",
        "BUCKET_TOOL_CODE_ENDPOINT": f"http://127.0.0.1:{objects.server_port}",
        "BUCKET_TOOL_CODE_REGION": "us-east-1",
        "BUCKET_TOOL_CODE_BUCKET": "drill",
        "BUCKET_TOOL_CODE_PREFIX": "code/",
        "BUCKET_TOOL_CHECKPOINT_SIGNER": "00" * 32,
        "BUCKET_TOOL_CHECKPOINT_DEPLOYMENT": "dep",
        "BUCKET_TOOL_CHECKPOINT_TENANT": "ten",
    }
    res = run_tool(place_base, reader, "plan-place", "latest", "-", "-")
    assert res.returncode == 1, f"place reader expected Lost (1), got {res}"

    # Every Exit(2) path names the refused setting, right or argument in one line on stderr.
    assert_refused(run_tool(child_base, writer), "verb")
    for missing_key, argv in (
        ("BUCKET_TOOL_CHILD_ENDPOINT", ("fleet-commit",)),
        ("BUCKET_TOOL_CHILD_LEVEL", ("plan-bucket", "latest", "-", "-")),
        ("BUCKET_TOOL_CODE_ENDPOINT", ("plan-place", "latest", "-", "-")),
    ):
        base, rights = (place_base, reader) if missing_key.startswith("BUCKET_TOOL_CODE") else (child_base, writer)
        assert_refused(run_tool({k: v for k, v in base.items() if k != missing_key}, rights, *argv),
                       missing_key)
    # A key pair is never read from the environment: without its right, or with only the
    # other one, the helper refuses.
    legacy = {"BUCKET_TOOL_CHILD_ACCESS": "child", "HIRSEL_CHILD_SECRET": key}
    for rights in (None, [], reader):
        assert_refused(run_tool({**child_base, **legacy}, rights, "fleet-commit"),
                       "credential right writer")
    assert_refused(run_tool(place_base, writer, "plan-place", "latest", "-", "-"),
                   "credential right reader")
    for verb in ("plan-place", "desk-stats"):
        assert_refused(run_tool({**place_base, "BUCKET_TOOL_PLACE_MODE": ""}, reader, verb),
                       "BUCKET_TOOL_PLACE_MODE")
    assert_refused(
        run_tool({**place_base, "BUCKET_TOOL_PLACE_MODE": "bogus"}, reader, "plan-place", "latest", "-", "-"),
        "BUCKET_TOOL_PLACE_MODE",
    )
    assert_refused(
        run_tool({**place_base, "BUCKET_TOOL_CHECKPOINT_SIGNER": "zz"}, reader, "plan-place", "latest", "-", "-"),
        "BUCKET_TOOL_CHECKPOINT_SIGNER",
    )
    assert_refused(
        run_tool(
            {
                **place_base,
                "BUCKET_TOOL_PLACE_MODE": "retired",
                "BUCKET_TOOL_RETIRED_EPOCH": "not-a-u64",
                "BUCKET_TOOL_RETIRED_HOLDER": "00" * 16,
                "BUCKET_TOOL_RETIRED_RECEIPT_DIGEST": "1",
                "BUCKET_TOOL_RETIRED_RECEIPT_LEN": "1",
            },
            reader,
            "plan-place",
            "latest",
            "-",
            "-",
        ),
        "BUCKET_TOOL_RETIRED_EPOCH",
    )


def drill(hirsel, work, recipe, code):
    state = work / "host"
    state.mkdir(mode=0o700)
    pin = work / "context.hcfg"
    env = dict(os.environ, **scratch_xdg(work / "operator-cache", work / "operator"), TMPDIR=str(work))
    env.update(HIRSEL_RESTORE_BUCKET_ACCESS_KEY_ID="child",
               HIRSEL_RESTORE_BUCKET_SECRET_ACCESS_KEY=KEYS["child"].decode(),
               HIRSEL_RESTORE_BUCKET_SESSION_TOKEN="")
    seal_bucket_writer(hirsel, state, env)
    fixture = work / "objects.json"
    fixture.write_text("{}")

    def run(*args, code=0, stdin=None):
        return run_hirsel_json(hirsel, *args, env=env, stdin=stdin, code=code)

    def decide(plan, *, host=False, code=0):
        args = ["--context", pin, "--wait"] if host else []
        decision = 'host_v1.Decision(plan_digest: "{}", verdict: Approve, entries: [])'.format(
            plan["result"]["plan_digest"])
        return run("op", "decide", plan["operation"]["id"], *args, "--decision", "-", "--json", stdin=decision, code=code)

    def retire(name, incarnation):
        plan = run("host", "retire", "--context", pin, "--group", name + "@" + incarnation, "--plan", "--json")
        assert plan["outcome"]["effect"] == "none" and plan["result"]["subject"]["generation"] == incarnation
        assert decide(plan, host=True)["result"]["phase"] == "retired"
        assert run("op", "get", plan["operation"]["id"], "--context", pin, "--json")["result"]["phase"] == "retired"

    def spec(name, addr):
        """A Directory group's registration; its Store is `group_dir(state, name)`."""
        return deploy_fixture(work / ("manifest-" + name), name, addr)

    used_addrs = set()

    def next_address():
        while True:
            addr = address()
            if addr not in used_addrs:
                used_addrs.add(addr)
                return addr

    def write_bytes(addr, image, key, raw_bytes):
        result = json.loads(run("call", image, "--url", f"ws://{addr}/hirsel", '--set', 'place.n_place=1048576',
                                "--set", "cli.call_timeout_ms=10000", "--", "main/write_row", "--arg",
                                json.dumps([key, raw_bytes.hex()])))
        assert result["tag"] == "Returned" and result["value"]["tag"] == "Ok", result

    def write(addr, image, key):
        write_bytes(addr, image, key, bytes([key]) * 100)

    def assert_sealed_target(target, secret_bytes):
        assert (target / "BACKUP").is_file() and not (target / "EXPORT").exists()
        for entry in target.rglob("*"):
            if entry.is_file():
                assert secret_bytes not in entry.read_bytes(), f"plaintext leaked into {entry}"

    sentinel = os.urandom(32)
    with ObjectServer(fixture) as objects:
        check_bucket_tool_env(hirsel, work, objects)
    with ObjectServer(fixture) as objects, launcher(hirsel, state, env) as (host, launcher_log):
        def ready(group, addr):
            return wait_ready(hirsel, state, pin, env, host, launcher_log, group, addr)

        pin_host(state, pin)
        original = group_dir(state, "original")
        old_addr = next_address()
        registration = spec("original", old_addr)
        installed = submit_fixture([str(hirsel), "deploy", "--recipe", recipe, "--code-store", str(code),
                                    "--context", str(pin), *registration, "--wait", "--json"], env=env)
        image = ready("original@" + installed["target"]["incarnation"], old_addr)
        write(old_addr, image, 1)
        write_bytes(old_addr, image, 100, sentinel)
        run("store", "backup", original, work / "held", "--custody", state, code=75)
        backup = work / "online"
        online_line = run("store", "backup", "--state", state, "--group", "original", backup).strip()
        online_parts = online_line.split()
        assert online_parts[0] == "backup" and online_parts[2] == "head" and online_parts[4] == "pointer", online_parts
        assert_sealed_target(backup, sentinel)
        # S3 Law 3: repeated online backup after reply/anchor loss yields the same line and restores the anchor.
        assert run("store", "backup", "--state", state, "--group", "original", backup).strip() == online_line
        anchor_file = state / "backup" / "anchors" / f"{online_parts[1]}.json"
        anchor_before = json.loads(anchor_file.read_bytes())
        anchor_file.unlink()
        assert run("store", "backup", "--state", state, "--group", "original", backup).strip() == online_line
        assert json.loads(anchor_file.read_bytes()) == anchor_before

        child = group_dir(state, "restored")
        new_addr = next_address()
        registration = spec("restored", new_addr)
        plan = run("store", "restore", "--from", backup, "--custody", state, "--target", "latest", "--to", child, "--plan", "--json")
        receipt = decide(plan)
        saved = receipt["result"]
        assert saved["parent"] != saved["child"] and saved["activation"] != "0"
        if image.parent.name == "images":
            run("store", "verify", child, "--release", image)
        else:
            run("store", "verify", child)
        external = work / "receipt.json"
        saved_receipt = json.dumps(receipt)
        external.write_text(saved_receipt)
        adopt = ["host", "adopt", "@" + str(external), "--context", pin, "--as", Path(registration[0]) / "hirsel.hcfg", *registration[1:], "--plan", "--json"]
        external.write_text(json.dumps(dict(receipt, result=dict(saved, child=saved["parent"]))))
        run(*adopt, code=2)
        external.write_text(saved_receipt)
        plan = run(*adopt)
        assert plan["outcome"]["effect"] == "none"
        proof = plan["result"]["recovery"]
        assert all(proof[key] == saved[key] for key in ("child", "parent", "attempt", "boundary",
                                                        "version", "activation", "release_binding"))
        # The Directory restore went into the adopted group's directory, which the plan names
        # relative to the host's state.
        assert Path(state, proof["destination"]) == Path(saved["destination"]), proof["destination"]
        assert plan["result"]["facts"]["stage"] == "creation"
        with socket.socket() as sock:
            assert sock.connect_ex(("127.0.0.1", int(new_addr.rsplit(":", 1)[1]))) != 0
        admission = decide(plan, host=True, code=75)
        assert admission["result"]["facts"]["stage"] == "admission"
        accepted = decide(admission, host=True)
        assert accepted["result"]["phase"] == "installed"
        inc = accepted["target"]["incarnation"]
        assert inc != installed["target"]["incarnation"]
        status = run("status", "--group", "restored@" + inc, "--context", pin, "--json")
        assert status["result"]["store_id"] == proof["child"]
        assert ready("restored@" + inc, new_addr) == image
        sentinel_check = json.loads(run("call", image, "--url", f"ws://{new_addr}/hirsel",
                                        "--set", "place.n_place=1048576",
                                        "--set", "cli.call_timeout_ms=10000", "--",
                                        "main/row_matches", "--arg",
                                        json.dumps([100, sentinel.hex()])))
        assert sentinel_check["tag"] == "Cut" and sentinel_check["complete"] and sentinel_check["value"] is True, sentinel_check
        write(new_addr, image, 2)
        second = work / "second"
        run("store", "backup", "--state", state, "--group", "restored", second)
        assert_sealed_target(second, sentinel)

        profile = work / "bucket.json"
        profile.write_text(json.dumps({
            "location": {"endpoint": f"http://127.0.0.1:{objects.server_port}",
                         "region": "us-east-1", "bucket": "drill", "prefix": "children/adopt/"},
            "level": "primary-copy", "source_place": None, "host_stream": None,
        }))
        profile.chmod(0o600)
        bucket_plan = run("store", "restore", "--from", backup, "--custody", state, "--target", "latest",
                          "--to", "@" + str(profile), "--plan", "--json")
        bucket_receipt = decide(bucket_plan)
        bucket_child = bucket_receipt["result"]["child"]
        assembly = installed["result"]["assembly"]

        def bucket_adopt(name, addr, backing, receipt):
            external.write_text(json.dumps(receipt))
            manifest, *bindings = deploy_fixture(work / ("manifest-" + name), name, addr)
            bindings.extend(["--set", f"deploy.store=@{backing}"])
            return run("host", "adopt", "@" + str(external), "--context", pin,
                       "--as", Path(manifest) / "hirsel.hcfg", *bindings,
                       "--assembly", assembly, "--plan", "--json")

        before = objects.objects.copy()
        held = bucket_adopt("parent-live", next_address(), profile, bucket_receipt)
        admission = decide(held, host=True, code=75)
        refused = decide(admission, host=True, code=1)
        assert refused["result"]["phase"] == "failed"
        assert "parent still has a Catalog owner" in json.dumps(refused)
        assert objects.objects == before

        retire("original", installed["target"]["incarnation"])
        forged = dict(bucket_receipt, result=dict(bucket_receipt["result"], release_binding="00" * 32))
        denied = decide(bucket_adopt("bad-bucket", next_address(), profile, forged), host=True, code=1)
        assert denied["result"]["phase"] == "failed" and objects.objects == before

        bucket_addr = next_address()
        held = bucket_adopt("bucket", bucket_addr, profile, bucket_receipt)
        admission = decide(held, host=True, code=75)
        accepted = decide(admission, host=True)
        bucket_inc = accepted["target"]["incarnation"]
        assert accepted["result"]["phase"] == "installed"
        status = run("status", "--group", "bucket@" + bucket_inc, "--context", pin, "--json")
        assert status["result"]["store_id"] == bucket_child
        assert ready("bucket@" + bucket_inc, bucket_addr) == image
        bucket_sentinel = json.loads(run("call", image, "--url", f"ws://{bucket_addr}/hirsel",
                                         "--set", "place.n_place=1048576",
                                         "--set", "cli.call_timeout_ms=10000", "--",
                                         "main/row_matches", "--arg",
                                         json.dumps([100, sentinel.hex()])))
        assert bucket_sentinel["tag"] == "Cut" and bucket_sentinel["complete"] and bucket_sentinel["value"] is True, bucket_sentinel
        write(bucket_addr, image, 9)

        alternate = work / "alternate-bucket.json"
        alternate.write_bytes(profile.read_bytes())
        alternate.chmod(0o600)
        denied = decide(bucket_adopt("claimed", next_address(), alternate, bucket_receipt), host=True, code=1)
        assert denied["result"]["phase"] == "failed" and "already claimed" in json.dumps(denied), denied
        retire("bucket", bucket_inc)

        retire("restored", inc)
        if image.parent.name == "images":
            run("store", "verify", child, "--release", image)
        else:
            run("store", "verify", child)
        reopened = run("store", "inspect", child)
        assert proof["child"] in reopened
        # A standalone image opens its `--dir live` beneath its cwd; an adopted child keeps its
        # Store in its group directory.
        if image.parent.name == "images":
            check = work / "check-place/live"
            check.parent.mkdir()
        else:
            check = group_dir(state, "check-place")
        final = decide(run("store", "restore", "--from", second, "--custody", state, "--target", "latest", "--to", check, "--plan", "--json"))
        assert final["result"]["parent"] == proof["child"] and int(final["result"]["version"]) > int(proof["version"])
        # Reopen the saved release with the same immutable service and compare both rows.
        if image.parent.name == "images":
            subprocess.run([image, "check-cut"], cwd=check.parent, check=True)
        else:
            check_addr = next_address()
            check_spec = spec("check-place", check_addr)
            external.write_text(json.dumps(final))
            check_plan = run("host", "adopt", "@" + str(external), "--context", pin,
                             "--as", Path(check_spec[0]) / "hirsel.hcfg", *check_spec[1:], "--plan", "--json")
            check_admission = decide(check_plan, host=True, code=75)
            check_accepted = decide(check_admission, host=True)
            check_inc = check_accepted["target"]["incarnation"]
            assert ready("check-place@" + check_inc, check_addr) == image
            for expected_key, present in [(1, True), (2, True), (3, False), (9, False)]:
                reply = json.loads(run("call", image, "--url", f"ws://{check_addr}/hirsel",
                                       "--set", "place.n_place=1048576",
                                       "--set", "cli.call_timeout_ms=10000", "--",
                                       "main/row_matches", "--arg",
                                       json.dumps([expected_key, ("%02x" % expected_key) * 100])))
                assert reply["tag"] == "Cut" and reply["complete"] and reply["value"] is present, (expected_key, reply)
            retire("check-place", check_inc)
        # A different retained selection or a receipt naming another child
        # must fail when the launcher opens the stopped Directory.
        for name, wrong_id in [("wrong-assembly", False), ("wrong-id", True)]:
            bad_store = group_dir(state, name)
            bad_spec = spec(name, next_address())
            bad = decide(run("store", "restore", "--from", second, "--custody", state, "--target", "latest",
                             "--to", bad_store, "--plan", "--json"))
            opts = ["--assembly", "0" * 64]
            if wrong_id:
                bad["result"]["child"] = saved["parent"]
                opts = []
            external.write_text(json.dumps(bad))
            bad_plan = run("host", "adopt", "@" + str(external), "--as", Path(bad_spec[0]) / "hirsel.hcfg", *bad_spec[1:], "--context", pin,
                           *opts, "--plan", "--json")
            denied = decide(bad_plan, host=True, code=1)
            assert denied["result"]["phase"] == "failed", denied
        print("L-A9 host: accepted and wrote to child", proof["child"], "incarnation", inc,
              "second backup version", final["result"]["version"])


if __name__ == "__main__":
    hirsel = (Path(sys.argv[1]) if len(sys.argv) > 1 else Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel").resolve()
    with tempfile.TemporaryDirectory(prefix="host-recovery-", dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT")) as temp:
        work = Path(temp)
        if len(sys.argv) == 4:
            recipe, code = sys.argv[2], Path(sys.argv[3])
        else:
            import shutil
            package = work / "release"
            shutil.copytree("tools/tests/fixtures/store-recovery-release", package)
            code = work / "code"
            args = [hirsel, "build", package, "--entry", "hirsel.ai/recovery_drill@1/main/main",
                    "--emit", "recipe", "--backend", "cranelift", "--code-store", code,
                    "--dir", "live", '--set', 'build.root_limit=2147483648', '--set', 'place.n_place=1048576']
            for grant in ["Net=Listen 127.0.0.0/8 0-65535", "Clock", "Random", "Telemetry", "Tasks", "Process", "Stderr"]:
                args.extend(["--grant", grant])
            recipe = subprocess.check_output(args, text=True, cwd=work).strip()
        assert re.fullmatch("[0-9a-f]{64}", recipe)
        drill(hirsel, work, recipe, code)
