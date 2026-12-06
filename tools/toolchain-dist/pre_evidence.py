"""Judge a prerelease's main-sentinel test cycle and workspace laws under ci/sentinel's known-reds rule.

The Buck test verdicts come from the finished main-sentinel cycle at the candidate's commit
(state.json["tests_finished"], written by tools/main-sentinel); `cut pre` never runs them again.
That cycle must have run the selection a release requires (SELECTION: the whole full-tests universe,
the `nightly` leaves included) with every chunk's receipt and a definite verdict for every leaf.

A `-pre` tag passes when every red is a ticketed entry in the candidate's `tools/ci/known-reds.toml`,
matched by tools/ci/tiers.py as ci/main, ci/nightly and ci/sentinel match it; each allowed red is
listed in the pre-release notes. Any other tag is strict: every red fails.
"""
from pathlib import Path
import sys

from release_record import check, tag_class

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "tools/ci"), str(ROOT / "tools/buck2")]
from tiers import BOARD_INFRA, evaluate, load_baseline, read_law_labels  # noqa: E402

KNOWN_REDS = Path("tools/ci/known-reds.toml")
# The full-tests universe a release judges: every leaf, the `nightly` ones included.
SELECTION = "universe"


def sentinel_reds(state, commit):
    """The red leaves of the finished main-sentinel test cycle at commit, refusing any other cycle."""
    finished, current = state.get("tests_finished") or {}, state.get("tests") or {}
    if finished.get("sha") != commit:
        check(current.get("sha") != commit, f"the sentinel test cycle at {commit} has not finished")
        check(current.get("previous_sha") != commit,
              f"the sentinel test cycle at {commit} was superseded by the one at {current.get('sha')}")
        check(False, f"no finished sentinel test cycle at {commit}; "
                     f"the latest finished cycle is at {finished.get('sha') or 'no commit'}")
    check(finished.get("selection") == SELECTION,
          f"the sentinel test cycle at {commit} ran the {finished.get('selection') or 'unrecorded'} selection; "
          f"a release requires the {SELECTION} selection")
    chunks, runs = finished.get("chunks"), finished.get("chunk_runs")
    check(isinstance(chunks, int) and chunks > 0 and isinstance(runs, list)
          and [run.get("chunk") for run in runs] == [f"{index}/{chunks}" for index in range(1, chunks + 1)],
          f"the sentinel test cycle at {commit} did not run each of its chunks once")
    reds = finished.get("reds")
    check(finished.get("complete") is True and finished.get("verdict") in ("green", "red")
          and isinstance(reds, dict) and (finished["verdict"] == "red") == bool(reds),
          f"the sentinel test cycle at {commit} has no verdict for every leaf: "
          + "; ".join(finished.get("errors") or [finished.get("verdict") or "no verdict"]))
    return sorted(reds)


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


def judge(state, law_labels, tag, commit, checkout):
    """Allowed reds of one prerelease: the sentinel cycle's red leaves and the law board's red labels."""
    laws = read_law_labels(law_labels)
    return allowed_reds([*sentinel_reds(state, commit), *({BOARD_INFRA} if laws is None else laws)],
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
