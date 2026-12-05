"""A dev Place compiles and runs an edit against its packaged guest dependency."""
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
import sys
from threading import Thread
from time import monotonic

cli = Path(sys.argv[1]).resolve()
host = Path(sys.argv[2]).resolve()
root = Path.cwd()
env = dict(os.environ, XDG_RUNTIME_DIR=str(root / "run"), XDG_CACHE_HOME=str(root / "cache"))
(root / "run").mkdir(mode=0o700)
subprocess.run([cli, "new", "hostplace", "--place"], env=env, check=True)


def dependency(name):
    return f'("{name}", Path(package: "fixture.test/{name}", major: 1, path: "../{name}", authority: []))'


def library(name, bindings, body):
    directory = root / name
    directory.mkdir()
    (directory / "hirsel.hcfg").write_text(f'''pkg_v1.Package(
        name: "fixture.test/{name}", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
        sources: [("entry.hirsel", "entry")], dependencies: [{bindings}])''')
    (directory / "entry.hirsel").write_text(body)


library("rules", "", "pub fn value() -> u64 { 1 }")
library("guest", dependency("rules"), "pub fn tick(x: u64) -> u64 { x }")
(root / "hirsel.hcfg").write_text('''pkg_v1.Workspace(members: ["hostplace", "guest", "rules"],
    dev: Some([("hostplace", DevPlace(arguments: Some([Literal("--origin"), Literal("http://localhost")])))]))''')


def rewrite(path, edits, suffix=""):
    """Each edit must still find its starter text: a missed one would leave the guest unspawned."""
    text = path.read_text()
    for old, new in edits:
        assert old in text, f"{path.name}: starter no longer has {old!r}"
        text = text.replace(old, new)
    path.write_text(text + suffix)


rewrite(root / "hostplace/hirsel.hcfg", [
    ("dependencies: [", f'guest_archives: Some([("template", "guest")]), dependencies: [{dependency("guest")},'),
    ('ReadOnlyDir("web"),', 'Dir("web"), Compiler, Loader("visitors"),'),
])
# The entry and its serving factory take the same grants (launch.md, Place binding).
# The serving callback compiles the guest before it sets the serving arguments.
# An install only runs configuration. Joining the task returns its 16 MiB before
# the serving task takes its reserve from the same budget.
rewrite(root / "hostplace/main.hirsel", [
    ("pub fn main(\n    directory: Dir,", "pub fn main(\n    c: Compiler,\n    pool: Loader,\n    directory: Dir,"),
    ("\nfn serve(\n    directory: Dir,", "\nfn serve(\n    c: Compiler,\n    pool: Loader,\n    directory: Dir,"),
    ("            let config = serving(take setup, clock, args, errors)?", '''            let compiled = task.spawn(tasks, bytes 16777216u64, (c, pool, web), compile_guest)
            result.unwrap(task.join(take compiled))
            let config = serving(take setup, clock, args, errors)?'''),
], '''
fn compile_guest(take input: (Compiler, Loader, Dir)) -> () waits {
    let (c, pool, web) = input
    let k = match compiler.closure(c, template.archive()) {
        Ok(value) => take value,
        Error(_) => fail("guest closure refused")
    }
    let mut sources: List[compiler.Source] = list.new()
    list.push(mut sources, compiler.Source(path: "entry.hirsel", text:
        "pub fn tick(x: u64) -> u64 { x + rules.entry.value() }"))
    let guest = compiler.Guest(sources: take sources, module: "entry", export: "tick",
        source_limit: 256)
    let abi: compiler.ExportAbi[fn(u64) -> u64] = compiler.export_abi()
    let reference = match compiler.compile_module(k, guest, abi) {
        Ok(value) => take value,
        Error(Diagnostics(report)) => fail(clone(report.rows[0u64].message)),
        Error(Refused(Unavailable(reason))) => fail(take reason),
        Error(Refused(Internal(reason))) => fail(take reason),
        Error(_) => fail("guest compilation refused")
    }
    result.unwrap(compiler.admit_module(c, pool, reference))
    let entry: Code[fn(u64) -> u64] = result.unwrap(code.load(pool, reference.key, reference.entry))
    let mut slot: CodeSlot[fn(u64) -> u64] = code.slot(pool)
    result.unwrap(code.activate(mut slot, 0, entry))
    let value = result.unwrap(code.dispatch(slot, 20u64))
    if value == 21 {
        result.unwrap(std.file.write(web, "answer", b"21"))
    } else if value == 22 {
        result.unwrap(std.file.write(web, "answer", b"22"))
    } else {
        fail("unexpected guest result")
    }
}
''')

with subprocess.Popen([cli, "dev", ".", "--platform-host", host, "--json"], env=env, stdout=subprocess.PIPE,
                      text=True) as process:
    records = Queue()

    def read():
        for line in process.stdout:
            records.put(json.loads(line))
        records.put(None)

    Thread(target=read, daemon=True).start()

    def answer(expected):
        from queue import Empty
        path = root / "hostplace/web/answer"
        deadline = monotonic() + 300
        while monotonic() < deadline:
            if path.exists() and path.read_text() == expected:
                return
            try:
                event = records.get(timeout=0.1)
            except Empty:
                continue
            assert event is not None, process.poll()
            payload = event["payload"]
            assert payload.get("state") not in ("Failed", "RestartFailed"), event
        raise AssertionError(f"dev guest failed to produce {expected}")

    try:
        answer("21")
        (root / "rules/entry.hirsel").write_text("pub fn value() -> u64 { 2 }")
        answer("22")
    finally:
        process.terminate()
        process.wait(timeout=30)
