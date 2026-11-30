#!/usr/bin/env python3
"""Run one checkbox law against a fresh loopback endpoint.

The other modules here load the build and launch helpers from this file."""
import argparse
from pathlib import Path
import shutil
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

BROWSER = {"box_click", "browser_ticks"}
WIRE = {
    "bit_pixels", "toggle_smoke", "toggle_no_rerun", "owner_limit_503",
    "pending_limit_503",
}
SDK_MUTANTS = {"resend_new_p", "skip_resubscribe_after_reset", "clear_on_first_batch"}
SERVER_EDITS = {
    "bit_order_msb": ("main", "1u8 << int.narrow(bit & 7u32)", "128u8 >> int.narrow(bit & 7u32)"),
    "unchecked_u32_arg": ("rules", "if i < 1000000 {", "if true {"),
    "range_in_board": ("main", '    runner.table_answer("chunks", h.chunks, Unbounded, Unbounded)',
                      "    let mut rows = result.unwrap(store.range(tx, h.chunks, Unbounded, Unbounded))\n"
                      "    while let Some(_) = result.unwrap(store.next_in(tx, mut rows)) {}\n"
                      '    runner.table_answer("chunks", h.chunks, Unbounded, Unbounded)'),
    "no_publish_to_others": ("runner", "        let has_content = next.reset",
                             "        if list.len(rows) == 0u64 && list.len(next.complete) == 0u64 { next.rows = list.new() }\n"
                             "        let has_content = next.reset"),
    # Main projects one durable Release at a time. A Release can still group
    # several commit keys, which must all appear in an observer's Batch.
    "drop_row_on_coalesce": ("runner", "    let requested = wire_rows_size(live_rows)",
                             "    if list.len(live_complete) == 0u64 && list.len(live_rows) > 1u64 && list.len(done) == 0u64 {\n"
                             "        let _ = list.remove(mut live_rows, 0u64)\n"
                             "    }\n"
                             "    let requested = wire_rows_size(live_rows)"),
    "old_owner_limit": ("main", "max_sessions: runner.WIRE_OWNER_LIMIT,",
                        "max_sessions: 1024u64,"),
}


def build(compiler, work, libraries=ROOT / "core", *, prefix=(), flags=(), env=None, stdout=None,
          entry="main"):
    """Build the checkbox server into `work` and make the `data` and `web` directories its
    hirsel.hcfg grants name. The server resolves them in the directory it starts in."""
    for name in ("data", "web"):
        (work / name).mkdir(parents=True, exist_ok=True)
    executable = work / "checkbox"
    subprocess.run([
        *prefix, compiler, "build", libraries / "programs/checkbox", "--libraries", libraries, *flags,
        "--source-core", "--store", work / "compiler-store", "--entry", ENTRY + "/" + entry,
        "-o", executable,
    ], check=True, cwd=ROOT, env=env, stdout=stdout)
    return executable


def generate(compiler, executable, work, *, prefix=(), env=None):
    """Write the SDK where the page imports it and return that directory."""
    sdk = work / "web/sdk/board"
    subprocess.run([
        *prefix, compiler, "sdk", "ts", executable, "--output", sdk, "--set", f"place.n_place={N_PLACE}",
    ], check=True, cwd=ROOT, env=env)
    return sdk


def prepare_web(compiler, executable, work):
    sdk = generate(compiler, executable, work)
    for name in ("index.html", "app.js"):
        shutil.copyfile(PROGRAM / "web" / name, work / "web" / name)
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
await writeFile(process.argv[2], Frame.encode({tag: 'Hello', values: [{tag: 'None'}, wants, demand]}));
""", sdk, output, ROOT / "sdk/client/protocol/frame.js"], check=True, cwd=ROOT, env=env)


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
    "no_publish_to_others": "browser_ticks",
    "drop_row_on_coalesce": "converge",
    "old_owner_limit": "owner_limit_503",
    **dict.fromkeys(SDK_MUTANTS, "converge"),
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
        # Wire-only witness in the scratch server. An empty key cannot be a
        # data-tree key. Count one marker after each query body returns a Cover.
        original = """    (registered.run)(registered.slots, bindings, access, read_handle, h, input.caller, input.arg,
        at, prior, rows, old)"""
        marker = """    let answer = (registered.run)(registered.slots, bindings, access, read_handle, h, input.caller, input.arg,
        at, prior, rows, old)
    if let Covered(_) = answer {
        log.append(rows, Row(slot: 0u16, key: list.new(), value: None))
    }
    take answer"""
        changed["runner_subscriptions"] = replace((PROGRAMS / paths["runner_subscriptions"]).read_text(), original, marker)
    if mutant in SERVER_EDITS:
        module, before, after = SERVER_EDITS[mutant]
        changed[module] = replace(changed.get(module, (PROGRAMS / paths[module]).read_text()), before, after)
    if not changed:
        return ROOT / "core"
    return library_root(work / "libraries", ("store", "runner", "checkbox", "checkbox_rules", "wasm_numbers"),
                        {paths[module]: text for module, text in changed.items()})


def qualify(compiler, work, case, mutant, clients, toggles, pace, seed):
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
    listen = f"127.0.0.1:{port}"
    origin = f"http://{listen}/"
    executable = build(compiler, work, scratch_libraries(work, case, mutant))
    sdk = prepare_web(compiler, executable, work)
    if case in BROWSER:
        law = ["browser-laws.mjs", case, origin]
    elif case in WIRE:
        law = ["wire-laws.mjs", case, origin, sdk]
    else:
        law = ["converge.mjs", origin, sdk, clients, toggles, pace, seed]
        if mutant in SDK_MUTANTS:
            law.append(mutant)
    with subprocess.Popen(command(executable, listen, []), cwd=work) as server:
        try:
            wait_for_listener(server, listen)
            return subprocess.run(["node", PROGRAM / law[0], *map(str, law[1:])], cwd=ROOT).returncode
        finally:
            stop_process(server)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hirsel", type=Path, required=True)
    parser.add_argument("--scratch", type=Path)
    parser.add_argument("--mutant", choices=sorted(MUTANT_CASES))
    parser.add_argument("--clients", default=64, type=int)
    parser.add_argument("--toggles", default=1000, type=int)
    parser.add_argument("--pace", default=10, type=float)
    parser.add_argument("--seed", default=14059, type=int)
    parser.add_argument("case", choices=sorted(BROWSER | WIRE | {"converge"}))
    args = parser.parse_args()
    if args.mutant and args.case != MUTANT_CASES[args.mutant]:
        parser.error(f"{args.mutant} requires {MUTANT_CASES[args.mutant]}")
    with TemporaryDirectory(prefix="checkbox-", dir=args.scratch) as directory:
        return qualify(args.hirsel.resolve(), Path(directory), args.case, args.mutant,
                       args.clients, args.toggles, args.pace, args.seed)


if __name__ == "__main__":
    raise SystemExit(main())
