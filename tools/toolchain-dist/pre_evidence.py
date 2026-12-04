"""Refuse incomplete or cached selected tests at the prerelease boundary."""
from release_record import check, decode


def verify_selected_tests(body):
    report = decode(body)
    targets = report.get("universe", [])
    verdicts = report.get("verdicts", {})
    executions = report.get("executions", {})
    check(isinstance(targets, list) and targets and len(set(targets)) == len(targets)
          and report.get("shard") is None
          and report.get("total_targets") == report.get("selected_targets") == len(targets)
          and report.get("buck_exit_code") == 0 and report.get("errors") == []
          and verdicts == dict.fromkeys(targets, "pass")
          and executions == dict.fromkeys(targets, "fresh"),
          "prerelease requires a fresh pass for every selected target")
