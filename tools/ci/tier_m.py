#!/usr/bin/env python3
"""Plan Linux CI tier M and post its `ci/main` commit status.

    tier_m.py tested REPO HEAD          # newest first-parent ancestor with a completed ci/main
    tier_m.py plan BASE OUT             # fixed set + affected set since BASE (full universe without one)
    tier_m.py shard PLAN I/N            # the shard's leaf labels, one per line
    tier_m.py status REPORTS OUT        # read NEEDS/WINDOW/SHARDS from the environment

`ci/main` is green iff every failing label is in `tools/ci/known-reds.toml`. Known reds
still run and are listed; a label outside the baseline turns it red, naming the label,
the window `<TESTED>..HEAD` and the owner area.
"""

import json
import os
import re
from pathlib import Path
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[2]
BASELINE = ROOT / "tools/ci/known-reds.toml"
CONTEXT = "ci/main"
COMPLETED = {"success", "failure", "error"}
ANCESTORS = 100
# Every tier-M run runs these suites' leaves, whatever changed.
FIXED = (
    "//:hirsel-core-front-unittest", "//:hirsel-core-diag-unittest", "//:hirsel-core-ir-unittest",
    "//:hirsel-core-syntax-unittest", "//:hirsel-core-program-tests-unittest",
    "//:hirsel-core-rt-unittest-openat2", "//:core-driver-comptime-native", "//:core-m1-cranelift",
    "//:store-restore-directory", "//:store-archive-recovery", "//:store-host-recovery",
    "//:core-sdk-recovery", "//:hirsel-cli-unittest", "//:hirsel-pkg-unittest",
    "//:hirsel-core-net-unittest", "//:test-wasm32-compute-dx",
)
DESCRIPTION = 140


def run(*command):
    return subprocess.run(command, cwd=ROOT, check=True, capture_output=True, text=True).stdout


def tested(repo, head):
    """The newest first-parent ancestor-or-self of HEAD with a completed ci/main status."""
    for sha in run("git", "rev-list", "--first-parent", f"--max-count={ANCESTORS}", head).split():
        statuses = json.loads(run("gh", "api", f"repos/{repo}/commits/{sha}/statuses?per_page=100"))
        if any(s["context"] == CONTEXT and s["state"] in COMPLETED for s in statuses):
            return sha
    return ""


def universe():
    lines = run(sys.executable, "tools/toolchain-dist/full-tests", "--list").split()
    return [line.removeprefix("root") for line in lines]


def fixed_leaves(leaves):
    """Each fixed suite's universe leaves; a suite that names none is a plan error."""
    known = set(leaves)
    found = set()
    for suite in FIXED:
        below = {line.removeprefix("root") for line in run(
            ".buck2/bin/buck2", "uquery", f"deps(set({suite}), 2)").split()} & known
        if not below:
            raise SystemExit(f"tier-m: fixed suite {suite} has no test leaf in the universe")
        found |= below
    return found


def affected(base, leaves):
    """Affected leaves since BASE, or None when they cannot be planned."""
    if not base:
        return None
    found = subprocess.run([sys.executable, "tools/affected", "--dry-run", "--base", base],
                           cwd=ROOT, stdout=subprocess.PIPE, text=True)
    if found.returncode:
        return None
    labels = {line for line in found.stdout.split("\n") if line.startswith("//")}
    return labels & set(leaves)


def plan(base, out):
    leaves = universe()
    fixed = fixed_leaves(leaves)
    extra = affected(base, leaves)
    source = f"affected since {base[:12]}" if extra is not None else (
        "full universe: " + ("tools/affected failed" if base else "no tested base"))
    selected = sorted(fixed | (set(leaves) if extra is None else extra))
    Path(out).write_text(json.dumps({"source": source, "targets": selected}, indent=1) + "\n")
    print(f"tier-m: {len(selected)} of {len(leaves)} leaves ({len(fixed)} fixed; {source})")


def shard(plan_path, spec):
    index, total = (int(part) for part in spec.split("/"))
    for label in json.loads(Path(plan_path).read_text())["targets"][index - 1::total]:
        print(label)


def load_baseline(path=BASELINE):
    data = tomllib.loads(Path(path).read_text())
    reds = data["reds"]
    for label, entry in reds.items():
        missing = {"ticket", "owner", "first_red"} - entry.keys()
        if missing or not all(isinstance(entry[key], str) and entry[key] for key in ("ticket", "owner", "first_red")):
            raise ValueError(f"known red {label} needs a ticket, owner and first_red")
    return reds, data["areas"]


def owner_area(label, areas):
    matches = [prefix for prefix in areas if label.startswith(prefix)]
    return areas[max(matches, key=len)] if matches else "unowned (Verification triage)"


def evaluate(failing, missing, baseline, areas, window):
    """(state, description, summary lines) for the failing labels and the shards with no report."""
    reds = sorted(failing | {f"shard:{name}" for name in missing})
    new = [label for label in reds if label not in baseline]
    known = [label for label in reds if label in baseline]
    if new:
        first = new[0]
        description = (f"{len(new)} new red: {first} ({owner_area(first, areas)}) in {window}"
                       + (f" +{len(new) - 1} more" if len(new) > 1 else ""))
        state = "failure"
    else:
        description = f"green, {len(known)} known reds"
        state = "success"
    lines = [f"## ci/main: {state} ({window})", ""]
    if new:
        lines += ["### New reds", "", "| label | owner area |", "|---|---|"]
        lines += [f"| `{label}` | {owner_area(label, areas)} |" for label in new] + [""]
    lines += [f"### Known reds that ran red ({len(known)})", "", "| label | owner | ticket | first red |", "|---|---|---|---|"]
    lines += [f"| `{label}` | {baseline[label]['owner']} | {baseline[label]['ticket']} | `{baseline[label]['first_red'][:12]}` |"
              for label in known]
    return state, description[:DESCRIPTION], lines


def failures(needs, reports, total):
    """Failing labels from the jobs' results and the shard verdict reports; shards with none."""
    failing = set()
    for job, need in needs.items():
        if job in ("plan", "shards"):
            if job == "plan" and need["result"] != "success":
                failing.add("job:plan")
            continue
        gates = json.loads(need.get("outputs", {}).get("gates") or "{}")
        failed = {f"gate:{gate}" for gate, outcome in gates.items() if outcome in ("failure", "cancelled")}
        failing |= failed
        if need["result"] in ("failure", "cancelled") and not failed:
            failing.add(f"job:{job}")
    missing = []
    for index in range(1, total + 1):
        report = Path(reports) / f"tier-m-verdicts-{index}" / "verdicts.json"
        try:
            verdicts = json.loads(report.read_text())["verdicts"]
        except (OSError, ValueError, KeyError):
            missing.append(f"{index}/{total}")
            continue
        failing |= {label.removeprefix("root") for label, verdict in verdicts.items() if verdict != "pass"}
    return failing, missing


def status(reports, out):
    needs = json.loads(os.environ["NEEDS"])
    baseline, areas = load_baseline()
    failing, missing = failures(needs, reports, int(os.environ["SHARDS"]))
    window = re.sub(r"\b([0-9a-f]{12})[0-9a-f]{28}\b", r"\1", os.environ["WINDOW"])
    state, description, lines = evaluate(failing, missing, baseline, areas, window)
    source = needs.get("plan", {}).get("outputs", {}).get("source", "")
    passed = sorted(set(baseline) - failing)
    lines += ["", f"Target set: {source}.",
              f"Known reds that did not fail here ({len(passed)}; passed or not selected): "
              + ", ".join(f"`{label}`" for label in passed)]
    Path(out).write_text(json.dumps({"state": state, "description": description}) + "\n")
    print("\n".join(lines))


def main(argv):
    command, *rest = argv
    if command == "tested":
        print(tested(*rest))
    elif command == "plan":
        plan(*rest)
    elif command == "shard":
        shard(*rest)
    elif command == "status":
        status(*rest)
    else:
        raise SystemExit(f"tier-m: unknown command {command}")


if __name__ == "__main__":
    main(sys.argv[1:])
