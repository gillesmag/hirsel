"""L-A9. Back up a serving Place, admit its restored child, and write through it."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tempfile
import time
from urllib.request import urlopen

from store_archive_server import ArchiveServer, KEYS

sys.path.insert(0, str(Path("core/tools").resolve()))
from operator_fixture import deploy_fixture, listening, pin_host, submit_fixture
from tools.tests._support.harness import free_address as address, run_hirsel_json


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


@contextmanager
def launcher(hirsel, state, env):
    command = [hirsel, "dev", "launcher", "--control", state / "launcher.sock",
               "--state", state, "--operator-listen", state / "operator.sock",
               "--set", "host.max_places=4", "--set", "host.bucket.cred=sealed:restored_bucket"]
    platform_host = hirsel.parent / "libexec/hirsel/platform_main"
    if platform_host.is_file():
        command.extend(["--platform-host", platform_host])
    host = subprocess.Popen(command, env=env)
    try:
        start = time.monotonic()
        while not listening(state / "operator.sock"):
            assert host.poll() is None and time.monotonic() - start < 60
            time.sleep(.05)
        yield
    finally:
        if host.poll() is None:
            assert subprocess.check_output(["ps", "-o", "comm=", "-p", str(host.pid)], text=True).strip() == "hirsel"
            host.terminate()
        host.wait(timeout=15)


def drill(hirsel, work, recipe, code):
    state = work / "host"
    state.mkdir(mode=0o700)
    pin = work / "context.hcfg"
    env = dict(os.environ, XDG_STATE_HOME=str(work / "operator"), TMPDIR=str(work))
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

    def spec(name, addr, store):
        path = work / ("manifest-" + name)
        store.parent.mkdir(exist_ok=True)
        return deploy_fixture(path, name, addr, store, store.parent)

    def ready(name, addr):
        last = None
        start = time.monotonic()
        while time.monotonic() - start < 60:
            try:
                with urlopen("http://" + addr + "/hirsel/status", timeout=2) as response:
                    status = json.load(response)
                    if status["phase"] == "ready":
                        return state / "objects/images" / status["digest"]
                    last = status
            except OSError as error:
                last = str(error)
            time.sleep(.05)
        status = run("status", "--context", pin, "--group", name, "--json")
        logs = subprocess.run([hirsel, "logs", "--context", pin, "--group", name, "--json"],
                              env=env, text=True, capture_output=True).stdout
        raise AssertionError(f"{addr} failed to become ready: {last!r}, {status!r}, {logs!r}")

    def write(addr, image, key):
        result = json.loads(run("call", image, "--url", f"ws://{addr}/hirsel", '--set', 'place.n_place=1048576',
                                "--set", "cli.call_timeout_ms=10000", "--", "main/write_row", "--arg",
                                json.dumps([key, ("%02x" % key) * 100])))
        assert result["tag"] == "Returned" and result["value"]["tag"] == "Ok", result

    with ArchiveServer(fixture) as objects, launcher(hirsel, state, env):
        pin_host(state, pin)
        original = work / "original/live"
        old_addr = address()
        registration = spec("original", old_addr, original)
        original.mkdir()
        installed = submit_fixture([str(hirsel), "deploy", "--recipe", recipe, "--code-store", str(code),
                                    "--context", str(pin), *registration, "--wait", "--json"], env=env)
        image = ready("original", old_addr)
        write(old_addr, image, 1)
        run("store", "backup", original, work / "held", code=75)
        backup = work / "online"
        run("store", "backup", "--state", state, "--group", "original", backup)
        child = work / "restored/live"
        new_addr = address()
        registration = spec("restored", new_addr, child)
        plan = run("store", "restore", "--from", backup, "--target", "latest", "--to", child, "--plan", "--json")
        receipt = decide(plan)
        saved = receipt["result"]
        assert saved["parent"] != saved["child"] and saved["activation"] != "0"
        run("store", "verify", child, "--release", image)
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
        assert all(proof[key] == saved[key] for key in ("child", "parent", "destination", "attempt", "boundary",
                                                        "version", "activation", "release_binding"))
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
        assert ready("restored", new_addr) == image
        write(new_addr, image, 2)
        second = work / "second"
        run("store", "backup", "--state", state, "--group", "restored", second)

        profile = work / "bucket.json"
        profile.write_text(json.dumps({
            "location": {"endpoint": f"http://127.0.0.1:{objects.server_port}",
                         "region": "us-east-1", "bucket": "drill", "prefix": "children/adopt/"},
            "level": "primary-copy", "source_place": None, "host_stream": None,
        }))
        profile.chmod(0o600)
        bucket_plan = run("store", "restore", "--from", backup, "--target", "latest",
                          "--to", "@" + str(profile), "--plan", "--json")
        bucket_receipt = decide(bucket_plan)
        bucket_child = bucket_receipt["result"]["child"]
        assembly = installed["result"]["assembly"]

        def bucket_adopt(name, addr, backing, receipt):
            external.write_text(json.dumps(receipt))
            workdir = work / name
            (workdir / "live").mkdir(parents=True)
            manifest, *bindings = deploy_fixture(work / ("manifest-" + name), name, addr,
                                                 "@" + str(backing), workdir)
            return run("host", "adopt", "@" + str(external), "--context", pin,
                       "--as", Path(manifest) / "hirsel.hcfg", *bindings,
                       "--assembly", assembly, "--plan", "--json")

        before = objects.objects.copy()
        held = bucket_adopt("parent-live", address(), profile, bucket_receipt)
        admission = decide(held, host=True, code=75)
        refused = decide(admission, host=True, code=1)
        assert refused["result"]["phase"] == "failed"
        assert "parent still has a Catalog owner" in json.dumps(refused)
        assert objects.objects == before

        retire("original", installed["target"]["incarnation"])
        forged = dict(bucket_receipt, result=dict(bucket_receipt["result"], release_binding="00" * 32))
        denied = decide(bucket_adopt("bad-bucket", address(), profile, forged), host=True, code=1)
        assert denied["result"]["phase"] == "failed" and objects.objects == before

        bucket_addr = address()
        held = bucket_adopt("bucket", bucket_addr, profile, bucket_receipt)
        admission = decide(held, host=True, code=75)
        accepted = decide(admission, host=True)
        bucket_inc = accepted["target"]["incarnation"]
        assert accepted["result"]["phase"] == "installed"
        status = run("status", "--group", "bucket@" + bucket_inc, "--context", pin, "--json")
        assert status["result"]["store_id"] == bucket_child
        assert ready("bucket", bucket_addr) == image
        write(bucket_addr, image, 9)

        alternate = work / "alternate-bucket.json"
        alternate.write_bytes(profile.read_bytes())
        alternate.chmod(0o600)
        denied = decide(bucket_adopt("claimed", address(), alternate, bucket_receipt), host=True, code=1)
        assert denied["result"]["phase"] == "failed" and "already claimed" in json.dumps(denied), denied
        retire("bucket", bucket_inc)

        retire("restored", inc)
        run("store", "verify", child, "--release", image)
        reopened = run("store", "inspect", child)
        assert proof["child"] in reopened
        check = work / "check-place/live"
        check.parent.mkdir()
        final = decide(run("store", "restore", "--from", second, "--target", "latest", "--to", check, "--plan", "--json"))
        assert final["result"]["parent"] == proof["child"] and int(final["result"]["version"]) > int(proof["version"])
        # Reopen the saved image with the same immutable service and compare both rows.
        subprocess.run([image, "check-cut"], cwd=check.parent, check=True)
        # A different retained selection or a receipt naming another child
        # must fail when the launcher opens the stopped Directory.
        for name, wrong_id in [("wrong-assembly", False), ("wrong-id", True)]:
            bad_store = work / name / "live"
            bad_spec = spec(name, address(), bad_store)
            bad = decide(run("store", "restore", "--from", second, "--target", "latest",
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
