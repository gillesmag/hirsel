#!/usr/bin/env python3
"""Plan Linux CI tiers M and N and post their `ci/main` and `ci/nightly` commit statuses.

    tiers.py tested REPO HEAD            # newest first-parent ancestor with a completed ci/main
    tiers.py watchdog REPO HEAD          # post ci/watchdog on HEAD (RUN_URL from the environment)
    tiers.py plan BASE OUT               # tier M: the fixed set, plus the affected set since BASE when small
    tiers.py shard PLAN I/N              # the shard's leaf labels, one per line
    tiers.py status CONTEXT REPORTS OUT  # read NEEDS/WINDOW/SHARDS (LAW_PARTS, STRICT, HEAD_SHA) from the environment

`tested` searches the whole first-parent history; a HEAD with no tested ancestor at all fails the
plan job, so its ci/main is red (job:plan) rather than a silently smaller run. Tier M never runs the whole universe: when `tools/affected` fails, or
when more than CAP leaves beyond the fixed set are affected, it runs the fixed set (plus the affected
PAST_CAP leaves) and leaves the rest to tier N, which runs every universe leaf nightly in 16 `full-tests --shard` jobs at one SHA.

`ci/watchdog` is red when the newest `ci/nightly` on main is older than NIGHTLY_HOURS (or there is
none), or when a first-parent main commit older than CADENCE_HOURS has no tested descendant-or-self,
that is, it is newer than the newest commit carrying a completed `ci/main` or a successful
`ci/sentinel` (the host sentinel's complete run of the primary universe, every leaf but those
labelled `nightly`, at that one SHA, under this
file's known-reds rule with that SHA's baseline). A commit's age
is its committer date, which `land-main.sh`'s rebase sets at landing.
It is posted by every tier-M main run and by watchdog.yml from GitHub's schedule, the one clock off
the host whose timer (cadence.py) dispatches both tiers.

A status is green iff every failing label is in `tools/ci/known-reds.toml`. Known reds still run
and are listed; a label outside the baseline turns it red, naming the label, the window and the
owner area. `ci/nightly` is also red when its shard reports do not cover the universe exactly once.
Its summary reports `known-reds:rot`, without turning it red, when a test-target known red passed
here and on the previous nightly (PREVIOUS, that run's results) after its first_red: two consecutive
passes, so one lucky pass of an intermittent red does not drop it. It names each rotted entry's owner
and TOML lines.
With STRICT (a release call) the baseline is empty: every red fails.

Tier N's law-board job runs the workspace members in LAW_PARTS parts (one member per part would
not fit: the runner member alone takes two hours on a hosted runner). Each part names each red law
with its own label (`law:<package>@<major>/<module>/<law>`, or `law:<package>@<major>:infra` for a
member that failed with no red law to name; see core/tools/law_board.py) in its LAW_LABELS list and
counts the members that completed a test body in LAW_BODIES. The board is red as `law:board:infra`
when any part's list is missing or unreadable, when no part counts a completed body, or when the job
failed with no label at all.
"""

from datetime import datetime, timezone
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
# The law-board job's parts write their labels list and body count under the tier's reports
# directory as LAW_PART-<part>/{LAW_LABELS,LAW_BODIES}.
LAW_BOARD = "law-board"
LAW_PART = "tier-n-law-board"
LAW_LABELS = "labels.json"
LAW_BODIES = "bodies.json"
BOARD_INFRA = "law:board:infra"
# Artifact name prefix of each tier's shard verdict reports.
REPORTS = {"ci/main": "tier-m-verdicts", "ci/nightly": "tier-n-verdicts"}
COMPLETED = {"success", "failure", "error"}
# The statuses that make a commit tested, with the states that count: tier M's base needs ci/main;
# the watchdog also counts a successful ci/sentinel.
TIER_M = {CONTEXT: COMPLETED}
COVERED = {CONTEXT: COMPLETED, "ci/sentinel": {"success"}}
# Commits per GraphQL status lookup.
BATCH = 100
NIGHTLY_HOURS = 30
CADENCE_HOURS = 2
# Every tier-M run runs these suites' leaves, whatever changed.
FIXED = (
    "//:hirsel-core-front-unittest", "//:hirsel-core-diag-unittest", "//:hirsel-core-ir-unittest",
    "//:hirsel-core-syntax-unittest", "//:hirsel-core-program-tests-unittest",
    "//:hirsel-core-rt-unittest-openat2", "//:core-driver-comptime-native", "//:core-m1-cranelift",
    "//:store-restore-directory", "//:store-host-recovery",
    "//:core-sdk-recovery", "//:hirsel-cli-unittest", "//:hirsel-cli-launcher-unittest", "//:hirsel-cli-operator-unittest", "//:hirsel-pkg-unittest",
    "//:hirsel-pkg-registry-unittest",
    "//:hirsel-core-net-unittest", "//:hirsel-rt-reactor-unittest", "//:test-wasm32-compute-dx",
    "//:hirsel-core-program-tests-test-wasm_differential", "//:core-wasm-parity-smoke",
)
DESCRIPTION = 140
# More affected leaves than this beyond the fixed set make tier M run the fixed set only (B1 measured
# about 178 leaves per shard at over 2h15m); tier N runs them that night.
CAP = 120
DEFERRED = "the rest is ci/nightly's"
# Affected leaves tier M still runs past CAP: a change to the evaluator, IR, layout or either backend
# affects far more than CAP leaves, and the differential is the cheap check that all three agree.
PAST_CAP = ("//:hirsel-core-program-tests-test-native_differential",)
# Affected leaves tier M never plans: the wasm32 parity sweep's shards (29 of them follow any core/std
# or compute driver change). Tier N runs them all; tier M runs the fixed smoke leaf, plus front_cases
# 7/8 from linux-ci.yml's wasm-parity path gate.
NIGHTLY_ONLY = ("//:core-wasm-parity-",)


def run(*command):
    return subprocess.run(command, cwd=ROOT, check=True, capture_output=True, text=True).stdout


def completed(repo, shas, contexts):
    """The SHAs among SHAS carrying any of CONTEXTS ({context: states}) in a counted state, in one
    GraphQL request."""
    owner, name = repo.split("/")
    aliases = dict(zip((f"s{index}" for index in range(len(contexts))), contexts))
    wanted = " ".join(f'{alias}: context(name: "{context}") {{ state }}' for alias, context in aliases.items())
    fields = " ".join(f'c{i}: object(oid: "{sha}") {{ ... on Commit {{ oid status {{ {wanted} }} }} }}'
                      for i, sha in enumerate(shas))
    query = f'query {{ repository(owner: "{owner}", name: "{name}") {{ {fields} }} }}'
    found = json.loads(run("gh", "api", "graphql", "-f", f"query={query}"))["data"]["repository"]
    return {commit["oid"] for commit in found.values() if commit and any(
        (((commit.get("status") or {}).get(alias) or {}).get("state") or "").lower() in contexts[context]
        for alias, context in aliases.items())}


def tested(repo, head, contexts=TIER_M):
    """The newest first-parent ancestor-or-self of HEAD that CONTEXTS count as tested, or None."""
    shas = run("git", "rev-list", "--first-parent", head).split()
    for start in range(0, len(shas), BATCH):
        batch = shas[start:start + BATCH]
        done = completed(repo, batch, contexts)
        for sha in batch:
            if sha in done:
                return sha
    return None


def newest_nightly(repo):
    """(sha, posted) of the newest ci/nightly status on a linux-full main run, or None."""
    shas = run("gh", "api", f"repos/{repo}/actions/workflows/linux-full.yml/runs?branch=main&per_page=30",
               "--jq", ".workflow_runs[].head_sha").split()
    for sha in dict.fromkeys(shas):
        statuses = json.loads(run("gh", "api", f"repos/{repo}/commits/{sha}/statuses?per_page=100"))
        posted = [s["created_at"] for s in statuses if s["context"] == "ci/nightly"]
        if posted:
            return sha, datetime.fromisoformat(max(posted).replace("Z", "+00:00"))
    return None


def cadence_problems(repo, head, now):
    problems = []
    nightly = newest_nightly(repo)
    if nightly is None:
        problems.append("no ci/nightly on any Linux full main run")
    elif (hours := (now - nightly[1]).total_seconds() / 3600) > NIGHTLY_HOURS:
        problems.append(f"newest ci/nightly ({nightly[0][:12]}) is {hours:.0f} h old, over {NIGHTLY_HOURS} h")
    base = tested(repo, head, COVERED)
    if base is None:
        problems.append(f"no first-parent ancestor of {head[:12]} carries a completed {CONTEXT} or successful ci/sentinel")
        return problems
    untested = run("git", "rev-list", "--first-parent", "--reverse", f"{base}..{head}").split()
    if untested:
        landed = datetime.fromtimestamp(int(run("git", "show", "-s", "--format=%ct", untested[0])), timezone.utc)
        if (hours := (now - landed).total_seconds() / 3600) > CADENCE_HOURS:
            problems.append(f"{untested[0][:12]} landed {hours:.1f} h ago untested, as is every descendant "
                            f"(newest tested {base[:12]}, {len(untested)} untested)")
    return problems


def watchdog(repo, head):
    """Post ci/watchdog on HEAD: red when tier N or tier M has stopped covering main."""
    try:
        problems = cadence_problems(repo, head, datetime.now(timezone.utc))
        state = "failure" if problems else "success"
        description = "; ".join(problems) if problems else \
            f"ci/nightly within {NIGHTLY_HOURS} h; every main commit over {CADENCE_HOURS} h old is tested"
    except (subprocess.CalledProcessError, KeyError, ValueError) as error:
        problems = [f"could not read the statuses: {error}"]
        state, description = "error", problems[0]
    print("\n".join(["## ci/watchdog", ""] + [f"- {line}" for line in problems or [description]]))
    if len(description) > DESCRIPTION:
        description = description[:DESCRIPTION - 1] + "…"
    run("gh", "api", f"repos/{repo}/statuses/{head}", "-f", "context=ci/watchdog", "-f", f"state={state}",
        "-f", f"description={description}", "-f", f"target_url={os.environ['RUN_URL']}")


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
    found = subprocess.run([sys.executable, "tools/affected", "--dry-run", "--base", base],
                           cwd=ROOT, stdout=subprocess.PIPE, text=True)
    if found.returncode:
        return None
    labels = {line for line in found.stdout.split("\n") if line.startswith("//")}
    return labels & set(leaves)


def select(fixed, extra, base):
    """(sorted leaves, source) for tier M: the fixed set, plus the affected set when it is small."""
    if extra is None:
        return sorted(fixed), f"fixed set only: tools/affected failed; {DEFERRED}"
    added = {label for label in extra - fixed if not label.startswith(NIGHTLY_ONLY)}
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


def read_law_labels(path):
    """The law board's red labels in its `--labels` list at PATH, or None when it is missing or malformed."""
    try:
        labels = json.loads(Path(path).read_text())
    except (OSError, ValueError):
        return None
    if isinstance(labels, list) and all(isinstance(label, str) and label.startswith("law:") for label in labels):
        return set(labels)
    return None


def read_law_board(reports, parts):
    """The union of the law board's PARTS label lists under REPORTS, with BOARD_INFRA when a part's list
    is missing or malformed or when no part completed a test body; None when the tier has no board."""
    if not parts:
        return None
    labels, bodies = set(), 0
    for part in range(1, parts + 1):
        directory = Path(reports) / f"{LAW_PART}-{part}"
        found = read_law_labels(directory / LAW_LABELS)
        if found is None:
            labels.add(BOARD_INFRA)
            continue
        labels |= found
        try:
            count = json.loads((directory / LAW_BODIES).read_text())
        except (OSError, ValueError):
            count = None
        if not isinstance(count, int) or isinstance(count, bool) or count < 0:
            labels.add(BOARD_INFRA)
            continue
        bodies += count
    if not bodies:
        labels.add(BOARD_INFRA)
    return labels


def failures(needs, found, total, laws=None):
    """Failing labels from the jobs' results, the shard verdict reports and the law board's labels
    (LAWS, None when it wrote none); shards with no report."""
    failing = set()
    for job, need in needs.items():
        if job == LAW_BOARD:
            failing |= {BOARD_INFRA} if laws is None or (need["result"] != "success" and not laws) else laws
            continue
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
    laws = read_law_board(reports, int(os.environ.get("LAW_PARTS") or 0))
    failing, missing = failures(needs, found, total, laws)
    union = union_problems(found, total, os.environ["HEAD_SHA"]) if context == "ci/nightly" else []
    if union:
        failing.add("shard:union")
    passing = passed_leaves(found)
    rot = []
    if context == "ci/nightly" and baseline:
        previous = previous_results(os.environ.get("PREVIOUS", ""))
        rot = rotted(baseline, set(passing), previous, git_is_ancestor)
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
        base = tested(*rest)
        if base is None:
            raise SystemExit(f"tier-m: no first-parent ancestor of {rest[1][:12]} carries a completed {CONTEXT}")
        print(base)
    elif command == "watchdog":
        watchdog(*rest)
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
