"""Judge a prerelease's main-sentinel test cycle and workspace laws under ci/sentinel's known-reds rule.

A release judges the whole full-tests universe at the candidate's commit in two disjoint parts
(SELECTION). The main sentinel's finished cycle there (state.json["tests_finished"], written by
tools/main-sentinel) gives the primary part, `full-tests --primary`: it must have run that selection
with every chunk's receipt and a definite verdict for every leaf, and `cut pre` never runs it again.
`cut pre` runs the rest itself, the nightly delta (the universe less primary, today the `nightly`
leaves), and refuses unless the two parts partition the universe that full-tests lists at the commit.

A `-pre` tag passes when every red is a ticketed entry in the candidate's `tools/ci/known-reds.toml`,
matched by tools/ci/tiers.py as ci/main, ci/nightly and ci/sentinel match it; each allowed red is
listed in the pre-release notes. Any other tag is strict: every red fails.
"""
from pathlib import Path
import sys

from release_record import check, tag_class

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "tools/ci"), str(ROOT / "tools/buck2")]
import sentinel_depot
from test_qualification import REDS  # noqa: E402
from tiers import BOARD_INFRA, evaluate, load_baseline, read_law_labels  # noqa: E402

KNOWN_REDS = Path("tools/ci/known-reds.toml")
# Who runs which part of the full-tests universe a release judges: the sentinel's cycle runs its
# `primary` selection, and `cut pre` runs the `delta`, every universe leaf outside primary.
SELECTION = {"sentinel": "primary", "cut": "delta"}


def sentinel_reds(state, commit):
    """The red leaves of the finished main-sentinel test cycle at commit, refusing any other cycle."""
    finished, current = state.get("tests_finished") or {}, state.get("tests") or {}
    if finished.get("sha") != commit:
        check(current.get("sha") != commit, f"the sentinel test cycle at {commit} has not finished")
        check(current.get("previous_sha") != commit,
              f"the sentinel test cycle at {commit} was superseded by the one at {current.get('sha')}")
        check(False, f"no finished sentinel test cycle at {commit}; "
                     f"the latest finished cycle is at {finished.get('sha') or 'no commit'}")
    check(finished.get("selection") == SELECTION["sentinel"],
          f"the sentinel test cycle at {commit} ran the {finished.get('selection') or 'unrecorded'} selection; "
          f"a release requires the {SELECTION['sentinel']} selection")
    chunks, runs = finished.get("chunks"), finished.get("chunk_runs")
    check(isinstance(chunks, int) and chunks > 0 and isinstance(runs, list)
          and [run.get("chunk") for run in runs] == [f"{index}/{chunks}" for index in range(1, chunks + 1)],
          f"the sentinel test cycle at {commit} did not run each of its chunks once")
    reds = finished.get("reds")
    check(finished.get("complete") is True and finished.get("verdict") in ("green", "red")
          and isinstance(reds, dict) and (finished["verdict"] == "red") == bool(reds),
          f"the sentinel test cycle at {commit} has no verdict for every leaf: "
          + "; ".join(finished.get("errors") or [finished.get("verdict") or "no verdict"]))
    if "leaf_receipts" in finished:
        receipts = finished["leaf_receipts"]
        check(isinstance(receipts, list) and len(receipts) == chunks, "incomplete per-leaf sentinel receipts")
        depot = sentinel_depot.Depot()
        seen, failed = set(), set()
        for index, report in enumerate(receipts, 1):
            verdicts = report["verdicts"]
            check(report["sha"] == commit and report["shard"] == f"{index}/{chunks}"
                  and verdicts.keys() == report["configured"].keys() and not seen.intersection(verdicts)
                  and all(result in ("pass", *REDS) for result in verdicts.values()), "invalid sentinel leaf partition")
            sentinel_depot.confirmed(report, "release", depot)
            seen.update(verdicts)
            failed.update(label for label, result in verdicts.items() if result in REDS)
        check(len(seen) == finished["universe"] and failed == reds.keys(), "sentinel leaf outcomes changed")
    return sorted(reds)


def nightly_delta(state, commit, universe, primary):
    """The universe leaves outside primary, both as `full-tests --list` gives them at commit, refusing a
    primary selection that is not inside the universe or is not the one the sentinel's cycle judged."""
    check(primary and len(set(primary)) == len(primary) and set(primary) <= set(universe),
          f"full-tests at {commit} lists a primary selection that is not inside its universe")
    receipts = state["tests_finished"].get("leaf_receipts")
    if receipts is not None:
        for index, report in enumerate(receipts):
            check(report["verdicts"].keys() == set(sorted(primary)[index::len(receipts)]),
                  "sentinel leaf receipts differ from the candidate primary selection")
    judged = state["tests_finished"].get("universe")
    check(judged == len(primary),
          f"the sentinel test cycle at {commit} judged {judged} leaves; its primary selection has {len(primary)}")
    return sorted(set(universe) - set(primary))


def delta_reds(report, commit, universe, primary):
    """The red leaves of cut pre's nightly delta run (a full-tests verdict report), refusing a run that is
    not at commit, overlaps primary, leaves the two parts short of the universe, or lacks a verdict."""
    verdicts = report.get("verdicts") or {}
    ran, primary = set(verdicts), set(primary)
    check(not verdicts or report.get("sha") == commit,
          f"the nightly delta run tested {report.get('sha')}, not {commit}")
    check(not ran & primary, f"the nightly delta run at {commit} overlaps the sentinel's primary cycle: "
                             + ", ".join(sorted(ran & primary)))
    check(ran | primary == set(universe), f"the sentinel's primary cycle and the nightly delta run at {commit} "
                                          f"do not cover the universe exactly: "
                                          + ", ".join(sorted(set(universe) ^ (ran | primary))))
    unknown = sorted(label for label, outcome in verdicts.items() if outcome not in ("pass", *REDS))
    reds = sorted(label for label, outcome in verdicts.items() if outcome in REDS)
    check(not unknown, f"the nightly delta run at {commit} has no verdict for {', '.join(unknown)}")
    check(reds or not (report.get("buck_exit_code") or report.get("errors")),
          f"the nightly delta run at {commit} failed with no red leaf: "
          + "; ".join(report.get("errors") or ["buck2 test failed"]))
    if "leaf_evidence" in report or "depot" in report.get("executions", {}).values():
        check(report.get("local_changes") is False and report.get("partial") is True
              and report.get("configured", {}).keys() == verdicts.keys(), "unclean or incomplete delta receipt")
        sentinel_depot.confirmed(report, "release", sentinel_depot.Depot())
    return reds


def release_witnesses(reports):
    """Retain the candidate requirements and signed rows for the final tag decision."""
    witnesses = []
    for report in reports:
        if evidence := report.get("leaf_evidence"):
            for label, row in evidence["reused"].items():
                witnesses.append(dict(label=label, platform=report["configured"][label],
                                      claim=evidence["claims"][label], row=row))
    return witnesses


def check_release_witnesses(proof):
    depot = sentinel_depot.Depot()
    for item in proof.get("signed_leaves", ()):
        check(item["label"] == item["claim"].get("label") and item["platform"] == item["claim"].get("platform")
              and sentinel_depot.may_count(item["row"], "release", item["claim"], depot),
              f"{item['label']}: signed leaf no longer qualifies for release")


def allowed_reds(failing, tag, checkout):
    """[{label, ticket, owner}] for the failing labels, or ValueError naming each red with no entry."""
    baseline, areas = load_baseline(Path(checkout) / KNOWN_REDS)
    if tag_class(tag) != "pre":
        baseline = {}
    state, description, _ = evaluate(set(failing), [], baseline, areas, tag, tag)
    if state != "success":
        new = sorted(set(failing) - baseline.keys())
        raise ValueError(f"{description}; not in {KNOWN_REDS}: {', '.join(new)}")
    return [dict(label=label, ticket=baseline[label]["ticket"], owner=baseline[label]["owner"])
            for label in sorted(failing)]


def judge(state, delta, law_labels, tag, commit, checkout):
    """Allowed reds of one prerelease: the sentinel cycle's red leaves, the nightly delta run's (`delta`)
    and the law board's red labels."""
    laws = read_law_labels(law_labels)
    return allowed_reds([*sentinel_reds(state, commit), *delta, *({BOARD_INFRA} if laws is None else laws)],
                        tag, checkout)


def release_notes(notes, known_reds):
    """The prerelease notes with a section naming each allowed red's label, ticket and owner."""
    if not known_reds:
        return notes
    rows = [f"| `{red['label']}` | {red['ticket']} | {red['owner']} |" for red in known_reds]
    return "\n".join([notes.rstrip(), "", "## Known reds", "",
                      f"This prerelease ships with {len(known_reds)} ticketed known reds "
                      "(tools/ci/known-reds.toml):", "",
                      "| label | ticket | owner |", "|---|---|---|", *rows])
