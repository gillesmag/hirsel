"""Exercise a workspace session through the installed CLI and its public listeners."""
import json
import os
from pathlib import Path
import shutil
from queue import Empty, Queue
import signal
import subprocess
import sys
import tempfile
from threading import Thread
from time import monotonic
from urllib.request import urlopen


PLAIN_HTTP = '''
fn reply(_req: std.http.Request, _scratch: Region, mut _out: std.http.Responder,
    _state: ()) -> Result[std.http.Outcome, std.http.HandlerError] {
    Ok(Reply(std.http.response(200, b"plain before", false)?))
}

pub fn main(net: Net, clock: Clock, tasks: Tasks, errors: Stderr, argv: Args) -> Result[(), Exit] waits {
    if args.get(argv, 0) != Some("gateway") || args.get(argv, 1) != Some("--origin") {
        return Error(Exit(status: 2))
    }
    let (take listener, _) = result.unwrap(host.listen(net, Addr(ip: V4(127, 0, 0, 1), port: 0u16), 8u16))
    let mut listeners: List[Listener] = list.with_capacity(1)
    list.push(mut listeners, take listener)
    let mut routes: std.router.Builder[()] = std.router.builder()
    result.unwrap(std.router.add(mut routes, "GET", "/", std.router.raw(reply)))
    let routing = result.unwrap(std.router.build(take routes))
    result.unwrap(std.http.serve(take listeners, clock, tasks, errors, std.http.defaults(), take routing, ()))
    Ok(())
}
'''

# Startup refuses this program (exit 103): its Secret names an unset variable.
UNSET_SECRET = "HIRSEL_DEV_UNSET_SECRET_6259"
REFUSED = '''
pub fn main(token: Secret) -> Result[(), Exit] {
    Error(Exit(status: 1u8))
}
'''


def exercise(cli, root):
    env = dict(os.environ, XDG_RUNTIME_DIR=str(root / "run"), XDG_CACHE_HOME=str(root / "cache"))
    env.pop(UNSET_SECRET, None)
    (root / "run").mkdir(mode=0o700)
    names = ("arena", "lobby", "studio")
    for name in names:
        subprocess.run([cli, "new", name, "--place"], cwd=root, env=env, check=True)
        manifest = root / name / "hirsel.hcfg"
        manifest.write_text(manifest.read_text().replace("local/app", "local/" + name))
    gateway = root / "gateway"
    gateway.mkdir()
    (gateway / "hirsel.hcfg").write_text('''pkg_v1.Package(
        name: "local/gateway", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
        sources: [("main.hirsel", "main")],
        dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],
        build: Some(Build(root_limit: Some(1610612736))),
        program: Some(Program(grants: Some([Clock, Tasks, Stderr,
            Net(Listen(cidr: "127.0.0.1/32", first_port: 0, last_port: 65535)),
        ]))),
    )''')
    gateway_source = gateway / "main.hirsel"
    gateway_source.write_text(PLAIN_HTTP)
    refuser = root / "refuser"
    refuser.mkdir()
    (refuser / "hirsel.hcfg").write_text(f'''pkg_v1.Package(
        name: "local/refuser", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
        sources: [("main.hirsel", "main")],
        dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],
        build: Some(Build(root_limit: Some(1610612736))),
        program: Some(Program(grants: Some([
            Secret(parameter: "token", source: Environment("{UNSET_SECRET}"), policy: "kdf"),
        ]))),
    )''')
    refuser_source = refuser / "main.hirsel"
    refuser_source.write_text(REFUSED)
    origin = 'Literal("--origin"), Literal("http://localhost")'
    (root / "hirsel.hcfg").write_text(f'''pkg_v1.Workspace(
        members: ["arena", "lobby", "studio", "gateway", "refuser"],
        dev: Some([("arena", DevPlace(sdk: Some([Ts("sdk/arena")]), arguments: Some([{origin}]))),
                   ("lobby", DevPlace(sdk: Some([Swift("sdk/Lobby")]), arguments: Some([{origin}]))),
                   ("gateway", DevPlace(arguments: Some([Literal("gateway"), {origin}]))),
                   ("refuser", DevPlace(arguments: Some([]))),
                   ("studio", DevPlace(arguments: Some([Peer("lobby"), Literal("--origin"), Origin("studio")])))]),
    )''')
    missing = subprocess.run([cli, "dev", ".", "--member", "studio", "--json"],
                             cwd=root, env=env, capture_output=True, text=True, timeout=30)
    assert missing.returncode != 0 and 'not selected' in missing.stdout, missing

    broadcast = subprocess.run([cli, "dev", ".", "--json", "--", "shared"],
                               cwd=root, env=env, capture_output=True, text=True, timeout=30)
    assert broadcast.returncode != 0 and "one selected dev Place" in broadcast.stdout, broadcast

    def start(options, directory=root):
        arguments = ["--", "--origin", "{origin}"] if directory != root else []
        process = subprocess.Popen([cli, "dev", ".", *options, "--json", *arguments], cwd=directory, env=env,
                                   stdout=subprocess.PIPE, text=True)
        lines = Queue()

        def read_output():
            with process.stdout:
                for line in process.stdout:
                    lines.put(line)
            lines.put(None)

        Thread(target=read_output, daemon=True).start()
        return process, lines

    child, lines = start([])
    first = None
    events = []

    def until(predicate):
        deadline = monotonic() + 300
        while True:
            try:
                line = lines.get(timeout=max(0, deadline - monotonic()))
            except Empty:
                raise AssertionError(f"dev did not settle, last records {events[-4:]}")
            if line is None:
                raise AssertionError(f"dev exited {child.wait()}, last records {events[-4:]}")
            event = json.loads(line)
            events.append(event)
            if predicate(event):
                return event["payload"]
            # The refused Place's edit cycles may fail; it must never restart.
            failure = ("SdkFailed", "RestartFailed") if is_refuser(event) else ("Failed", "SdkFailed", "RestartFailed")
            if event["payload"].get("state") in failure:
                raise AssertionError(f"unexpected dev failure: {event}")

    def is_state(event, name, state):
        return event["subject"].get("place") == name and event["payload"].get("state") == state

    def is_refuser(event):
        return event["subject"].get("place") == "refuser"

    def refused_starts():
        # Each start of the refused Place ends in exactly one exit 103.
        return sum(is_state(e, "refuser", "NotStarted") for e in events)

    def ready():
        return {e["subject"]["place"]: e["payload"] for e in events
                if e["payload"].get("state") == "Serving" and not is_refuser(e)}

    def body(place):
        with urlopen("http://" + place["listen"] + "/", timeout=10) as page:
            assert page.status == 200
            return page.read()

    def assert_reaped(pid):
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return
        raise AssertionError(f"dev child {pid} survived")

    try:
        until(lambda e: {event["subject"]["place"] for event in events
                         if event["payload"].get("state") == "Activated" and not is_refuser(event)}
              == {*names, "gateway"})
        places = ready()
        for place in places.values():
            with urlopen("http://" + place["listen"] + "/", timeout=10) as page:
                assert page.status == 200
        assert body(places["gateway"]) == b"plain before"
        gateway_source.write_text(PLAIN_HTTP.replace("plain before", "plain after"))
        until(lambda e: is_state(e, "gateway", "Activated") and e["operation"] != "1")
        edited_gateway = ready()["gateway"]
        assert edited_gateway["pid"] != places["gateway"]["pid"]
        assert edited_gateway["listen"] == places["gateway"]["listen"]
        assert_reaped(places["gateway"]["pid"])
        assert body(edited_gateway) == b"plain after"
        os.kill(edited_gateway["pid"], signal.SIGKILL)
        until(lambda e: is_state(e, "gateway", "PlaceCrashed"))
        restarted_gateway = until(lambda e: is_state(e, "gateway", "Restarted"))
        assert restarted_gateway["pid"] != edited_gateway["pid"]
        assert_reaped(edited_gateway["pid"])
        assert body(restarted_gateway) == b"plain after"
        # An exit 103 answers the session's inputs: dev starts the refused Place
        # once, and once more per input edit, never by itself.
        if refused_starts() == 0:
            until(lambda e: is_state(e, "refuser", "NotStarted"))
        assert refused_starts() == 1, [e for e in events if is_refuser(e)]
        refuser_source.write_text(REFUSED.replace("1u8", "2u8"))
        until(lambda e: is_state(e, "refuser", "NotStarted") and refused_starts() == 2)
        if sys.platform == "linux":
            argv = Path(f"/proc/{places['studio']['pid']}/cmdline").read_bytes().split(b"\0")
            assert places["lobby"]["listen"].encode() in argv
            assert ("http://" + places["studio"]["listen"]).encode() in argv
        ts = root / "sdk/arena/manifest.json"
        swift = root / "sdk/Lobby/Package.swift"
        before = ts.read_bytes()
        stamp = swift.stat().st_mtime_ns
        source = root / "arena/main.hirsel"
        original = source.read_text()
        source.write_text(original + "\nthis is not a declaration\n")
        until(lambda e: is_state(e, "arena", "Failed"))
        for place in places.values():
            with urlopen("http://" + place["listen"] + "/", timeout=10) as page:
                assert page.status == 200
        source.write_text(original.replace("write_note", "update_note"))
        until(lambda e: is_state(e, "arena", "Activated") and e["operation"] != "1")
        assert b'update_note' in ts.read_bytes() and before != ts.read_bytes()
        assert swift.stat().st_mtime_ns == stamp
        assert all(e["operation"] in (None, "1") for e in events if
                   e["subject"].get("place") in ("lobby", "studio"))
        swift_source = root / "sdk/Lobby/Sources/Lobby/Place.swift"
        prior_swift = swift_source.read_bytes()
        lobby_source = root / "lobby/main.hirsel"
        lobby_source.write_text(lobby_source.read_text().replace("write_note", "record_note"))
        ts_stamp = ts.stat().st_mtime_ns
        until(lambda e: is_state(e, "lobby", "Activated") and e["operation"] != "1")
        assert prior_swift != swift_source.read_bytes()
        assert ts.stat().st_mtime_ns == ts_stamp
        prior = ready()["lobby"]
        if sys.platform == "linux":
            status = Path(f"/proc/{prior['pid']}/status").read_text().splitlines()
            assert f"PPid:\t{child.pid}" in status
        os.kill(prior["pid"], signal.SIGKILL)
        until(lambda e: is_state(e, "lobby", "PlaceCrashed"))
        restarted = until(lambda e: is_state(e, "lobby", "Restarted"))
        assert restarted["pid"] != prior["pid"] and restarted["listen"] == prior["listen"]
        with urlopen("http://" + restarted["listen"] + "/", timeout=10) as page:
            assert page.status == 200
        pids = {place["pid"] for place in ready().values()}
        if sys.platform == "linux":
            for thread in Path(f"/proc/{child.pid}/task").iterdir():
                pids.update(map(int, (thread / "children").read_text().split()))
        # Linux also enumerates the compiler workers. Every live direct
        # child leads its own group before the supervisor starts shutdown.
        assert set(ready()) == {*names, "gateway"}
        for pid in pids:
            assert os.getpgid(pid) == pid and os.getpgid(pid) != os.getpgid(child.pid)
        child.send_signal(signal.SIGTERM)
        assert child.wait(timeout=30) == 0
        while (line := lines.get(timeout=30)) is not None:
            events.append(json.loads(line))
        refusals = [e for e in events if is_refuser(e)]
        assert refused_starts() == 2, refusals
        assert not any(e["payload"].get("state") in ("PlaceCrashed", "Restarted") for e in refusals), refusals
        for pid in pids:
            assert_reaped(pid)
        child, lines = start(["--member", "arena", "--member", "lobby"])
        events.clear()
        until(lambda e: set(ready()) == {"arena", "lobby"})
        subprocess.run([cli, "dev", "stop", "lobby"], cwd=root, env=env, check=True, timeout=30)
        assert child.wait(timeout=30) == 0
        assert all(e["subject"].get("place") != "studio" for e in events)
        events.clear()
        # A second checkout of the same Place serves beside the first: no dev
        # listener has a fixed port, so neither session can take the other's.
        twin = Path(tempfile.mkdtemp(dir=root.parent)) / "arena"
        shutil.copytree(root / "arena", twin, ignore=shutil.ignore_patterns(".hirsel-dev"))
        child, lines = start([], directory=root / "arena")
        serving = until(lambda e: is_state(e, "arena", "Serving"))
        assert events[0]["kind"] == "snapshot"
        first = child
        child, lines = start([], directory=twin)
        twin_serving = until(lambda e: is_state(e, "arena", "Serving"))
        assert twin_serving["listen"] != serving["listen"]
        for session, place in ((root / "arena", serving), (twin, twin_serving)):
            recorded = json.loads((session / ".hirsel-dev/addresses.json").read_text())
            assert recorded["public"] == place["listen"], recorded
            with urlopen("http://" + place["listen"] + "/", timeout=10) as page:
                assert page.status == 200
        for session in (child, first):
            session.terminate()
            assert session.wait(timeout=30) == 0
        shutil.rmtree(twin.parent)
    finally:
        for session in {child, first}:
            if session is not None and session.poll() is None:
                session.terminate()
                session.wait(timeout=30)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        exercise(str(Path(sys.argv[1]).resolve()), Path(directory))
