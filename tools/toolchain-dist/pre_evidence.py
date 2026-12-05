"""Judge a prerelease's selected tests and workspace laws under ci/sentinel's known-reds rule.

A `-pre` tag passes when every red is a ticketed entry in the candidate's `tools/ci/known-reds.toml`,
matched by tools/ci/tiers.py as ci/main, ci/nightly and ci/sentinel match it; each allowed red is
listed in the pre-release notes. Any other tag is strict: every red fails.
"""
from pathlib import Path
import sys

from release_record import check, decode, tag_class

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "tools/ci"), str(ROOT / "tools/buck2")]
from test_qualification import REDS  # noqa: E402
from tiers import BOARD_INFRA, evaluate, load_baseline, read_law_labels  # noqa: E402

KNOWN_REDS = Path("tools/ci/known-reds.toml")


def selected_reds(body, commit):
    """The red leaves of a complete, fresh, unsharded selected-test report at commit.

    Every universe leaf is a fresh pass or a definite red. Buck's exit code and reported errors are
    tolerated only when a leaf is red, as ci/sentinel tolerates them.
    """
    report = decode(body)
    targets = report.get("universe", [])
    verdicts = report.get("verdicts", {})
    executions = report.get("executions", {})
    configured = report.get("configured", {})
    check(report.get("version") == 1 and report.get("sha") == commit
          and report.get("local_changes") is False and report.get("partial") is False
          and isinstance(targets, list) and targets and all(isinstance(target, str) for target in targets)
          and len(set(targets)) == len(targets)
          and report.get("shard") is None
          and report.get("total_targets") == report.get("selected_targets") == len(targets)
          and isinstance(configured, dict) and configured.keys() == set(targets)
          and all(isinstance(name, str) and name for name in configured.values())
          and isinstance(verdicts, dict) and verdicts.keys() == set(targets)
          and all(verdict in ("pass", *REDS) for verdict in verdicts.values())
          and executions == {label: "fresh" for label, verdict in verdicts.items() if verdict == "pass"},
          "prerelease requires a fresh verdict for every selected target")
    reds = sorted(label for label, verdict in verdicts.items() if verdict != "pass")
    check(reds or (report.get("buck_exit_code") == 0 and report.get("errors") == []),
          "prerelease test run failed with no red leaf: " + "; ".join(report.get("errors") or ["buck2 test failed"]))
    return reds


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


def judge(report, law_labels, tag, commit, checkout):
    """Allowed reds of one prerelease run: the report's red leaves and the law board's red labels."""
    laws = read_law_labels(law_labels)
    return allowed_reds([*selected_reds(Path(report).read_bytes(), commit),
                         *({BOARD_INFRA} if laws is None else laws)], tag, checkout)


def release_notes(notes, known_reds):
    """The prerelease notes with a section naming each allowed red's label, ticket and owner."""
    if not known_reds:
        return notes
    rows = [f"| `{red['label']}` | {red['ticket']} | {red['owner']} |" for red in known_reds]
    return "\n".join([notes.rstrip(), "", "## Known reds", "",
                      f"This prerelease ships with {len(known_reds)} ticketed known reds "
                      "(tools/ci/known-reds.toml):", "",
                      "| label | ticket | owner |", "|---|---|---|", *rows])
