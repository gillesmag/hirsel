"""Deploy the known release of a private test host through the installed operator CLI."""
import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import time

from scratch_xdg import scratch_xdg


def listening(operator):
    with socket.socket(socket.AF_UNIX) as peer:
        try:
            peer.connect(str(operator))
            return True
        except OSError:
            return False


# The v6 assembly record (AssemblyRecord::encode): four digests, recipe_len (u64 LE),
# decoded_bytes (u64 LE), then the mode byte (0 Dedicated, 1 recording, 2 Packed) last.
RECORD_DIGEST = slice(64, 96)
RECORD_MODE = 144
RECORD_LEN = RECORD_MODE + 1


def release_artifact(state, digest):
    """Locate the assembled Dedicated executable or Packed module matching `digest`."""
    state = Path(state)
    image = state / "objects/images" / digest
    if image.is_file():
        return image
    target = bytes.fromhex(digest)
    assemblies = state / "objects/assemblies"
    if assemblies.is_dir():
        for entry in sorted(assemblies.iterdir()):
            if entry.name.startswith(".tmp") or not entry.is_file():
                continue
            raw = entry.read_bytes()
            if len(raw) == RECORD_LEN and raw[RECORD_DIGEST] == target and raw[RECORD_MODE] == 2:
                module = state / "objects/modules" / entry.name
                if module.is_file():
                    return module
    return image


def pin_host(state, path):
    """The fixture started this host and owns its private state directory."""
    with socket.socket(socket.AF_UNIX) as peer:
        peer.connect(str(state / "operator.sock"))
        peer.sendall(struct.pack("<II", 4, 10))  # Identify
        with peer.makefile("rb") as reply:
            if struct.unpack("<I", reply.read(4))[0] != 20:
                raise ValueError("invalid host identification")
            tag, hi, lo = struct.unpack("<IQQ", reply.read(20))
            if tag != 9:
                raise ValueError("expected catalog identity")
    authority = f"{hi:016x}{lo:016x}"
    path.write_text(json.dumps({"active": "job", "entries": {"job": {
        "kind": "local", "state": str(state), "authority": authority,
    }}}) + "\n")
    os.chmod(path, 0o600)
    return authority


def group_dir(state, name):
    """Group `name`'s directory on the host whose state is `state` (launch.md "Group
    directories"): its children's cwd and its local Store. Each of a-z, 0-9, - and _ stays;
    every other byte is = and two lowercase hex digits."""
    leaf = "".join(chr(b) if chr(b) in "abcdefghijklmnopqrstuvwxyz0123456789-_" else f"={b:02x}"
                   for b in name.encode())
    return Path(state) / "groups" / leaf


def deploy_fixture(directory, name, address, recording=False, front=None):
    """Declare the fixture's release and select host bindings needed for its observations.
    The group's Store is its group directory, `group_dir(state, name)`, and a recorded
    group's tapes are its `recordings/<ID hex>.tape`."""
    directory.mkdir(exist_ok=True, parents=True)
    serve = f", serve: Some([{front}])" if front else ""
    keep = ", keep: Some(Keep(recordings_days: Some(30)))" if recording else ""
    (directory / "hirsel.hcfg").write_text(
        f'pkg_v1.Package(name: {json.dumps("local/" + name)}, version: "1.0.0", min_hirsel: "0.4.4", '
        'charge: ChargeV1, sources: [], dependencies: [], program: Some(Program()), '
        f'deploy: Some(Deploy(places: []{serve}{keep})))\n')
    bindings = ["--set", "deploy.trusted=true", "--set", f"deploy.listen={address}"]
    return [str(directory), *bindings]


def submit_fixture(command, *, run=subprocess.run, placed=True, exit=0, **kwargs):
    """Approve only this fixture's creation and first-release admission. `exit`
    is the status the last command must return.

    A genesis on a Fleet bucket host opens no Store until the controller places
    its group, so its install is not committed before then. With `placed`
    false the admission is not waited on: this returns once the host holds the
    admitted request awaiting its Store."""
    context = command[command.index("--context") + 1]
    pin = Path(context)
    kwargs.setdefault("env", dict(os.environ, **scratch_xdg(pin.parent / "operator-cache", pin.parent / "operator-state")))
    result = run(command, capture_output=True, text=True, **kwargs)
    output = json.loads(result.stdout)
    seen = set()
    while result.returncode == 75 and output["outcome"]["kind"] == "AwaitDecision":
        plan = output["result"]
        facts = plan["facts"]
        stage = facts["stage"]
        if stage in seen or stage not in ("creation", "admission"):
            raise AssertionError(f"unexpected hold: {plan}")
        if stage == "admission" and (facts["root"] != command[command.index("--recipe") + 1]
                                     or facts["approvals"] is not None):
            raise AssertionError(f"unexpected genesis admission: {plan}")
        seen.add(stage)
        doc = f'host_v1.Decision(plan_digest: "{plan["plan_digest"]}", verdict: Approve, entries: [])'
        operation = output["operation"]["id"]
        wait = ["--wait"] if placed or stage != "admission" else []
        result = run([command[0], "op", "decide", operation, "--context", context, "--decision", "-",
                      "--json", *wait], input=doc, capture_output=True, text=True, **kwargs)
        output = json.loads(result.stdout)
        if not wait and not result.returncode:
            deadline = time.monotonic() + 600
            while output["outcome"].get("effect") != "awaiting_store":
                if (output["outcome"]["kind"] not in ("Accepted", "Observed")
                        or output["result"].get("phase") in ("failed", "installed")):
                    raise AssertionError(f"admission did not await its Store: {output}")
                if time.monotonic() > deadline:
                    raise AssertionError(f"admission still not awaiting its Store: {output}")
                time.sleep(.05)
                result = run([command[0], "op", "get", operation, "--context", context, "--json"],
                             capture_output=True, text=True, **kwargs)
                output = json.loads(result.stdout)
    if result.returncode != exit:
        raise AssertionError(f"operator returned {result.returncode}: {output}\n{result.stderr}")
    return output

def check_deploy_plans(command):
    pin = Path(command[command.index("--context") + 1])
    check_stack_plan(command[0], pin, command[command.index("--recipe") + 1],
                     command[command.index("--code-store") + 1], pin.parent)
    state = pin.parent / "operator-state"
    env = dict(os.environ, **scratch_xdg(pin.parent / "operator-cache", state))
    def call(args, code, **kwargs):
        result = subprocess.run(args, env=env, capture_output=True, text=True, **kwargs)
        assert result.returncode == code, (result.stdout, result.stderr)
        return json.loads(result.stdout), result.stderr
    plan, log = call([*command, "--plan"], 0)
    assert plan["contract"] == "plan" and plan["outcome"]["effect"] == "none", plan
    operation = plan["operation"]["id"]
    assert operation in log and plan["result"]["facts"]["stage"] == "creation"
    receipt = state / "hirsel/operations" / (operation.replace("/", "-") + ".json")
    assert json.loads(receipt.read_text())["intent_digest"] == plan["result"]["intent_digest"]
    args = [command[0], "op", "get", operation, "--context", str(pin), "--json"]
    held, _ = call([*args, "--wait"], 75)
    assert held["outcome"]["kind"] == "AwaitDecision", held
    decide = [command[0], "op", "decide", operation, "--context", str(pin), "--json"]
    required, _ = call(decide, 75, start_new_session=True)
    assert required["error"]["code"] == "decision_input_required" and required["outcome"]["effect"] == "none"
    doc = f'host_v1.Decision(plan_digest: "{plan["result"]["plan_digest"]}", verdict: Refuse, entries: [])'
    refused, _ = call([*decide, "--decision", "-", "--wait"], 1, input=doc)
    assert refused["result"]["phase"] == "failed", refused
    observed, _ = call(args, 0)
    assert observed["result"]["phase"] == "failed", observed


def check_stack_plan(compiler, pin, recipe, code_store, work):
    """The CLI sends both checked roots to the pinned host and opens only the ready child."""
    stack = work / "stack"
    stack.mkdir()
    def member(name, readiness):
        package = (f'Package(name: "local/{name}", version: "1.0.0", min_hirsel: "0.4.4", '
                   'charge: ChargeV1, sources: [], dependencies: [], program: Some(Program()), '
                   f'deploy: Some(Deploy(places: []{readiness})))')
        return f'("{name}", StackMember(role: Root, recipe: Some("{recipe}"), package: {package}))'
    control = member("control", ', readiness: Some([Healthy("media")])')
    media = member("media", ', serve: Some([Http(["media.example.org"]), Turn(["turn.example.org"], 14400)])')
    (stack / "hirsel.hcfg").write_text(f'pkg_v1.Stack(members: [{control}, {media}])\n')
    env = dict(os.environ, **scratch_xdg(work / "operator-cache", work / "operator-state"))
    command = [compiler, "deploy", str(stack), "--context", str(pin), "--code-store", str(code_store),
               "--set", "deploy.trusted=true", "--request-id", "ca" * 16, "--json", "--plan"]
    def plan():
        response = subprocess.run(command, env=env, capture_output=True, text=True)
        assert response.returncode == 0, (response.stdout, response.stderr)
        output = json.loads(response.stdout)
        assert output["outcome"]["kind"] == "StackSaved", output
        return output["result"]
    first = plan()
    assert plan() == first, "repeating a saved stack changed the plan"
    roots = {row["group"]: row for row in first["roots"]}
    assert roots["control"]["blocked"] == ["media"], roots
    observed = roots["media"]["result"]
    assert roots["media"]["outcome"]["kind"] == "Planned" and observed["facts"]["stage"] == "creation", roots
    assert observed["subject"]["name"] == "media" and observed["desired_digest"] == first["desired_digest"]
    assert observed["create"]["fronts"] == [
        {"names": [{"name": "media.example.org", "challenge": "tls-alpn-01"}], "forward": "http"},
        {"names": [{"name": "turn.example.org", "challenge": "tls-alpn-01"}], "forward": "turn"},
    ], observed
    assert roots["control"]["operation"] != roots["media"]["operation"]
    doc = f'host_v1.Decision(plan_digest: "{observed["plan_digest"]}", verdict: Refuse, entries: [])'
    result = subprocess.run([compiler, "op", "decide", roots["media"]["operation"], "--context", str(pin),
                             "--decision", "-", "--wait", "--json"], env=env, input=doc, capture_output=True, text=True)
    assert result.returncode == 1 and json.loads(result.stdout)["result"]["phase"] == "failed", result
