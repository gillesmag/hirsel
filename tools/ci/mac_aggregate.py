#!/usr/bin/env python3
"""Make missing, failed and unjustified skipped Mac CI jobs red."""

import json
import os
from pathlib import Path
import re

WORKFLOW = Path(__file__).resolve().parents[2] / ".github/workflows/mac-ci.yml"
MAC_STEPS = {
    "platform": "Host platform assertion",
    "download": "Linux artifact download",
    "digests": "Linux image digests",
    "keychain": "Keychain bootstrap",
    "images": "Linux-built Mach-O laws",
    "build": "Native backend test build",
    "laws": "Native backend laws",
    "hygiene": "Mac hygiene",
}


def parse_workflow(path=WORKFLOW):
    """Derive every non-aggregate job (id -> display name) and aggregate.needs from mac-ci.yml."""
    jobs = {}
    aggregate_needs = None
    in_jobs = False
    current_job = None
    reading_needs_list = False
    for raw in Path(path).read_text(encoding="utf-8").splitlines():
        line = raw.rstrip()
        if not line or line.lstrip().startswith("#"):
            continue
        if not raw.startswith(" "):
            in_jobs = (line == "jobs:")
            current_job = None
            reading_needs_list = False
            continue
        if not in_jobs:
            continue
        if raw.startswith("  ") and not raw.startswith("   ") and line.endswith(":"):
            current_job = line.strip()[:-1]
            reading_needs_list = False
            jobs[current_job] = current_job
            continue
        if current_job is None:
            continue
        if reading_needs_list:
            if raw.startswith("      - "):
                aggregate_needs.append(raw[8:].strip().strip("'\""))
                continue
            reading_needs_list = False
        if raw.startswith("    name:"):
            label = raw.split(":", 1)[1].strip().strip("'\"")
            label = re.sub(r"\s*\(\$\{\{.*?\}\}\)\s*$", "", label)
            jobs[current_job] = label
        elif current_job == "aggregate" and raw.startswith("    needs:"):
            rest = raw.split(":", 1)[1].strip()
            if not rest:
                aggregate_needs = []
                reading_needs_list = True
            elif rest.startswith("[") and rest.endswith("]"):
                aggregate_needs = [item.strip().strip("'\"") for item in rest[1:-1].split(",") if item.strip()]
            else:
                aggregate_needs = [rest.strip("'\"")]
    if "aggregate" not in jobs:
        raise ValueError(f"{path}: missing aggregate job")
    if not aggregate_needs:
        raise ValueError(f"{path}: aggregate job has no needs")
    del jobs["aggregate"]
    return jobs, aggregate_needs


def failed_mac_steps(outputs):
    failures = {}
    for step, label in MAC_STEPS.items():
        if outputs.get(step) != "failure":
            continue
        cases = json.loads(outputs.get(f"{step}_failures") or "[]")
        if cases:
            for case in cases:
                failures[f"mac-{case}"] = f"{label} failed in `{case}`."
        else:
            failures[f"mac-{step}"] = f"{label} failed."
    return failures


def aggregate(jobs, *, workflow=WORKFLOW):
    workflow_jobs, aggregate_needs = parse_workflow(workflow)
    reasons = jobs.get("plan", {}).get("outputs", {})
    failures = {}
    rows = []
    omitted = [job for job in workflow_jobs if job not in aggregate_needs]
    unknown = [job for job in aggregate_needs if job not in workflow_jobs]
    if omitted or unknown:
        parts = []
        if omitted:
            parts.append(f"omits {', '.join(omitted)}")
        if unknown:
            parts.append(f"names unknown {', '.join(unknown)}")
        failures["mac-workflow-needs"] = f"aggregate.needs {'; '.join(parts)}."
    for job, label in workflow_jobs.items():
        state = jobs.get(job, {})
        result = state.get("result", "missing")
        reason = reasons.get(f"{job}_reason", "").strip()
        if job == "mac_driver" and result == "success" and state.get("outputs", {}).get("tests") != "success":
            detail = "missing successful driver test step"
            failures["mac-mac_driver"] = f"{label}: {detail}."
        elif result == "success":
            detail = "passed"
        elif result == "skipped" and reason:
            detail = f"skipped · {reason}"
        else:
            detail = "unexpected skip" if result == "skipped" else result
            checks = failed_mac_steps(state.get("outputs", {})) if job == "mac" else {}
            failures.update(checks or {f"mac-{job}": f"{label}: {detail}."})
        rows.append(f"- {label}: {detail}")
    rows.append("- S8 store crash cuts: Linux only. The provider fixture requires ELF linker wrapping.")
    return failures, rows


def main():
    failures, rows = aggregate(json.loads(os.environ["NEEDS"]))
    lines = ["## Mac CI", *rows, "", *[f"- {key}: {detail}" for key, detail in failures.items()]]
    print("\n".join(lines))
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
        print("\n".join(lines), file=summary)
    return bool(failures)


if __name__ == "__main__":
    raise SystemExit(main())
