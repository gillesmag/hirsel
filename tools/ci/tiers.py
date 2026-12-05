#!/usr/bin/env python3
"""Plan Linux CI tiers M and N and post their `ci/main` and `ci/nightly` commit statuses.

    tiers.py tested REPO HEAD            # newest first-parent ancestor with a completed ci/main
    tiers.py plan BASE OUT               # tier M: the fixed set, plus the affected set since BASE when small
    tiers.py shard PLAN I/N              # the shard's leaf labels, one per line
    tiers.py status CONTEXT REPORTS OUT  # read NEEDS/WINDOW/SHARDS (STRICT, HEAD_SHA) from the environment

Tier M never runs the whole universe: without a tested base, when `tools/affected` fails, or when
more than CAP leaves beyond the fixed set are affected, it runs the fixed set (plus the affected
PAST_CAP leaves) and leaves the rest to tier N, which runs every universe leaf nightly in 16 `full-tests --shard` jobs at one SHA.

A status is green iff every failing label is in `tools/ci/known-reds.toml`. Known reds still run
and are listed; a label outside the baseline turns it red, naming the label, the window and the
owner area. `ci/nightly` is also red when its shard reports do not cover the universe exactly once,
and with `known-reds:rot` when a test-target known red passed here and on the previous nightly
(PREVIOUS, that run's results) after its first_red: two consecutive passes, so one lucky pass of an
intermittent red does not drop it. The summary names each rotted entry's owner and TOML lines.
With STRICT (a release call) the baseline is empty: every red fails.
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
# Artifact name prefix of each tier's shard verdict reports.
REPORTS = {"ci/main": "tier-m-verdicts", "ci/nightly": "tier-n-verdicts"}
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
# More affected leaves than this beyond the fixed set make tier M run the fixed set only (B1 measured
# about 178 leaves per shard at over 2h15m); tier N runs them that night.
CAP = 120
DEFERRED = "the rest is ci/nightly's"
# Affected leaves tier M still runs past CAP: a change to the evaluator, IR, layout or either backend
# affects far more than CAP leaves, and the differential is the cheap check that all three agree.
PAST_CAP = ("//:hirsel-core-program-tests-test-native_differential",)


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


def select(fixed, extra, base):
    """(sorted leaves, source) for tier M: the fixed set, plus the affected set when it is small."""
    if extra is None:
        return sorted(fixed), "fixed set only: " + ("tools/affected failed" if base else "no tested base") + \
            f"; {DEFERRED}"
    added = extra - fixed
    if len(added) > CAP:
        kept = added & set(PAST_CAP)
        return sorted(fixed | kept), f"fixed set{' and ' + ', '.join(sorted(kept)) if kept else ''} only: " \
            f"{len(added)} affected leaves exceed {CAP}; {DEFERRED}"
    return sorted(fixed | added), f"affected since {base[:12]}"


def plan(base, out):
    leaves = universe()
    fixed = fixed_leaves(leaves)
    selected, source = select(fixed, affected(base, leaves), base)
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


def evaluate(failing, missing, baseline, areas, window, context=CONTEXT):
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
    lines = [f"## {context}: {state} ({window})", ""]
    if new:
        lines += ["### New reds", "", "| label | owner area |", "|---|---|"]
        lines += [f"| `{label}` | {owner_area(label, areas)} |" for label in new] + [""]
    lines += [f"### Known reds that ran red ({len(known)})", "", "| label | owner | ticket | first red |", "|---|---|---|---|"]
    lines += [f"| `{label}` | {baseline[label]['owner']} | {baseline[label]['ticket']} | `{baseline[label]['first_red'][:12]}` |"
              for label in known]
    return state, description[:DESCRIPTION], lines


def canonical(label):
    return label.removeprefix("root")


def read_reports(reports, prefix, total):
    """{shard index: verdict report} for the shards whose report parses; the others are absent."""
    found = {}
    for index in range(1, total + 1):
        try:
            report = json.loads((Path(reports) / f"{prefix}-{index}" / "verdicts.json").read_text())
            report["verdicts"]
        except (OSError, ValueError, KeyError, TypeError):
            continue
        found[index] = report
    return found


def failures(needs, found, total):
    """Failing labels from the jobs' results and the shard verdict reports; shards with no report."""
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
    missing = [f"{index}/{total}" for index in range(1, total + 1) if index not in found]
    for report in found.values():
        failing |= {canonical(label) for label, verdict in report["verdicts"].items() if verdict != "pass"}
    return failing, missing


def union_problems(found, total, head):
    """Why the shard reports do not partition one universe at HEAD exactly once; [] when they do.

    Every shard I/N must report HEAD, its own shard, the same universe, and a
    selection disjoint from the other shards'; together the selections must equal the universe.
    """
    if len(found) != total:
        return []
    problems, seen = [], {}
    universes = {tuple(sorted(canonical(label) for label in report.get("universe") or ())) for report in found.values()}
    if len(universes) != 1 or not next(iter(universes)):
        return ["the shards report different or empty universes"]
    universe = set(next(iter(universes)))
    for index, report in sorted(found.items()):
        if report.get("sha") != head:
            problems.append(f"shard {index}/{total} tested {str(report.get('sha'))[:12]}, not {head[:12]}")
        if report.get("shard") != f"{index}/{total}":
            problems.append(f"shard {index}/{total} reports shard {report.get('shard')}")
        selected = {canonical(label) for label in report.get("configured") or ()}
        if {canonical(label) for label in report["verdicts"]} != selected:
            problems.append(f"shard {index}/{total} has verdicts for other leaves than it selected")
        for label in selected:
            if label in seen:
                problems.append(f"{label} ran in shards {seen[label]} and {index}")
            seen[label] = index
    if set(seen) != universe:
        missed, extra = sorted(universe - set(seen)), sorted(set(seen) - universe)
        problems += [f"no shard ran {label}" for label in missed] + [f"{label} is outside the universe" for label in extra]
    return problems


def passed_leaves(found):
    """Labels with an explicit pass verdict; a leaf no shard selected is not a pass."""
    return sorted({canonical(label) for report in found.values()
                   for label, verdict in report["verdicts"].items() if verdict == "pass"})


def rotted(baseline, passed, previous, is_ancestor):
    """Test-target known reds that passed in this nightly and the previous one ({sha, passed}),
    recorded red before the previous one ran: `is_ancestor(first_red, previous sha)`. Pure."""
    if not previous:
        return []
    before = {canonical(label) for label in previous.get("passed") or ()}
    return sorted(label for label, entry in baseline.items()
                  if label.startswith("//") and label in passed and label in before
                  and is_ancestor(entry["first_red"], previous["sha"]))


def entry_lines(text, label):
    """The exact lines of `[reds."LABEL"]` in known-reds.toml, through its last key."""
    lines = text.split("\n")
    start = lines.index(f'[reds."{label}"]')
    end = start + 1
    while end < len(lines) and lines[end].strip() and not lines[end].startswith("["):
        end += 1
    return lines[start:end]


def git_is_ancestor(older, newer):
    """A first_red this checkout cannot resolve counts as old."""
    return subprocess.run(["git", "merge-base", "--is-ancestor", older, newer], cwd=ROOT,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode != 1


def previous_results(path):
    """The previous nightly's {sha, passed}, or None when there is none to compare with."""
    try:
        results = json.loads(Path(path).read_text())
    except (OSError, ValueError, TypeError):
        return None
    if isinstance(results, dict) and isinstance(results.get("sha"), str) and isinstance(results.get("passed"), list):
        return results
    return None


def status(context, reports, out):
    needs = json.loads(os.environ["NEEDS"])
    total = int(os.environ["SHARDS"])
    baseline, areas = load_baseline()
    if os.environ.get("STRICT") == "true":
        baseline = {}
    found = read_reports(reports, REPORTS[context], total)
    failing, missing = failures(needs, found, total)
    union = union_problems(found, total, os.environ["HEAD_SHA"]) if context == "ci/nightly" else []
    if union:
        failing.add("shard:union")
    passing = passed_leaves(found)
    rot = []
    if context == "ci/nightly" and baseline:
        previous = previous_results(os.environ.get("PREVIOUS", ""))
        rot = rotted(baseline, set(passing), previous, git_is_ancestor)
        if rot:
            failing.add("known-reds:rot")
    window = re.sub(r"\b([0-9a-f]{12})[0-9a-f]{28}\b", r"\1", os.environ["WINDOW"])
    state, description, lines = evaluate(failing, missing, baseline, areas, window, context)
    if union:
        lines += ["", "### Shard union", ""] + [f"- {problem}" for problem in union]
    if rot:
        text = BASELINE.read_text()
        lines += ["", f"### known-reds:rot ({len(rot)})", "",
                  f"Passed here and on the previous nightly at {previous['sha'][:12]}. Delete these entries "
                  "from tools/ci/known-reds.toml:", ""]
        for label in rot:
            lines += [f"- `{label}` (owner {baseline[label]['owner']}):", "", "  ```toml"]
            lines += [f"  {line}" for line in entry_lines(text, label)] + ["  ```", ""]
    source = needs.get("plan", {}).get("outputs", {}).get("source", "")
    passed = sorted(set(baseline) - failing)
    lines += [""] + ([f"Target set: {source}."] if source else []) + [
        f"Known reds that did not fail here ({len(passed)}; passed or not selected): "
        + ", ".join(f"`{label}`" for label in passed)]
    result = {"state": state, "description": description}
    if context == "ci/nightly":
        # The next nightly reads this as PREVIOUS to find known reds that passed twice.
        result |= {"sha": os.environ["HEAD_SHA"], "passed": passing}
    Path(out).write_text(json.dumps(result) + "\n")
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
        raise SystemExit(f"tiers: unknown command {command}")


if __name__ == "__main__":
    main(sys.argv[1:])
