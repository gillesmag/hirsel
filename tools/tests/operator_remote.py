#!/usr/bin/env python3
"""Exercise login, deployment receipts and lifecycle conformance through the launcher."""
import base64
from contextlib import contextmanager
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen

sys.path.insert(0, str(Path("core/tools").resolve()))
from scratch_xdg import scratch_xdg

# The ledger fixture's releases, built by `//:operator-remote-releases`.
RELEASES = Path(os.environ["HIRSEL_OPERATOR_RELEASES"])


@contextmanager
def running(args, log, cwd, env):
    with log.open("wb") as diagnostics, subprocess.Popen(
        args, cwd=cwd, env=env, stdout=diagnostics, stderr=diagnostics
    ) as process:
        try:
            yield process
        finally:
            if process.poll() is None:
                process.terminate()
            process.wait(timeout=15)


def law(driver, root, fault_runtime=None):
    state = root / "host"
    state.mkdir(mode=0o700)
    app = root / "source"

    def declare_release(name):
        directory = root / name
        directory.mkdir()
        (directory / "hirsel.hcfg").write_text(
            f'pkg_v1.Package(name: "local/{name}", version: "1.0.0", min_hirsel: "0.4.4", '
            'charge: ChargeV1, sources: [], dependencies: [], program: Some(Program()), '
            'deploy: Some(Deploy(places: [])))\n'
        )
        return ["deploy", directory, "--set", "deploy.trusted=true", "--recipe", recipe,
                "--code-store", code_store, "--plan", "--json"]
    # Start from the compiler store the release build left, so assembling a
    # ledger release at `op decide` links objects that are already compiled.
    for built, scratch in (("cache", "ops-cache"), ("state", "ops")):
        shutil.copytree(RELEASES / built, root / scratch)
        subprocess.run(["chmod", "-R", "u+w", root / scratch], check=True)
    local = dict(os.environ, XDG_CONFIG_HOME=str(root / "local"), **scratch_xdg(root / "ops-cache", root / "ops"))
    remote = dict(local, XDG_CONFIG_HOME=str(root / "remote"))
    unaffiliated = dict(local, XDG_CONFIG_HOME=str(root / "unaffiliated"))
    def run(env, *args, exit_code=0, input=None, timeout=30, error=None):
        proc = subprocess.run([driver, *args], env=env, cwd=root, text=True,
                              capture_output=True, timeout=timeout, input=input)
        codes = exit_code if isinstance(exit_code, tuple) else (exit_code,)
        assert (proc.returncode in codes if exit_code is not None else proc.returncode != 0), (
            args[0], proc.returncode, proc.stderr, proc.stdout)
        if error is not None:
            assert error in proc.stderr, (args, proc.stderr)
        return json.loads(proc.stdout) if "--json" in args else proc.stdout.strip()

    def decide(env, receipt, verdict, exit_code):
        digest = receipt["result"]["plan_digest"]
        doc = f'host_v1.Decision(plan_digest: "{digest}", verdict: {verdict}, entries: [])'
        return run(env, "op", "decide", receipt["operation"]["id"], "--decision", "-",
                   "--wait=25s", "--json", input=doc, exit_code=exit_code)

    run(local, "new", app)
    run(local, "lock", app)
    code_store = root / "code"
    recipe = run(local, "build", app, "--backend", "cranelift", "--emit", "recipe",
                 "--code-store", code_store)
    (body,) = list((code_store / "bodies").iterdir())
    cached = state / "code" / body.relative_to(code_store)
    cached.parent.mkdir(parents=True)
    cached.write_bytes(body.read_bytes())
    body.unlink()
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        address = f"127.0.0.1:{reservation.getsockname()[1]}"
    settings = root / "host.hcfg"
    settings.write_text(f'host_v1.Host(operator_listen: Some("{address}"), max_places: Some(4), idle_ms: Some(1500))\n')
    command = [driver, "dev", "launcher", "--state", state, "--control", state / "launcher.sock",
               "--operator-listen", state / "operator.sock", "--settings", settings]
    with running(command, root / "host.log", root, local) as host:
        deadline = time.monotonic() + 30
        while True:
            if (state / "operator.sock").exists():
                probe = subprocess.run([driver, "login", state, "--local"], env=local,
                                       capture_output=True, timeout=10)
                if probe.returncode == 0:
                    break
            assert host.poll() is None and time.monotonic() < deadline, (root / "host.log").read_text()
            time.sleep(.05)
        run(local, "host", "pair", exit_code=None)
        invite = root / "operator.invite"
        assert not run(local, "host", "pair", invite)
        assert invite.stat().st_mode & 0o777 == 0o600
        original = invite.read_bytes()
        invite.write_bytes(original[:-1] + bytes([original[-1] ^ 1]))
        run(remote, "login", address, "--invitation", invite, exit_code=None)
        invite.write_bytes(original)
        run(remote, "login", address, "--invitation", invite, exit_code=None)
        saved = Path(remote["XDG_CONFIG_HOME"]) / "hirsel/contexts.json"
        assert not saved.exists(), "tampered or replayed invitation wrote a context"
        invite.unlink()
        assert not run(local, "host", "pair", invite)
        replay = root / "operator.replay"
        shutil.copyfile(invite, replay)
        replay.chmod(0o600)
        run(remote, "login", address, "--invitation", invite)
        assert not invite.exists(), "saved context left the consumed invitation on disk"
        run(remote, "login", address, "--invitation", replay, exit_code=None)
        pin = json.loads(saved.read_text())["entries"][address]
        assert pin["kind"] == "host" and pin["addr"] == address and len(pin["pin"]) == 64
        assert set(pin) == {"kind", "addr", "pin", "authority"}
        run(unaffiliated, "login", address, "--invitation", replay, exit_code=None)
        wrong_pin = root / "wrong-pin.json"
        distrust = json.loads(saved.read_text())
        distrust["entries"][address]["pin"] = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        wrong_pin.write_text(json.dumps(distrust))
        wrong_pin.chmod(0o600)
        pin_failure = run(remote, "ps", "--context", wrong_pin, "--json", exit_code=75)
        assert pin_failure["outcome"]["effect"] == "none", pin_failure
        unaffiliated_query = run(unaffiliated, "ps", "--context", saved, "--json", exit_code=1)
        assert unaffiliated_query["error"]["code"] == "denied", unaffiliated_query
        # Replay the held creation over the other transport with its packed body
        # available only in the host's code store.
        for origin, replay, request in [(remote, local, "10" * 16), (local, remote, "20" * 16)]:
            args = [*declare_release(f"group_{request[:2]}"), "--request-id", request]
            first = run(origin, *args)
            assert first["outcome"]["kind"] == "Planned", first
            assert first["operation"]["request_id"] == request, first
            assert first["result"]["facts"]["stage"] == "creation", first
            repeated = run(replay, *args)
            assert repeated["operation"] == first["operation"], repeated
            assert repeated["result"] == first["result"], repeated
            get = ["op", "get", first["operation"]["id"], "--json"]
            admitted = decide(replay, repeated, "Approve", 75)
            assert admitted["outcome"]["kind"] == "AwaitDecision", admitted
            assert admitted["result"]["facts"]["stage"] == "admission", admitted
            assert admitted["result"]["facts"]["root"] == recipe, admitted
            assert run(origin, *get)["result"] == run(replay, *get)["result"]
            terminal = decide(origin, admitted, "Refuse", 1)
            assert terminal["outcome"]["kind"] == "Failed", terminal
            assert terminal["result"]["class"] == "denied", terminal
            assert run(origin, *get)["result"] == run(replay, *get)["result"] == terminal["result"]

        data = bytearray(cached.read_bytes())
        cached.unlink()
        data[-1] ^= 1
        body.write_bytes(data)
        held = run(local, *declare_release("corrupt_closure"), "--request-id", "30" * 16)
        invalid = decide(remote, held, "Approve", 1)
        assert invalid["outcome"] == {"kind": "Failed", "effect": "none", "phase": "failed"}, invalid
        assert invalid["result"]["class"] == "invalid_input", invalid
        assert invalid["result"]["detail"] == f"admission exchange: Hash({body.name})", invalid

        lifecycle(root, local, remote, run, host, fault_runtime)
        keys = run(local, "host", "operators", "--json")["result"]["keys"]
        fingerprint, = keys
        assert len(fingerprint) == 64 and len(bytes.fromhex(fingerprint)) == 32
        revoked = run(local, "host", "operators", "revoke", fingerprint, "--json")["result"]
        assert revoked == {"revoked": fingerprint}, revoked
        assert run(local, "host", "operators", "--json")["result"] == {"keys": []}
        denied = run(remote, "ps", "--json", exit_code=1)
        assert denied["error"]["code"] == "denied", denied


def lifecycle(root, local, remote, run, host, fault_runtime):
    name = "ledger"
    app = root / name
    fixture = Path(__file__).resolve().parent / "fixtures/operator-lifecycle"
    app.mkdir()
    manifest = app / "hirsel.hcfg"
    shutil.copyfile(fixture / "place.hcfg", manifest)
    source = app / "main.hirsel"
    source.write_text((fixture / "place.hirsel").read_text())
    run(local, "lock", app)
    if fault_runtime is not None:
        image = root / "local-law-client"
        # `build` links the archive into a standalone executable; `run` starts a development slab.
        run(local, "build", app, "--backend", "cranelift", "--runtime", fault_runtime,
            "--debug-lines", "on", "--output", image, timeout=300)
        assert has_fault_hooks(image), "local --runtime did not select the law archive"
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        address = f"127.0.0.1:{reservation.getsockname()[1]}"
    origin = f"http://{address}"
    bindings = [
        "--set", "deploy.trusted=true",
        "--set", f"deploy.listen={address}",
    ]
    recipes = {int(v): recipe for v, recipe in json.loads((RELEASES / "recipes.json").read_text()).items()}
    stores = {}
    for version in recipes:
        stores[version] = root / f"ledger-code-{version}"
        shutil.copytree(RELEASES / f"code-{version}", stores[version])
    trace = []
    store_id = None
    # An activation is the Store version an install commits at (`v = head + 1`), so writes
    # between installs skip numbers. The model counts installs: each newly seen activation
    # must exceed every earlier one and becomes the next ordinal.
    ordinals = {0: 0}

    def ordinal(activation):
        if activation not in ordinals:
            assert activation > max(ordinals), (activation, ordinals)
            ordinals[activation] = len(ordinals)
        return ordinals[activation]
    ready_bindings = {}

    def call(entry, *args):
        response = run(local, "call", "--url", f"ws://{address}/hirsel", "--", f"main/{entry}", *args)
        return json.loads(response)

    def observe(verb, op, reply, predecessor=0):
        nonlocal store_id
        groups = run(local, "ps", "--json")["result"]["groups"]
        row = next((row for row in groups if row["group"] == name), None)
        activation, release, rows = 0, 0, []
        if row is not None:
            status = run(local, "status", "--group", name, "--json")["result"]
            activation = int(status["activation"])
            release = next(v for v, recipe in recipes.items() if recipe == status["recipe"])
            bound = ready_bindings.get(release)
            deadline = time.monotonic() + 25
            while True:
                try:
                    with urlopen(origin + "/hirsel/status", timeout=1) as f:
                        ready = json.load(f)
                    binding = ready["release"]
                    if ready["phase"] == "ready" and binding and (
                        binding == bound if bound else binding not in ready_bindings.values()
                    ):
                        ready_bindings[release] = binding
                        break
                except OSError:
                    pass
                assert host.poll() is None and time.monotonic() < deadline, status
                time.sleep(.05)
            if store_id is None:
                store_id = status["store_id"]
                assert store_id
            assert status["store_id"] == store_id, status
            cut = call("rows")
            assert cut["tag"] == "Cut" and cut["complete"], cut
            rows = [f"{row['key']}:{row['value']['value']}"
                    for row in sorted(cut["rows"], key=lambda row: row["key"])]
        else:
            with socket.socket() as probe:
                probe.settimeout(1)
                assert probe.connect_ex(("127.0.0.1", int(address.split(":")[1]))) != 0
        trace.append(dict(command=dict(verb=verb, operation=op),
                          observation=dict(reply=reply, predecessor=ordinal(predecessor),
                                           activation=ordinal(activation), release=release,
                                           rows=rows)))
        return activation

    def request(op):
        return f"{64 + op:02x}" * 16

    def plan(op, *command):
        saved = root / f"plan-{op}.json"
        args = [*command, "--request-id", request(op), "--plan", "--json"]
        reply = run(local, *args, "--plan-out", saved)
        assert reply["outcome"]["effect"] == "none", reply
        assert reply["operation"]["request_id"] == request(op), reply
        predecessor = int(reply["result"]["subject"]["predecessor"] or 0)
        observe("plan", op, reply["outcome"]["kind"].lower(), predecessor)
        assert json.loads(saved.read_text()) == reply, saved
        inspected = run(local, "op", "inspect", "@" + str(saved), "--json")
        assert inspected["operation"]["id"] == reply["operation"]["id"], inspected
        assert inspected["result"]["plan_digest"] == reply["result"]["plan_digest"], inspected
        observe("save", op, "saved", int(inspected["result"]["subject"]["predecessor"] or 0))
        return args, reply, saved

    def deploy(version):
        return ["deploy", app, "--recipe", recipes[version], "--code-store", stores[version],
                *bindings]

    def apply(op, planned, *, lost=False, stale=False):
        _, receipt, saved = planned
        operation = receipt["operation"]["id"]
        stages = set()
        command = ["op", "decide", "@" + str(saved), "--wait", "--json"]
        while True:
            stage = receipt["result"]["facts"]["stage"]
            assert stage not in stages, receipt
            stages.add(stage)
            digest = receipt["result"]["plan_digest"]
            doc = f'host_v1.Decision(plan_digest: "{digest}", verdict: Approve, entries: [])'
            args = [*command, "--decision", "-"]
            try:
                result = run(remote, *args, input=doc, exit_code=1 if stale else (0, 75),
                             timeout=120)
            except subprocess.TimeoutExpired as error:
                error.add_note((root / "host.log").read_text()[-8192:])
                raise
            assert result["operation"]["id"] == operation, result
            if result["outcome"]["kind"] != "AwaitDecision":
                if lost:
                    # The decision that ends the request loses its reply; `retry` recovers it.
                    observe("lose reply", op, "lost")
                    return
                assert result["outcome"]["kind"] == ("Failed" if stale else "Completed"), (
                    result, (root / "host.log").read_text()[-8192:])
                terminal = result["result"]
                activation = observe("apply", op, terminal.get("class", terminal["phase"]))
                if terminal["phase"] == "installed":
                    assert int(terminal["activation"]) == activation, result
                return
            receipt = result
            command = ["op", "decide", operation, "--wait", "--json"]

    def retry(op, planned):
        args, original, saved = planned
        replayed = run(remote, *args)
        assert replayed["operation"]["id"] == original["operation"]["id"], replayed
        observed = run(local, "op", "get", "@" + str(saved), "--json")
        assert replayed["result"] == observed["result"], (replayed, observed)
        assert observed["result"]["request"] == request(op), observed
        activation = observe("retry", op, observed["result"]["phase"])
        assert observed["result"]["activation"] == str(activation), observed

    def write(version):
        result = call("put", "--arg", str(version))
        assert result["tag"] == "Returned" and result["value"] == {"tag": "Ok", "value": version}, result
        observe("write", version, "acknowledged")

    stale = plan(1, *deploy(1))
    apply(0, plan(0, *deploy(1)))
    if fault_runtime is not None:
        key = bytes.fromhex(recipes[1].removeprefix("sha256:"))
        assemblies = [p.read_bytes() for p in (root / "host/objects/assemblies").iterdir()
                      if not p.name.startswith(".tmp")]
        record, = (body for body in assemblies if len(body) == 145 and body[:32] == key)
        assert record[-1] == 0, "the ledger's Stdin grant selects a dedicated executable"
        digest = record[64:96].hex()
        images = root / "host/objects/images"
        image, = (p for p in images.iterdir() if p.name.removeprefix("sha256:") == digest)
        assert sha256(image.read_bytes()).hexdigest() == digest
        assert not has_fault_hooks(image), "hosted deploy selected a law runtime"
        fault_upgrade = Request(origin + "/hirsel/fault-controller", headers={
            "Connection": "Upgrade",
            "Upgrade": "websocket",
            "Sec-WebSocket-Version": "13",
            "Sec-WebSocket-Key": base64.b64encode(b"the sample nonce").decode("ascii"),
            "Sec-WebSocket-Protocol": "hirsel.16",
        })
        try:
            urlopen(fault_upgrade, timeout=5).close()
        except HTTPError as refused:
            assert refused.code == 404, refused
        else:
            raise AssertionError("the public Place accepted a private controller request")
        run(local, "call", "--url", f"ws://{address}/hirsel", "--", "main/hirsel_fault_controller",
            exit_code=None, error="the Place has no entry `main/hirsel_fault_controller`")
    apply(1, stale, stale=True)
    write(1)
    upgrade = plan(2, *deploy(2))
    apply(2, upgrade, lost=True)
    assert trace[-1]["command"]["verb"] == "lose reply", trace
    retry(2, upgrade)
    write(2)

    # Rollback resolves the retained activation through a local host context.
    (root / "hirsel.hcfg").write_text(manifest.read_text())
    rollback = plan(3, "rollback", "1", "--group", name, *bindings)
    apply(3, rollback)
    model = root / "operator-lifecycle"
    model.mkdir()
    for filename in ("hirsel.hcfg", "main.hirsel"):
        shutil.copyfile(fixture / filename, model / filename)
    run(local, "run", model, "--backend", "cranelift", input=json.dumps(trace), timeout=120)
    print(f"operator lifecycle: {len(trace)} checked observations", flush=True)


def has_fault_hooks(image):
    symbols = subprocess.check_output(["readelf", "--wide", "--symbols", image], text=True)
    return any("hirsel_test_platform" in row and "fault" in row for row in symbols.splitlines())


if __name__ == "__main__":
    driver = (Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel").resolve()
    with tempfile.TemporaryDirectory(dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT")) as work:
        runtime = os.environ.get("HIRSEL_DEV_FAULT_RUNTIME")
        law(driver, Path(work).resolve(), Path(runtime).resolve() if runtime else None)
