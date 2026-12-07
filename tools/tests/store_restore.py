"""L-A9 Directory restore through the installed operator CLI."""
import copy
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path("core/tools").resolve()))
from operator_fixture import listening, pin_host
from scratch_xdg import scratch_xdg

from tools.tests._support.harness import run_hirsel_json


CORPUS = Path("core/programs/store/corpus/format-22/directory").resolve()


def contents(directory):
    return {p.relative_to(directory): p.read_bytes()
            for p in directory.rglob("*") if p.is_file()}


def host_restore(hirsel, work, env, run, source):
    state = work / "host"
    state.mkdir(mode=0o700)
    operator = state / "operator.sock"
    pin = work / "host.hcfg"
    destination = work / "host-child"
    args = ("store", "restore", "--from", source, "--target", "version:main,4",
            "--to", destination, "--plan", "--json")
    local = run(*args)
    local_receipt = (work / "state" / "hirsel" / "operations"
                     / ("store-" + local["result"]["attempt"] + ".json"))
    plan = json.loads(local_receipt.read_bytes())
    launcher = [hirsel, "dev", "launcher", "--control", state / "launcher.sock",
                "--state", state, "--operator-listen", operator, "--set", "host.max_places=2"]
    platform_host = hirsel.parent / "libexec/hirsel/platform_main"
    if platform_host.is_file():
        launcher.extend(["--platform-host", platform_host])
    with subprocess.Popen(launcher, env=env, cwd=work) as child:
        try:
            startup = time.monotonic() + 30
            while not listening(operator):
                assert child.poll() is None and time.monotonic() < startup
                time.sleep(.05)
            pin_host(state, pin)
            review = run(*args, "--context", pin)
            op = review["operation"]["id"]
            point = review["result"]["point"]
            assert point == local["result"]["point"]
            assert review["outcome"] == {"kind": "AwaitDecision", "effect": "none"}
            plan["attempt"] = review["result"]["attempt"]
            serialized = json.dumps(plan, separators=(",", ":"), ensure_ascii=False).encode()
            assert review["result"]["plan_digest"] == hashlib.sha256(serialized).hexdigest()
            current = run("op", "get", op, "--context", pin, "--json")
            assert current["result"] == review["result"]
            assert not destination.exists()
            decide = ("op", "decide", op, "--context", pin, "--decision", "-", "--json")
            wrong = 'host_v1.Decision(plan_digest: "' + "00" * 32 + '", verdict: Approve, entries: [])'
            run(*decide, stdin=wrong, code=2)
            assert not destination.exists()
            approval = ('host_v1.Decision(plan_digest: "' + review["result"]["plan_digest"]
                        + '", verdict: Approve, entries: [])')
            published = run(*decide, stdin=approval)
            assert published["result"]["boundary"] == point["boundary"]
            assert published["result"]["child"] != point["parent"]
            assert published["outcome"] == {"kind": "Completed", "effect": "committed"}
            assert run(*decide, stdin=approval)["result"] == published["result"]
        finally:
            if child.poll() is None:
                assert subprocess.check_output(
                    ["ps", "-o", "comm=", "-p", str(child.pid)], text=True,
                ).strip() == "hirsel"
                child.terminate()
            child.wait(timeout=15)


def drill(hirsel, work):
    env = dict(os.environ, **scratch_xdg(work / "cache", work / "state"), TMPDIR=str(work))

    def run(*args, code=0, stdin=None, fault=None):
        return run_hirsel_json(hirsel, *args, cwd=work, env=env, stdin=stdin, code=code, fault=fault)

    source = work / "source"
    export = work / "backup"
    dest = work / "child"
    # The executor mounts corpus inputs read-only. Faults belong to this private copy.
    shutil.copytree(CORPUS, source, copy_function=shutil.copyfile)
    source.chmod(0o700)
    (source / "LOCK").touch()
    original = contents(source)
    # The frozen writer acknowledged main version 4. Its j-5 END covers bytes
    # [0, 654), with one transaction following the 72-byte segment header.
    for case, code, fault in [
        ("covered-truncation", 1, "Truncated"), ("covered-flip", 1, "Checksum"),
        ("torn-tail", 0, None), ("missing-end", 0, None), ("invalid-end", 0, None),
        ("lost-acknowledged-commit", 0, None),
    ]:
        damaged = work / case
        shutil.copytree(source, damaged)
        journal = damaged / "j-5"
        end = damaged / "j-5.end"
        if case == "covered-truncation":
            journal.write_bytes(journal.read_bytes()[:100])
        elif case == "covered-flip":
            body = bytearray(journal.read_bytes())
            body[200] ^= 1
            journal.write_bytes(body)
        elif case == "torn-tail":
            journal.write_bytes(journal.read_bytes()[:654] + b"torn")
        elif case == "invalid-end":
            body = bytearray(end.read_bytes())
            body[-1] ^= 1
            end.write_bytes(body)
        else:
            end.unlink()
            if case == "lost-acknowledged-commit":
                journal.write_bytes(journal.read_bytes()[:72])
        evidence = contents(damaged)
        run("store", "verify", damaged, code=code, fault=fault)
        if case == "lost-acknowledged-commit":
            assert run("store", "inspect", damaged).splitlines()[0].endswith(" head 3")
        assert contents(damaged) == evidence
    with (source / "LOCK").open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        run("store", "backup", source, "held", code=75)
    stamp = run("store", "backup", source, export).split()
    assert stamp[0] == "backup" and stamp[2:] == ["head", "4"], stamp
    assert contents(source) == original
    source.rename(work / "offline")
    evidence = contents(export)
    host_restore(hirsel, work, env, run, export)

    def plan(target, image=export, to=dest, code=0):
        return run("store", "restore", "--from", image, "--target", target,
                   "--to", to, "--plan", "--json", code=code)

    def vote(review, verdict="Approve", code=0, digest=None):
        doc = 'host_v1.Decision(plan_digest: "{}", verdict: {}, entries: [])'.format(
            digest or review["result"]["plan_digest"], verdict)
        return run("op", "decide", review["operation"]["id"], "--decision", "-",
                   "--json", code=code, stdin=doc)

    run("store", "restore", export, dest, code=2)
    assert plan("latest")["result"]["point"]["version"] == "4"
    # The format-22 MANIFEST records branch 1 at this time before j-5.
    assert plan("at:1,1796632221687")["result"]["point"]["version"] == "3"
    review = plan("version:1,3")
    cut = review["result"]["point"]
    assert (cut["parent"], cut["branch"], cut["version"]) == (stamp[1], "1", "3")
    assert review["outcome"]["effect"] == "none"
    assert plan("boundary:" + cut["boundary"])["result"]["point"]["boundary"] == cut["boundary"]
    plan("version:main,5", code=1)
    plan("latest", to=export / "nested", code=2)
    vote(review, digest="00" * 32, code=2)
    assert not dest.exists()
    for names, remove in ((("MANIFEST.a", "MANIFEST.b"), False), (("p-1",), False), (("p-1",), True)):
        damaged = work / ("damaged-" + names[0] + str(remove))
        shutil.copytree(export, damaged)
        for name in names:
            path = damaged / name
            if remove:
                path.unlink()
            else:
                data = bytearray(path.read_bytes())
                data[len(data) // 2] ^= 1
                path.write_bytes(data)
        before = contents(damaged)
        plan("latest", image=damaged, code=1)
        assert contents(damaged) == before and not dest.exists()
    saved = work / "plan.json"
    ref = "@" + str(saved)
    approval = work / "approval.hcfg"
    for fields, value in [
        (("exit",), 75), (("outcome", "effect"), "published"),
        (("contract",), "submit"), (("outcome", "kind"), "Completed"),
        (("result", "plan_digest"), None), (("result", "plan_digest"), "00" * 32),
        (("result", "destination"), str(work / "another-child")),
    ]:
        changed = copy.deepcopy(review)
        owner = changed if len(fields) == 1 else changed[fields[0]]
        owner[fields[-1]] = value
        saved.write_text(json.dumps(changed))
        refused = run("op", "decide", ref, "--approve", approval, "--json", code=2)
        field = "result" if fields[-1] == "destination" else ".".join(fields)
        assert refused["error"]["field"] == field, refused
        assert not approval.exists() and not dest.exists()
    original_plan = json.dumps(review, indent=2).encode()
    saved.write_bytes(original_plan)
    run("op", "decide", ref, "--approve", saved, "--json", code=2)
    assert saved.read_bytes() == original_plan and not dest.exists()
    inspected = run("op", "inspect", ref, "--json")
    assert inspected["operation"]["id"] == review["operation"]["id"]
    assert inspected["result"]["kind"] == "store restore"
    for key in ("parent", "version", "boundary", "release_binding"):
        assert inspected["result"][key] == cut[key], inspected
    assert inspected["result"]["destination"] == str(dest)
    assert inspected["result"]["plan_digest"] == review["result"]["plan_digest"]
    reply = run("op", "decide", ref, "--approve", approval, "--json")
    assert saved.read_bytes() == original_plan
    result = reply["result"]
    child = result["child"]
    assert child != stamp[1] and result["attempt"] == review["result"]["attempt"]
    assert all(result[k] == v for k, v in cut.items())
    assert result["publication"] == "Published" and result["verification"] == "store_graph"
    assert run("store", "inspect", dest).splitlines()[0] == f"store {child} head 3"
    run("store", "verify", dest)
    assert run("store", "backup", dest, "second").split() == ["backup", child, "head", "3"]
    assert contents(export) == evidence
    export.rename(work / "unmounted")
    # Lose the client's publication reply. Get must recover from the Store origin.
    published, = (work / "state").rglob("*.published.json")
    published.unlink()
    op = review["operation"]["id"]
    assert run("op", "get", op, "--json")["result"] == result
    assert run("op", "get", ref, "--json")["result"] == result
    assert run("op", "decide", op, "--decision", approval, "--json")["result"] == result
    assert vote(review)["result"] == result
    dest.rename(work / "published")
    shutil.copytree(work / "offline", dest)
    run("op", "get", op, "--json", code=1)
    assert contents(dest) == original
    print("L-A9 Directory: held writer, corruption, four selectors, pinned approval, fresh child, retry and second backup")


if __name__ == "__main__":
    executable = (Path(sys.argv[1]) if len(sys.argv) > 1 else
                  Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel")
    with tempfile.TemporaryDirectory(prefix="store-drill-", dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT")) as tmp:
        drill(executable.resolve(), Path(tmp))
