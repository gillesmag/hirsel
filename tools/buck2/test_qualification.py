"""Verify the configured physical test selection against Buck's reports."""
from collections import defaultdict
import re
import subprocess

import event_logs
import test_supervisor


VERSION = 1
# The whole universe runs as this many sequential `--shard I/N` Buck commands. The daemon's
# 3-hour idle timeout restarts only when a command starts, so it bounds each command, not the run.
# At -j 4 an eighth of the universe took 25 minutes to 2 hours with cold builds (2026-12-04/05)
# unless a leaf hangs: //:core-store-no-sync never returns and holds its chunk to the timeout.
# Fewer, larger chunks pay less build lead-in and fewer straggler tails.
CHUNKS = 8
TARGET = re.compile(r"(?:root)?//:[a-zA-Z0-9_][a-zA-Z0-9_.-]*")
RE_INFRA = re.compile(r"Internal error \(stage: remote_\w+\)|Remote Execution Error")
FAIL = {event_logs.FAIL, event_logs.FATAL, event_logs.TIMED_OUT}
# Definite red outcomes: a failing body, and one its wall budget (leaf_timeouts.bzl) or Buck's outer
# bound stopped. Both decide the leaf; anything else is unknown.
REDS = ("fail", "timeout")


def canonical_label(name):
    label = name.split(" ", 1)[0].removeprefix("root")
    return label if label.startswith("//") else f"//:{label}"


def configured_targets(root, buck, targets, options=()):
    selected = subprocess.check_output(
        [buck, "cquery", *options, f"set({' '.join(targets)})"], cwd=root, text=True)
    configured = {}
    for line in selected.splitlines():
        name, space, platform = line.partition(" (")
        label = canonical_label(name)
        if not TARGET.fullmatch(name) or not space or not platform.endswith(")") or label in configured:
            raise ValueError(f"invalid or ambiguous configured test target {line!r}")
        configured[label] = platform[:-1]
    if configured.keys() != {canonical_label(label) for label in targets}:
        raise ValueError("configured test query did not return the exact physical selection")
    return configured


def checkout_sha(root):
    return subprocess.check_output(["git", "rev-parse", "--verify", "HEAD"], cwd=root, text=True).strip()


def invocation_errors(invocation, sha, selected):
    errors = []
    if invocation.get("git_revision") != sha or invocation.get("command_error"):
        errors.append("Buck event log revision differs from the selected checkout")
    if not invocation.get("started_at") or not invocation.get("finished_at"):
        errors.append("Buck event log lacks completed command evidence")
    patterns = invocation.get("selected_patterns", ())
    if sorted(map(canonical_label, patterns)) != sorted(selected):
        errors.append("Buck event log patterns differ from the selected test targets")
    return errors


def verify(configured, sha, build, results, invocation, *, returncode, output):
    """Keep red and unknown diagnostics even when a command cannot qualify."""
    verdicts = dict.fromkeys(configured, "unknown")
    executions = {}
    errors = invocation_errors(invocation, sha, configured)
    if returncode == 0 and (build.get("success") is not True or invocation.get("build_status") != 1):
        errors.append("Buck did not report a successful build phase")
    invocation_valid = not errors
    by_label = defaultdict(list)
    for name, result in results:
        label = canonical_label(name)
        by_label[label].append(result)
    build_rows = defaultdict(list)
    for name, result in build.get("results", {}).items():
        build_rows[canonical_label(name)].append(result)
    for label in sorted((by_label.keys() | build_rows.keys()) - configured.keys()):
        errors.append(f"unexpected Buck evidence for {label}")

    for label, platform in configured.items():
        rows = build_rows[label]
        if len(rows) != 1:
            continue
        summary = rows[0]
        if summary.get("success") != "SUCCESS":
            if build.get("error_category") == "USER" and not RE_INFRA.search(output):
                verdicts[label] = "fail"
            continue
        if summary.get("configured", {}).keys() != {platform}:
            errors.append(f"{label}: build report has the wrong configuration")
            continue
        if summary["configured"][platform].get("success") != "SUCCESS":
            continue
        records = by_label[label]
        if len(records) != 1:
            continue
        record = records[0]
        run = record.get("provenance", {})
        if record.get("status") in FAIL:
            # The launcher's supervisor reserves 124 for its deadline and 125 for its own interruption.
            exit_code = run.get("signed_exit_code")
            if record.get("status") == event_logs.TIMED_OUT or exit_code == test_supervisor.TIMED_OUT:
                verdicts[label] = "timeout"
            elif exit_code != test_supervisor.INFRASTRUCTURE:
                verdicts[label] = "fail"
        elif run.get("signed_exit_code") == 0 and (execution := event_logs.passing_execution(record)):
            executions[label] = execution
            if execution == "cached":
                errors.append(f"{label}: cached verdict has no validated original producer")
            elif (run.get("configuration") or {}).get("full_name") != platform or run.get("suite") != label[3:]:
                errors.append(f"{label}: test execution has the wrong configuration or suite")
            elif invocation_valid:
                verdicts[label] = "pass"
    return verdicts, executions, errors
