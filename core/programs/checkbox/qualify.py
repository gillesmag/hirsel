#!/usr/bin/env python3
"""Headless perf-board and wire-law helper for the checkbox fixture.

The canonical standalone One Million Checkboxes showcase lives at
https://github.com/hirsel-lang/checkboxes. Benchmark runners (`bench/awfy/`,
`bench/multicore/`, `bench/perf-canary/`) and `core/tools/sdk_events.py` load
the build, SDK generation, and launch helpers from this file."""
import argparse
from pathlib import Path
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

PROGRAM = Path(__file__).resolve().parent
ROOT = PROGRAM.parents[2]
ENTRY = "hirsel.ai/checkbox@1/main"
N_PLACE = "1048576"

sys.path.insert(0, str(ROOT / "tools/tests"))
from library_root import library_root
from wire_process import stop_process

PROGRAMS = ROOT / "core/programs"

WIRE = {
    "bit_pixels", "toggle_smoke", "toggle_no_rerun", "owner_limit_503",
    "pending_limit_503", "bearer_binding",
}
SERVER_EDITS = {
    "bit_order_msb": ("main", "1u8 << int.narrow(bit & 7u32)", "128u8 >> int.narrow(bit & 7u32)"),
    "unchecked_u32_arg": ("rules", "if i < 1000000 {", "if true {"),
    "range_in_board": ("main", '    Ok(Allow(runner.table_answer("chunks", h.chunks, Unbounded, Unbounded)?))',
                      "    let mut rows = result.unwrap(store.range(_tx, h.chunks, Unbounded, Unbounded))\n"
                      "    while let Some(_) = result.unwrap(store.next_in(_tx, mut rows)) {}\n"
                      '    Ok(Allow(runner.table_answer("chunks", h.chunks, Unbounded, Unbounded)?))'),
    "old_owner_limit": ("main", "max_sessions: runner.WIRE_OWNER_LIMIT,",
                        "max_sessions: 1024u64,"),
}


def build(compiler, work, libraries=ROOT / "core", *, prefix=(), flags=(), env=None, stdout=None,
          entry="main"):
    """Build the checkbox fixture into `work` and create its `data` and `web` grant dirs."""
    for name in ("data", "web/dist"):
        (work / name).mkdir(parents=True, exist_ok=True)
    executable = work / "checkbox"
    subprocess.run([
        *prefix, compiler, "build", libraries / "programs/checkbox", "--libraries", libraries, *flags,
        "--source-core", "--store", work / "compiler-store", "--entry", ENTRY + "/" + entry,
        "-o", executable,
    ], check=True, cwd=ROOT, env=env, stdout=stdout)
    return executable


def generate(compiler, executable, work, *, prefix=(), env=None):
    """Write the generated TypeScript SDK under `work/web/dist/sdk/board` and return that directory."""
    sdk = work / "web/dist/sdk/board"
    subprocess.run([
        *prefix, compiler, "sdk", "ts", executable, "--output", sdk, "--set", f"place.n_place={N_PLACE}",
    ], check=True, cwd=ROOT, env=env)
    return sdk


def prepare_web(compiler, executable, work):
    """Generate the SDK and write a minimal same-origin document for headless SDK checks."""
    sdk = generate(compiler, executable, work)
    (work / "web/dist/index.html").write_text("<!doctype html><title>checkbox fixture</title>\n", encoding="utf-8")
    return sdk


def write_wants(sdk, output, *, prefix=(), env=None):
    """Write the generated toggle and board entry keys as the Hello the wire benchmarks read.

    Its demand is the SDK client's Hello with nothing queued: no calls, bytes or head bytes."""
    subprocess.run([*prefix, "node", "--input-type=module", "-e", """
import {writeFile} from 'node:fs/promises';
import {pathToFileURL} from 'node:url';
const base = pathToFileURL(process.argv[1] + '/');
const {Frame} = await import(pathToFileURL(process.argv[3]));
const {want, kind} = await import(new URL('entries.js', base));
const wants = want.filter((_, i) => kind[i] !== 'compute');
const demand = {calls: 0, byte_count: 0n, head_bytes: 0};
await writeFile(process.argv[2], Frame.encode({tag: 'Hello', values: [wants, demand, {tag: 'None'}]}));
""", sdk, output, ROOT / "crates/hirsel-sdk/client/protocol/frame.js"], check=True, cwd=ROOT, env=env)


def command(executable, listen, args):
    """Start this in the build's work directory."""
    return [executable, "--listen", listen, "--origin", f"http://{listen}", *args]


def wait_for_listener(server, listen):
    host, port = listen.rsplit(":", 1)
    while True:
        status = server.poll()
        if status is not None:
            raise RuntimeError(f"server exited before listen (status {status})")
        try:
            with socket.create_connection((host, int(port))):
                return
        except ConnectionRefusedError:
            time.sleep(0.05)


MUTANT_CASES = {
    "bit_order_msb": "bit_pixels",
    "unchecked_u32_arg": "toggle_smoke",
    "range_in_board": "toggle_no_rerun",
    "old_owner_limit": "owner_limit_503",
}


def replace(text, before, after):
    assert text.count(before) == 1, before
    return text.replace(before, after)


def scratch_libraries(work, case, mutant):
    """The checkout's core, or a scratch library root carrying the case's and mutant's edits."""
    paths = {
        "main": "checkbox/main.hirsel",
        "rules": "checkbox_rules/rules.hirsel",
        "runner": "runner/runner.hirsel",
        "runner_subscriptions": "runner/runner-subscriptions.hirsel",
    }
    changed = {}
    if case == "toggle_no_rerun":
        # Wire-only witness in the scratch server. An empty key cannot be a data-tree key.
        # Append one marker row each time a query body returns a Cover.
        text = replace((PROGRAMS / paths["runner_subscriptions"]).read_text(),
                       "    match view registered.run {", "    let answer = match view registered.run {")
        changed["runner_subscriptions"] = replace(
            text, "            old,\n        ),\n    }\n}\n\nfn projection_error(",
            "            old,\n        ),\n    }\n"
            "    if let Covered(_) = answer {\n"
            "        log.append(rows, Row(slot: 0u16, key: list.new(), value: None))\n"
            "    }\n"
            "    take answer\n}\n\nfn projection_error(")
    if mutant in SERVER_EDITS:
        module, before, after = SERVER_EDITS[mutant]
        changed[module] = replace(changed.get(module, (PROGRAMS / paths[module]).read_text()), before, after)
    if not changed:
        return ROOT / "core"
    return library_root(work / "libraries", ("claim_rule", "store", "runner", "checkbox", "checkbox_rules", "wasm_numbers"),
                        {paths[module]: text for module, text in changed.items()})


def qualify(compiler, work, case, mutant, flags=(), capture=False, timeout=None):
    """The wire law's exit status against a fresh server, or (status, output) when `capture`.

    A law still running after `timeout` seconds is killed and raises subprocess.TimeoutExpired."""
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
    listen = f"127.0.0.1:{port}"
    origin = f"http://{listen}/"
    executable = build(compiler, work, scratch_libraries(work, case, mutant), flags=flags)
    sdk = prepare_web(compiler, executable, work)
    law = ["wire-laws.mjs", case, origin, sdk]
    with subprocess.Popen(command(executable, listen, []), cwd=work) as server:
        try:
            wait_for_listener(server, listen)
            ran = subprocess.run(["node", PROGRAM / law[0], *map(str, law[1:])], cwd=ROOT,
                                 stdout=subprocess.PIPE if capture else None,
                                 stderr=subprocess.STDOUT if capture else None, text=True,
                                 timeout=timeout)
            return (ran.returncode, ran.stdout) if capture else ran.returncode
        finally:
            # Its stop grace is 5 s (STOP_GRACE_MS); a server still up after 30 s is wedged.
            if not stop_process(server, grace=30):
                print(f"checkbox server ignored SIGTERM for 30 s after {case}; killed", file=sys.stderr, flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hirsel", type=Path, required=True)
    parser.add_argument("--scratch", type=Path)
    parser.add_argument("--mutant", choices=sorted(MUTANT_CASES))
    parser.add_argument("case", choices=sorted(WIRE))
    args = parser.parse_args()
    if args.mutant and args.case != MUTANT_CASES[args.mutant]:
        parser.error(f"{args.mutant} requires {MUTANT_CASES[args.mutant]}")
    with TemporaryDirectory(prefix="checkbox-", dir=args.scratch) as directory:
        return qualify(args.hirsel.resolve(), Path(directory), args.case, args.mutant)


if __name__ == "__main__":
    raise SystemExit(main())
