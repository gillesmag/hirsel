"""Refuse incomplete or cached selected tests at the prerelease boundary."""
from release_record import check, decode


def verify_selected_tests(body, commit):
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
          and report.get("buck_exit_code") == 0 and report.get("errors") == []
          and isinstance(configured, dict) and configured.keys() == set(targets)
          and all(isinstance(name, str) and name for name in configured.values())
          and verdicts == dict.fromkeys(targets, "pass")
          and executions == dict.fromkeys(targets, "fresh"),
          "prerelease requires a fresh pass for every selected target")
