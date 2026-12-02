#!/usr/bin/env python3
"""Check PROG-8 recovery and safe-fix convergence through the Hirsel CLI."""

from collections import Counter
import json
from pathlib import Path
import random
import shutil
from tempfile import TemporaryDirectory
import threading

from frontend_fuzz import Failure, campaign, run_cli


MANIFEST = """pkg_v1.Package(
    name: "local/recovery_fuzz", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
    sources: [
        ("probe.hirsel", "main"),
        ("support.hirsel", "support"),
        ("extra.hirsel", "extra"),
    ],
    dependencies: [],
)
"""
SUPPORT = """pub type Payload { text: String }
pub type Choice = Yes(u64) | No
pub fn number(n: u64) -> u64 { n }
pub fn consume(take payload: Payload) {}
pub fn bump(mut n: u64) { n = n + 1u64 }
pub fn both(take payload: Payload, mut n: u64) { n = n + 1u64 }
pub fn reserve(bytes amount: u64) {}
"""
EXTRA_HEADER = """pub fn helper(n: u64) -> u64 { n + 1u64 }
"""
# Maps each site kind to (expected rule, number of diagnostics on that line, safe-fix count).
SPEC = {
    "type": ("LANG-11", 1, 0),
    "resolution": ("LANG-7", 1, 0),
    "match_resolution": ("LANG-7", 1, 0),
    "header_resolution": ("LANG-7", 1, 0),
    "own_safe": ("OWN-7", 1, 1),
    "own_safe_pair": ("OWN-7", 2, 2),
    "own_move": ("OWN-5", 1, 0),
    "syntax": ("LANG-5", 1, 0),
}
STORE_RESET_INTERVAL = 200

_worker_local = threading.local()
_worker_lock = threading.Lock()
_worker_dirs = []


def worker_workspace():
    state = getattr(_worker_local, "state", None)
    if state is None:
        tmpdir = TemporaryDirectory(prefix="recovery-fuzz-")
        with _worker_lock:
            _worker_dirs.append(tmpdir)
        work = Path(tmpdir.name)
        (work / "hirsel.hcfg").write_text(MANIFEST)
        state = {"tmpdir": tmpdir, "work": work, "uses": 0}
        _worker_local.state = state
    state["uses"] += 1
    if state["uses"] > STORE_RESET_INTERVAL:
        store = state["work"] / "store"
        if store.exists():
            shutil.rmtree(store, ignore_errors=True)
        state["uses"] = 1
    return state["work"]


def cleanup_workers():
    with _worker_lock:
        dirs = list(_worker_dirs)
        _worker_dirs.clear()
    for tmpdir in dirs:
        tmpdir.cleanup()


def examine_fn(rng, prefix, fn_name, call_extra=False):
    def call(function, argument):
        return f"{prefix}{function}({argument})"

    value = f"{rng.randrange(1 << 16)}u64"
    expression = rng.choice((value, f"({value} + 1u64)", f"{{ let n = {value}; n }}"))
    wrong_type = rng.choice(("true", "()", '"text"'))
    malformed_let = rng.choice(("    let parsed;", "    let parsed = ;"))

    # Type error variants whose poisoned binding flows into later expressions.
    type_pick = rng.randrange(3)
    if type_pick == 0:
        type_good = f"    let x = {call('number', expression)}"
        type_bad = f"    let x = {call('number', wrong_type)}"
    elif type_pick == 1:
        type_good = f"    let x = if count > 0u64 {{ {value} }} else {{ 1u64 }}"
        type_bad = f"    let x = if count > 0u64 {{ {value} }} else {{ true }}"
    else:
        type_good = f"    let x: u64 = {value}"
        type_bad = f"    let x: u64 = {wrong_type}"

    # Resolution variants test PROG-8 poison propagation:
    # - unresolved callee with moving + ill-typed args must neither move payload nor type-error args
    # - unresolved match constructor must suppress LANG-17 exhaustiveness cascades
    # - unresolved type annotation must poison later arithmetic uses
    res_pick = rng.randrange(3)
    if res_pick == 0:
        res_kind = "resolution"
        res_good = f"    let y = {call('number', 'x')}"
        res_bad = f"    let y = {call('unresolved', 'take payload, true + 1u64')}"
    elif res_pick == 1:
        res_kind = "match_resolution"
        res_good = "    let y = match choice { Yes(n) => n, No => x }"
        res_bad = "    let y = match choice { Yes(n) => n, Missing(k) => k }"
    else:
        res_kind = "resolution"
        res_good = f"    let y: u64 = {call('number', 'x')}"
        res_bad = f"    let y: MissingLocal = {call('number', 'x')}"

    # Ownership variants cover single and paired OWN-7 safe-fix kinds plus non-fixable OWN-5.
    own_pick = rng.randrange(6)
    if own_pick == 0:
        own_kind = "own_safe"
        own_good = f"    {call('consume', 'take payload')}"
        own_bad = f"    {call('consume', 'payload')}"
    elif own_pick == 1:
        own_kind = "own_safe"
        own_good = f"    {call('bump', 'mut count')}"
        own_bad = f"    {call('bump', 'count')}"
    elif own_pick == 2:
        own_kind = "own_safe"
        own_good = f"    {call('reserve', f'bytes {value}')}"
        own_bad = f"    {call('reserve', value)}"
    elif own_pick == 3:
        own_kind = "own_safe"
        own_good = f"    let _ = {call('number', 'count')}"
        own_bad = f"    let _ = {call('number', 'mut count')}"
    elif own_pick == 4:
        own_kind = "own_safe_pair"
        own_good = f"    {call('both', 'take payload, mut count')}"
        own_bad = f"    {call('both', 'payload, count')}"
    else:
        own_kind = "own_move"
        own_good = f"    {call('consume', 'take payload')}"
        own_bad = f"    {call('consume', 'take payload')}; {call('consume', 'take payload')}"

    lines = [
        (None, f"fn {fn_name}(take payload: {prefix}Payload, mut count: u64, choice: {prefix}Choice) -> u64 {{", ""),
        ("type", type_good, type_bad),
        (res_kind, res_good, res_bad),
        (own_kind, own_good, own_bad),
    ]
    if call_extra:
        lines.append((None, "    let h = extra.maybe_broken()", ""))
        tail = "    x + y + count + h + parsed"
    else:
        tail = "    x + y + count + parsed"
    lines.extend([
        ("syntax", f"    let parsed = {value};", malformed_let),
        (None, tail, ""),
        (None, "}", ""),
    ])
    return lines


def generate(seed):
    rng = random.Random(seed)
    maps = {}
    probe_header = [(None, "pub fn main() -> Result[(), Exit] { Ok(()) }", "")]
    maps["probe.hirsel"] = probe_header + examine_fn(rng, "support.", "examine", call_extra=True)

    support_header = [(None, line, "") for line in SUPPORT.splitlines()]
    maps["support.hirsel"] = support_header + examine_fn(rng, "", "examine")

    extra_header = [
        (None, line, "") for line in EXTRA_HEADER.splitlines()
    ] + [
        (
            "header_resolution",
            "pub fn maybe_broken() -> u64 { helper(1u64) }",
            "pub fn maybe_broken() -> MissingType { helper(1u64) }",
        ),
    ]
    maps["extra.hirsel"] = extra_header + examine_fn(rng, "support.", "examine_extra")

    sites = [
        (file, i)
        for file, lines in maps.items()
        for i, (kind, _, _) in enumerate(lines)
        if kind
    ]
    injected = set(rng.sample(sites, rng.randint(1, 3)))
    return maps, injected


def render(maps, injected):
    return {
        file: "\n".join(
            bad if (file, i) in injected else good
            for i, (_, good, bad) in enumerate(lines)
        ) + "\n"
        for file, lines in maps.items()
    }


def describe(case):
    return "\n".join(f"{file}\n{source}" for file, source in render(*case).items())


def package_cli(args, work, command, phase):
    options = ["--json", "--store", work / "store"]
    if args.libraries:
        options += ["--libraries", args.libraries]
    result = run_cli(args.compiler, command, work, *options)
    if result.returncode not in (0, 1):
        err = (result.stdout + result.stderr).decode(errors="replace").strip()
        raise Failure(phase, f"{command} exited {result.returncode}: {err[:800]}")
    try:
        document = json.loads(result.stdout)
        data = document["result"]
        report = data["check"] if command == "fix" else data
        if report["accepted"] != (result.returncode == 0):
            raise ValueError("exit status disagrees with check result")
        if report["incomplete"] or report["resources"] or report["stopped"]:
            raise ValueError("compiler did not complete the check")
        if command == "fix":
            return report, data["fix"]
        return report
    except (ValueError, KeyError, TypeError) as error:
        raise Failure(phase, f"{command}: {error}: {result.stdout[:800]!r}") from error


def expect_diagnostics(report, maps, injected, phase):
    expected = Counter()
    for file, i in injected:
        rule, count, _ = SPEC[maps[file][i][0]]
        expected[(file, i + 1, rule)] += count
    actual = Counter(
        (Path(d["primary"]["module"]).name, d["primary"]["line"], d["rule"])
        for d in report["diagnostics"]
    )
    if actual != expected or report["accepted"] != (not expected):
        raise Failure(
            phase,
            f"missing {list((expected - actual).elements())}, "
            f"unexpected {list((actual - expected).elements())}, "
            f"accepted={report['accepted']}",
        )


def check(args, case):
    maps, injected = case
    remaining = {(file, i) for file, i in injected if SPEC[maps[file][i][0]][2] == 0}
    work = worker_workspace()
    for file, source in render(maps, set()).items():
        (work / file).write_text(source)
    control = package_cli(args, work, "check", "clean_control")
    expect_diagnostics(control, maps, set(), "clean_control")

    for file, source in render(maps, injected).items():
        (work / file).write_text(source)
    report = package_cli(args, work, "check", "check_refused")
    expect_diagnostics(report, maps, injected, "poison_diagnostics")

    expected_sources = render(maps, remaining)
    safe_repairs = sum(SPEC[maps[file][i][0]][2] for file, i in injected - remaining)
    passes = (safe_repairs, 0) if safe_repairs else (0,)
    for expected_applied in passes:
        report, fix = package_cli(args, work, "fix", "fix_request")
        if not fix["converged"] or len(fix["applied"]) != expected_applied:
            raise Failure("fix_convergence", f"wanted {expected_applied} repairs, got {fix}")
        if any(
            (work / file).read_bytes() != source.encode()
            for file, source in expected_sources.items()
        ):
            raise Failure("fix_convergence", "fix changed bytes outside the expected repairs")
        expect_diagnostics(report, maps, remaining, "fix_convergence")


if __name__ == "__main__":
    raise SystemExit(
        campaign(__doc__, generate, check, package=True, describe=describe, cleanup=cleanup_workers)
    )
