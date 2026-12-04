#!/usr/bin/env python3
"""Make missing, failed and unjustified skipped Mac CI jobs red."""

import json
import os
from pathlib import Path
import re

WORKFLOW = Path(__file__).resolve().parents[2] / ".github/workflows/mac-ci.yml"
SCOPES = {
    "fast": ("mac",),
    "images": ("mac",),
    "host-laws": ("mac",),
    "apfs-cycle": ("mac",),
    "packed-places": ("packed_places",),
}
RELEASE = ("mac", "mac_driver", "mac_compute", "ios_simulator", "nightly_native")
MAC_STEPS = {
    "platform": "Host platform assertion",
    "download": "Linux artifact download",
    "digests": "Linux image digests",
    "keychain": "Keychain bootstrap",
    "images": "Linux-built Mach-O laws",
    "build": "Native backend test build",
    "laws": "Native backend laws",
    "apfs_download": "APFS fixture download",
    "apfs": "Native APFS cycle",
    "apfs_evidence": "APFS receipt validation",
    "apfs_upload": "APFS evidence upload",
    "hygiene": "Mac hygiene",
}


def workflow_jobs(path):
    """Read job names and dependencies from the workflow's jobs mapping."""
    jobs = {}
    needs = {}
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
            needs[current_job] = []
            continue
        if current_job is None:
            continue
        if reading_needs_list:
            if raw.startswith("      - "):
                needs[current_job].append(raw[8:].strip().strip("'\""))
                continue
            reading_needs_list = False
        if raw.startswith("    name:"):
            label = raw.split(":", 1)[1].strip().strip("'\"")
            label = re.sub(r"\s*\(\$\{\{.*?\}\}\)\s*$", "", label)
            jobs[current_job] = label
        elif raw.startswith("    needs:"):
            rest = raw.split(":", 1)[1].strip()
            if not rest:
                reading_needs_list = True
            elif rest.startswith("[") and rest.endswith("]"):
                needs[current_job] = [item.strip().strip("'\"") for item in rest[1:-1].split(",") if item.strip()]
            else:
                needs[current_job] = [rest.strip("'\"")]
    return jobs, needs


def parse_workflow(path=WORKFLOW):
    jobs, needs = workflow_jobs(path)
    if "aggregate" not in jobs:
        raise ValueError(f"{path}: missing aggregate job")
    if not needs["aggregate"]:
        raise ValueError(f"{path}: aggregate job has no needs")
    del jobs["aggregate"]
    return jobs, needs["aggregate"]


def plan(scope, release_cut, control, public, *, workflow=WORKFLOW):
    jobs, needs = workflow_jobs(workflow)
    if scope not in SCOPES:
        raise ValueError(f"unknown Mac CI scope {scope!r}")
    if control not in ("none", "linux-platform", "unexplained-skip"):
        raise ValueError(f"unknown Mac CI control {control!r}")
    if control != "none" and (scope != "fast" or release_cut):
        raise ValueError("Mac CI controls require the fast dispatch")
    if scope == "apfs-cycle" and not public:
        raise ValueError("APFS diagnostics require a public repository")
    if release_cut:
        scope, roots = "release", RELEASE
    else:
        roots = SCOPES[scope]
    pending = list(roots)
    required = {"plan", "aggregate"}
    while pending:
        job = pending.pop()
        if job not in required:
            required.add(job)
            pending.extend(needs[job])
    images = scope in ("fast", "images", "release")
    native = scope in ("fast", "host-laws", "release")
    apfs = public and scope in ("fast", "apfs-cycle") and control == "none"
    parts = ["resident", "contained"] if images else ["apfs"] if apfs else []
    if not parts:
        required.discard("cross")
    reason = f"The {scope} plan does not include this job."
    outputs = {"scope": scope, "control": control, "parts": json.dumps(parts),
               "images": str(images).lower(), "native": str(native).lower(),
               "apfs": str(apfs).lower()}
    if scope == "fast" and not public:
        outputs["apfs_reason"] = "Fast APFS requires a public repository."
    outputs.update({f"{job}_reason": reason for job in jobs if job not in required})
    if control == "linux-platform":
        outputs["cross_reason"] = "The platform negative control needs no image artifacts."
    elif control == "unexplained-skip":
        outputs["mac_reason"] = "The aggregate negative control skips the Linux image build."
    return outputs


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


def aggregate(jobs, *, scope="fast", release_cut=False, control="none", public=True,
              driver_receipts=None, source_commit="", workflow=WORKFLOW):
    workflow_jobs, aggregate_needs = parse_workflow(workflow)
    planned = plan(scope, release_cut, control, public, workflow=workflow)
    observed = jobs.get("plan", {}).get("outputs", {})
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
    drift = [name for name in set(planned) | set(observed)
             if (observed.get(name) or "") != (planned.get(name) or "")]
    if drift:
        failures["mac-plan"] = f"Unexpected plan outputs: {', '.join(sorted(drift))}."
    mac_steps = {"platform", "hygiene"}
    if planned["images"] == "true":
        mac_steps.update(("download", "digests", "images"))
    if planned["native"] == "true":
        mac_steps.update(("keychain", "build", "laws"))
    if planned["apfs"] == "true":
        mac_steps.update(("apfs_download", "apfs", "apfs_evidence", "apfs_upload"))
    for job, label in workflow_jobs.items():
        state = jobs.get(job, {})
        result = state.get("result", "missing")
        reason = planned.get(f"{job}_reason", "")
        outputs = state.get("outputs", {})
        if result == "success" and reason:
            detail = f"ran despite planned exclusion · {reason}"
            failures[f"mac-{job}"] = f"{label}: {detail}."
        elif result == "success":
            detail = "passed"
            if job == "mac":
                for step in sorted(mac_steps):
                    if outputs.get(step) != "success":
                        failures[f"mac-{step}"] = f"{MAC_STEPS[step]} lacks a successful outcome."
            if job == "mac_driver":
                expected = {f"{shard}.sha": source_commit for shard in range(8)}
                if not source_commit or driver_receipts != expected:
                    failures["mac-mac_driver"] = "The eight driver test shards lack exact-source pass receipts."
            if job == "packed_places" and outputs.get("tests") != "success":
                failures["mac-packed_places"] = "Packed Places measurements lack a successful outcome."
        elif result == "skipped" and reason:
            detail = f"skipped · {reason}"
        else:
            detail = "unexpected skip" if result == "skipped" else result
            checks = failed_mac_steps(outputs) if job == "mac" else {}
            failures.update(checks or {f"mac-{job}": f"{label}: {detail}."})
        rows.append(f"- {label}: {detail}")
    if reason := planned.get("apfs_reason"):
        rows.append(f"- APFS cycle: skipped · {reason}")
    rows.append("- S8 store crash cuts: Linux only. The provider fixture requires ELF linker wrapping.")
    return failures, rows


def main():
    scope = os.environ["LANE"]
    release_cut = os.environ["RELEASE_CUT"] == "true"
    control = os.environ["CONTROL"]
    public = os.environ["PUBLIC_REPO"] == "true"
    if "NEEDS" not in os.environ:
        for key, value in plan(scope, release_cut, control, public).items():
            print(f"{key}={value}")
        return 0
    receipts = Path(os.environ["DRIVER_RECEIPTS"])
    driver_receipts = {path.name: path.read_text().strip() for path in receipts.glob("*.sha")}
    failures, rows = aggregate(json.loads(os.environ["NEEDS"]), scope=scope, release_cut=release_cut,
                               control=control, public=public, driver_receipts=driver_receipts,
                               source_commit=os.environ["SOURCE_COMMIT"])
    lines = ["## Mac CI", *rows, "", *[f"- {key}: {detail}" for key, detail in failures.items()]]
    print("\n".join(lines))
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
        print("\n".join(lines), file=summary)
    return bool(failures)


if __name__ == "__main__":
    raise SystemExit(main())
