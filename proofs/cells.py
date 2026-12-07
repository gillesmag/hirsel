#!/usr/bin/env python3
"""The hosted proofs-tla matrix: one cell per module of the Store, Runner and Fleet models.

    python3 proofs/cells.py plan --tier M|N [--base SHA]   the cells to run, as a JSON list
    python3 proofs/cells.py run CELL --report FILE     run one cell, write its verdict report
    python3 proofs/cells.py verdict PLAN REPORTS OUT   per-cell gates and the run summary

The cells are not a hand list. Each area's runner (proofs/<area>/check_proofs.py --list) names
every check it has and the module it belongs to, and a cell is one module's checks
(`check_proofs.py --module M`). So the cells partition the unsliced run: every baseline, known
hole, mutant, witness, trace replay and model lands in exactly one cell.

`plan` fails when a `.tla` under an area is neither a cell module, a module a cell module
EXTENDS or INSTANCEs, nor that cell's trace wrapper `Trace<Module>`. A new model cannot escape the
matrix that way.

Tier N (linux-full.yml) plans every cell. With a base, Tier M (linux-ci.yml) plans
only cells with changed verification inputs, including transitive TLA+ imports.
Each TLC invocation can then reuse a trusted verdict for its exact inputs.
"""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

from tlc import local_closure

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
AREAS = ("store", "runner", "fleet")
SHARED = {"proofs/formal_tools.py", "proofs/cells.py", "tools/lib/verdict.py", ".github/workflows/formal-proofs.yml"}
# The tools a cell installs besides Java and the TLC jars.
TOOLS = {"Quint": "quint", "Veil": "veil", "python": "none"}
# Cells only tier N runs, and their job timeout in minutes (others take TIMEOUT). The deep Store
# baselines (the fork row and the export lease, S&R review on lane 5369) are 5-25 minutes each on
# 8 workers locally, but the fork row alone took 103 min on a hosted runner (run 47554650272) and
# the pair overran 240 min; 360 is the hosted-runner ceiling. The timeout grows, never the bounds shrink.
# The park model's deep bound (two parks, two unhold settles) is 8 minutes on 2 workers locally.
NIGHTLY = {"store-StoreRetention-deep": 360, "store-StoreStreamPark-deep": 240}
TIMEOUT = 120
COUNTS = re.compile(r"^\s*(\d+)/(\d+) (?:head )?mutants (?:caught|refused)$", re.MULTILINE)


def checker(area):
    return HERE / area / "check_proofs.py"


def listed(area):
    """(module, check) for every check the area's runner has."""
    out = subprocess.run([sys.executable, str(checker(area)), "--list"], capture_output=True, text=True,
                         check=True).stdout
    return [tuple(line.split("\t")[1:3]) for line in out.splitlines() if line.startswith("check\t")]


def cells():
    """Every cell, in a stable order: {cell, area, module, tools}."""
    out = []
    for area in AREAS:
        modules = list(dict.fromkeys(module for module, _ in listed(area)))
        if not modules:
            raise SystemExit(f"proofs/{area}/check_proofs.py --list names no check")
        out += [{"cell": f"{area}-{module}", "area": area, "module": module, "tools": TOOLS.get(module, "tlc"),
                 "timeout": NIGHTLY.get(f"{area}-{module}", TIMEOUT)} for module in modules]
    return out


def model_files(cell, removed=()):
    area = HERE / cell["area"]
    name = cell["module"].split("-", 1)[0]
    roots = [area / f"{name}.tla"]
    if name == cell["module"]:
        roots.append(area / f"Trace{name}.tla")
    files = {path for root in roots if root.is_file() or root in removed for path in local_closure(root, removed)}
    return files, roots


def uncovered(all_cells):
    reached = {path for cell in all_cells for path in model_files(cell)[0]}
    return [f"{path.relative_to(ROOT)} is run by no cell; give its checks to check_proofs.py"
            for area in AREAS for path in sorted((HERE / area).glob("*.tla")) if path not in reached]


def mutated_modules(base):
    """Affected check modules from both sides of each edited mutant list."""
    modules = set()
    for area in ("store", "runner"):
        diff = subprocess.run(["git", "diff", "--no-ext-diff", "--unified=0", base, "HEAD", "--",
                               f"proofs/{area}/mutants.txt"], cwd=ROOT,
                              capture_output=True, text=True, check=True).stdout
        for line in diff.splitlines():
            if line[:1] in ("+", "-") and not line.startswith(("+++", "---")):
                fields = line[1:].split()
                if fields and not fields[0].startswith("#"):
                    modules.add((area, fields[0].removeprefix("Trace")))
    return modules


def selected(cell, changed, mutants):
    area, name = cell["area"], cell["module"].split("-", 1)[0]
    prefix = f"proofs/{area}/"
    if changed & SHARED or f"{prefix}check_proofs.py" in changed or (area, name) in mutants:
        return True
    inputs = [path.removeprefix(prefix) for path in changed if path.startswith(prefix)]
    if name == "python":
        return any(path.startswith("python/") for path in inputs)
    if name == "Quint":
        return "fleet_move.qnt" in inputs
    if name == "Veil":
        return "FleetMoveVeil.lean" in inputs or "proofs/lean_check.py" in changed
    if "proofs/tlc.py" in changed:
        return True
    models, roots = model_files(cell, {HERE / area / path for path in inputs if path.endswith(".tla")})
    if any(str(path.relative_to(ROOT)) in changed for path in models):
        return True
    if any(path.endswith(".cfg") and any(path.startswith(root.stem) for root in roots) for path in inputs):
        return True
    if len(roots) == 1 or not roots[1].is_file():
        return False
    return any(path.startswith("traces/") and path.endswith(".ndjson") or path == "sample_trace.ndjson"
               for path in inputs)


def plan(args):
    all_cells = cells()
    problems = uncovered(all_cells)
    for problem in problems:
        print(f"cells: {problem}", file=sys.stderr)
    if problems:
        return 1
    if args.tier == "M":
        all_cells = [cell for cell in all_cells if cell["cell"] not in NIGHTLY]
        if args.base:
            changed = set(subprocess.run(["git", "diff", "--no-renames", "--name-only", "-z", args.base, "HEAD"],
                                         cwd=ROOT, capture_output=True, text=True, check=True).stdout.split("\0"))
            mutants = mutated_modules(args.base)
            all_cells = [cell for cell in all_cells if selected(cell, changed, mutants)]
    print(json.dumps(all_cells))
    return 0


def run(args):
    cell = next((c for c in cells() if c["cell"] == args.cell), None)
    if cell is None:
        raise SystemExit(f"cells: no cell {args.cell}")
    started = time.monotonic()
    env = dict(os.environ)
    if args.hirsel:
        env["HIRSEL_VERDICT_CLI"] = str(args.hirsel.resolve(strict=True))
    proc = subprocess.Popen([sys.executable, str(checker(cell["area"])), "--module", cell["module"]], cwd=ROOT,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env)
    lines = []
    for line in proc.stdout:
        sys.stdout.write(line)
        sys.stdout.flush()
        lines.append(line)
    code = proc.wait()
    counts = [tuple(map(int, m)) for m in COUNTS.findall("".join(lines))]
    report = {"cell": cell["cell"], "verdict": "pass" if code == 0 else "fail",
              "seconds": round(time.monotonic() - started),
              "mutants": {"caught": sum(c for c, _ in counts), "seeded": sum(s for _, s in counts)},
              "summary": next((l.strip() for l in reversed(lines) if l.startswith("==") or l.startswith("ALL")), "")}
    Path(args.report).write_text(json.dumps(report) + "\n")
    return code


def verdict(args):
    """Gates `{"tla-<cell>": outcome}` for ci/main and ci/nightly, and a summary table on stdout.
    A planned cell without a report failed (its job died before writing one)."""
    planned = json.loads(Path(args.plan).read_text() or "[]")
    reports = {}
    for path in Path(args.reports).rglob("*.json"):
        try:
            report = json.loads(path.read_text())
            reports[report["cell"]] = report
        except (OSError, ValueError, KeyError, TypeError):
            continue
    gates, rows = {}, []
    total = caught = seeded = 0
    for cell in (c["cell"] for c in planned):
        report = reports.get(cell)
        ok = bool(report) and report.get("verdict") == "pass"
        gates[f"tla-{cell}"] = "success" if ok else "failure"
        if report:
            total += report["seconds"]
            caught += report["mutants"]["caught"]
            seeded += report["mutants"]["seeded"]
            mutants = f"{report['mutants']['caught']}/{report['mutants']['seeded']}" if report["mutants"]["seeded"] else "-"
            rows.append(f"| {cell} | {'pass' if ok else '**fail**'} | {mutants} | {report['seconds']} | {report['summary']} |")
        else:
            rows.append(f"| {cell} | **no report** | - | - | |")
    Path(args.out).write_text(json.dumps(gates) + "\n")
    print(f"### proofs-tla: {sum(v == 'success' for v in gates.values())}/{len(gates)} cells green, "
          f"{caught}/{seeded} mutants caught, {total} s of TLC across cells\n")
    print("| cell | verdict | mutants caught | seconds | summary |\n|---|---|---|---|---|")
    print("\n".join(rows))
    return 0


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="command", required=True)
    p = sub.add_parser("plan")
    p.add_argument("--tier", choices=("M", "N"), required=True)
    p.add_argument("--base", default="")
    p.set_defaults(func=plan)
    r = sub.add_parser("run")
    r.add_argument("cell")
    r.add_argument("--report", required=True)
    r.add_argument("--hirsel", type=Path, help="Hirsel with cache verdict get/put (or HIRSEL_VERDICT_CLI)")
    r.set_defaults(func=run)
    v = sub.add_parser("verdict")
    v.add_argument("plan")
    v.add_argument("reports")
    v.add_argument("out")
    v.set_defaults(func=verdict)
    args = ap.parse_args()
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
