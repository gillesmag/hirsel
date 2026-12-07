"""Verify the configured physical test selection against Buck's reports."""
from collections import defaultdict
from datetime import datetime, timezone
import hashlib
import json
import re
import subprocess
import time

import event_logs
import test_supervisor


VERSION = 1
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


BUCK_LEAF = "tool:buck-leaf-v1"


def utc_day():
    return datetime.now(timezone.utc).date().toordinal()


def rot_day(label, today):
    # A leaf gets a new Depot key on its uncached spot-check day. A failed
    # or missed check cannot be bypassed later with an older signed pass.
    slot = int.from_bytes(hashlib.sha256(label.encode()).digest()[:4], "big") % 7
    return today - (today - slot) % 7


def timestamp_ns(stamp):
    if (isinstance(stamp, list) and len(stamp) == 2 and all(type(n) is int for n in stamp)
            and stamp[0] >= 0 and 0 <= stamp[1] < 10**9):
        return stamp[0] * 10**9 + stamp[1]
    return None


def fresh_result(row, label, platform):
    if not isinstance(row, dict) or not isinstance(row.get("provenance"), dict):
        return False
    run = row["provenance"]
    stamp = timestamp_ns(run.get("event_timestamp"))
    configuration = run.get("configuration")
    return (isinstance(platform, str) and bool(platform) and isinstance(configuration, dict)
            and type(row.get("status")) is int and event_logs.passing_execution(row, fresh=True) == "fresh"
            and run.get("command_kind") in ("RemoteCommand", "LocalCommand") and run.get("command_succeeded") is True
            and type(run.get("signed_exit_code")) is int and run["signed_exit_code"] == 0
            and run.get("suite") == label[3:] and configuration.get("full_name") == platform
            and stamp is not None and stamp <= time.time_ns())


def fresh_producer(producer, claim, epoch):
    """The original qualified Buck test, never a cache hit promoted by a consumer."""
    if not isinstance(producer, dict) or producer.get("claim") != claim or not isinstance(claim, dict):
        return False
    label, platform = claim.get("label"), claim.get("platform")
    if not isinstance(label, str) or not TARGET.fullmatch(label) or not platform:
        return False
    row = producer.get("result")
    if not isinstance(row, dict) or not isinstance(row.get("provenance"), dict):
        return False
    run = row["provenance"]
    configuration = run.get("configuration")
    if not isinstance(configuration, dict) or not isinstance(run.get("digest"), str) or not isinstance(producer.get("sha"), str):
        return False
    now = time.time_ns()
    unix_day = datetime(1970, 1, 1).date().toordinal()
    day_ns = 86400 * 10**9
    today = unix_day + now // day_ns
    rotation = rot_day(label, today)
    started, reported = (timestamp_ns(run.get(field)) for field in ("start_time", "event_timestamp"))
    return (fresh_result(row, label, platform) and run.get("command_kind") == "RemoteCommand"
            and row.get("revision") == producer.get("sha")
            and started is not None and reported is not None
            and (rotation - unix_day) * day_ns <= started <= reported <= now
            and bool(re.fullmatch(r"[0-9a-f]{64}:[0-9]+", run["digest"]))
            and bool(re.fullmatch(r"[0-9a-f]{40}", producer.get("sha") or ""))
            and type(producer.get("epoch")) is int and producer["epoch"] == epoch
            and type(producer.get("day")) is int and claim.get("rotation") == rotation
            and unix_day + started // day_ns <= producer["day"] <= today)


def may_count(verdict, required_gate, required_config, trusted_policy):
    """Count only a current authenticated producer for this exact claim.

    read() uses the installed verifier with the live tester, epoch and dispute
    policy and checks every referenced evidence blob. A retained receipt or
    Buck event cannot assert its own validation.
    """
    if required_gate not in ("sentinel", "release") or not isinstance(verdict, dict):
        return False
    if not isinstance(required_config, dict) or trusted_policy is None:
        return False
    if any(not isinstance(required_config.get(k), str) or not required_config[k] or verdict.get(k) != required_config[k]
           for k in ("key", "config", "domain")):
        return False
    if verdict.get("tier") not in ("sentinel", "release") or verdict.get("hit") is not True:
        return False
    if not all(re.fullmatch("[0-9a-f]{64}", required_config[k]) for k in ("key", "config")):
        return False
    if (type(verdict.get("epoch")) is not int or verdict["epoch"] < 0
            or not isinstance(verdict.get("basis"), dict) or not verdict["basis"].get("testers")
            or not isinstance(verdict.get("evidence"), dict)
            or set(verdict["evidence"]) != {"stdout", "stderr", "laws", "coverage"}):
        return False
    if any(field in required_config and required_config[field] != verdict[field] for field in ("basis", "epoch")):
        return False
    claim = required_config.get("outcome")
    if claim == "Closed":
        claim = "Exhaustive"  # Wire outcome of a closed search.
    outcome = verdict.get("outcome")
    if claim == "Passed":
        if outcome != "Passed":
            return False
    elif (claim not in ("Exhaustive", "Proved", "RefutedExpected", "Sampled")
          or not isinstance(outcome, dict) or list(outcome) != [claim]
          or not isinstance(required_config.get("parameters"), dict)
          or json.dumps(outcome[claim], sort_keys=True) != json.dumps(required_config["parameters"], sort_keys=True)):
        return False
    if (verdict["domain"] == BUCK_LEAF
            and (claim != "Passed" or not fresh_producer(verdict.get("producer"), required_config, verdict["epoch"]))):
        return False
    admitted = trusted_policy.read(required_config)
    return admitted is not None and json.dumps(admitted, sort_keys=True) == json.dumps(verdict, sort_keys=True)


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
            if (run.get("configuration") or {}).get("full_name") != platform or run.get("suite") != label[3:]:
                errors.append(f"{label}: test execution has the wrong configuration or suite")
            elif execution == "cached":
                # RE AC supplies no authenticated producer before V8. Signed
                # Depot leaves are resolved before the Buck command.
                errors.append(f"{label}: cached verdict has no validated original producer")
            elif invocation_valid:
                verdicts[label] = "pass"
    return verdicts, executions, errors
