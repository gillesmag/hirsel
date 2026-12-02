#!/usr/bin/env python3
"""Exercise login and durable deployment receipts through the production launcher."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time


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


def law(driver, root):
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
    local = dict(os.environ, XDG_CONFIG_HOME=str(root / "local"), XDG_STATE_HOME=str(root / "ops"))
    remote = dict(local, XDG_CONFIG_HOME=str(root / "remote"))
    unaffiliated = dict(local, XDG_CONFIG_HOME=str(root / "unaffiliated"))
    def run(env, *args, exit_code=0, input=None):
        proc = subprocess.run([driver, *args], env=env, cwd=root, text=True,
                              capture_output=True, timeout=30, input=input)
        assert (proc.returncode == exit_code if exit_code is not None else proc.returncode != 0), (
            args[0], proc.returncode, proc.stderr, proc.stdout)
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
    (annex,) = list((code_store / "annexes").iterdir())
    cached = state / "code" / annex.relative_to(code_store)
    cached.parent.mkdir(parents=True)
    cached.write_bytes(annex.read_bytes())
    annex.unlink()
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        address = f"127.0.0.1:{reservation.getsockname()[1]}"
    settings = root / "host.hcfg"
    settings.write_text(f'host_v1.Host(operator_listen: Some("{address}"), max_places: Some(4))\n')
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
        live = run(local, "host", "pair")
        slot, password = live.split("-")
        wrong = f"{slot}-{(int(password) + 1) % 100_000_000:08d}"
        run(remote, "login", address, "--code", wrong, exit_code=None)
        run(remote, "login", address, "--code", live, exit_code=None)
        saved = Path(remote["XDG_CONFIG_HOME"]) / "hirsel/contexts.json"
        assert not saved.exists(), "wrong or replayed code wrote a context"
        code = run(local, "host", "pair")
        run(remote, "login", address, "--code", code)
        run(remote, "login", address, "--code", code, exit_code=None)
        pin = json.loads(saved.read_text())["entries"][address]
        assert pin["kind"] == "host" and pin["addr"] == address and len(pin["pin"]) == 64
        assert set(pin) == {"kind", "addr", "pin", "authority"}
        run(unaffiliated, "login", address, "--code", code, exit_code=None)
        wrong_pin = root / "wrong-pin.json"
        distrust = json.loads(saved.read_text())
        distrust["entries"][address]["pin"] = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        wrong_pin.write_text(json.dumps(distrust))
        wrong_pin.chmod(0o600)
        pin_failure = run(remote, "ps", "--context", wrong_pin, "--json", exit_code=75)
        assert pin_failure["outcome"]["effect"] == "none", pin_failure
        unaffiliated_query = run(unaffiliated, "ps", "--context", saved, "--json", exit_code=1)
        assert unaffiliated_query["error"]["code"] == "denied", unaffiliated_query
        # Replay the held creation over the other transport. Approving it must sync the
        # remaining objects and leave the exact annex the workstation cannot supply alone.
        for origin, replay, request in [(remote, local, "10" * 16), (local, remote, "20" * 16)]:
            args = [*declare_release(f"group-{request[:2]}"), "--request-id", request]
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

        (body,) = list((code_store / "bodies").iterdir())
        data = bytearray(body.read_bytes())
        data[-1] ^= 1
        body.chmod(0o600)
        body.write_bytes(data)
        held = run(local, *declare_release("corrupt-closure"), "--request-id", "30" * 16)
        invalid = decide(remote, held, "Approve", 1)
        assert invalid["outcome"] == {"kind": "Failed", "effect": "none", "phase": "failed"}, invalid
        assert invalid["result"]["class"] == "invalid", invalid
        assert invalid["result"]["detail"] == f"admission exchange: Hash({body.name})", invalid


if __name__ == "__main__":
    driver = (Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel").resolve()
    with tempfile.TemporaryDirectory(dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT")) as work:
        law(driver, Path(work).resolve())
