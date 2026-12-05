"""Publish one entry per failure group from a nightly VOPR sweep."""

from collections import Counter
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import sys
import tempfile

from sim_campaign import CANARY


# The runtime's cause line (crates/hirsel-core-rt/src/abi_host.rs format_cause_at):
# `Kind("message") at site` or `Kind at site`. The message is Rust `{:?}` output,
# so it may itself contain quotes, `)` or ` at `; the site is the last token.
CAUSE = re.compile(r'^(Overflow|Bounds|Division|Unwrap|Fail|Cancelled|Capacity|OutOfTime)'
                   r'(?:\(".*"\))? at (\S+)$')
# Keep path:line:col sites; blank quoted values and every other digit run.
TAIL = re.compile(r'(\S+:\d+:\d+\b)|"(?:[^"\\]|\\.)*"|\d+')


def blank(text):
    return TAIL.sub(lambda part: part[1] or ('"_"' if part[0][0] == '"' else 'N'), text)


def site_detail(row):
    """Return the failure site: the runtime cause when one is reported, else the first line, blanked."""
    lines = (row["stderr"].strip() or row["stdout"].strip()).splitlines()
    for line in (row["stderr"] + "\n" + row["stdout"]).splitlines():
        cause = CAUSE.match(line.strip())
        if cause:
            return f"{cause[1]} at {cause[2]}"
    return blank(lines[0]) if lines else ""


def group(row):
    kind = row.get("kind", "seed_red")
    detail = row.get("label") or row.get("failure_class")
    if detail is None and kind in ("seed_red", "deterministic_red"):
        detail = f"exit {row['status']} {site_detail(row)}".rstrip()
    return row["law"], kind, detail


def result_rows(receipt):
    stream = gzip.open(receipt, "rt") if receipt.suffix == ".gz" else receipt.open()
    with stream:
        for line in stream:
            yield json.loads(line)


def deferred(rows):
    """Whether a batch receipt records that Boat deferred its seeds (tools/sim-campaign)."""
    return any(row.get("kind") == "batch_deferred" for row in rows)


def has_seed_results(rows):
    return any((row.get("seed") or 0) > 0 for row in rows)


def expected_canary(row):
    seed = row["seed"]
    return (seed > 0 and row["status"] == seed % 2
            and row["stdout"] == ""
            and row["stderr"] == ("error: ()\n" if seed % 2 else "")
            and (row.get("tape_replay") or {}).get("status") == 0
            and not any(key in row for key in ("recorded_run", "tape_divergence", "timed_out")))


def copy_artifact(source, destination):
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination.parent) as staging:
        staged = Path(staging) / destination.name
        shutil.copy2(source, staged)
        staged.replace(destination)


def retain_tape(run, receipt, name, scratch):
    if not isinstance(name, str) or Path(name).name != name or not name.endswith(".tape"):
        raise ValueError(f"{receipt.name}: invalid tape name {name!r}")
    batch = receipt.name.removesuffix(".jsonl.gz")
    relative = Path("tapes") / batch / name
    source = scratch / f"{batch}.tapes" / name
    if source.stat().st_size == 0:
        raise ValueError(f"{source}: empty tape")
    (run / "tapes").mkdir(mode=0o700, exist_ok=True)
    copy_artifact(source, run / relative)
    return relative.as_posix()


def replay_hint(run, tape, recording):
    with recording.open("rb") as executable:
        digest = hashlib.file_digest(executable, "sha256").hexdigest()
    image = run / "tapes" / "images" / digest
    if not image.is_file():
        copy_artifact(recording, image)
    return shlex.join(["env", "-i", str(image.resolve()), "--hirsel-replay-recording",
                       "same", str((run / tape).resolve())]) + " </dev/null"


def publish(run, *, require_canary=False, probe_reds=(), not_run=False, scratch=None, manifest=None):
    """Write all failure groups. Exit 2 for an unverified sweep, 75 when Boat deferred
    every batch or the sweep dispatched none (`not_run`), 3 for preparation reds."""
    previous = set()
    for report in run.parent.glob("*/failure-groups.jsonl"):
        if report.parent != run:
            with report.open() as stream:
                previous.update(tuple(json.loads(line)["group"]) for line in stream)

    samples = {}
    counts = Counter()
    prepare = run / "prepare.jsonl"
    batches = sorted(run.glob("*.jsonl.gz"))
    receipts = ([prepare] if prepare.is_file() else []) + batches
    canary_ok = not require_canary or bool(batches) or not_run
    deferrals = 0
    empty_batches = []
    artifact_error = False
    for receipt in receipts:
        canary = []
        rows = list(result_rows(receipt))
        batch_deferred = deferred(rows)
        deferrals += batch_deferred
        for row in rows:
            if row.get("kind") == "batch_deferred":
                continue
            if require_canary and row["law"] == CANARY and row.get("seed", 0) > 0:
                canary.append(row)
                if expected_canary(row):
                    continue
            if row.get("status", 0) or (row.get("kind") and row["kind"] != "prepare_skip"):
                key = group(row)
                counts[key] += 1
                sample = {"receipt": receipt.name, "build": row.get("build"),
                          "digest": row.get("digest"), "seed": row.get("seed")}
                for field in ("reason", "sem8_tape_error", "script", "replay"):
                    if field in row:
                        sample[field] = row[field]
                if "sem8_tape" in row:
                    try:
                        if scratch is None:
                            raise ValueError("the tape source is required")
                        sample["sem8_tape"] = retain_tape(run, receipt, row["sem8_tape"], scratch)
                    except (OSError, ValueError) as error:
                        artifact_error = True
                        sample["sem8_tape_error"] = str(error)
                        print(f"{receipt}: could not retain tape: {error}", file=sys.stderr)
                if key not in samples or ("sem8_tape" in sample and "sem8_tape" not in samples[key]):
                    samples[key] = sample
        # A deferred batch ran seed 0 only; its canary seeds were never dispatched.
        if require_canary and receipt.suffix == ".gz" and not batch_deferred:
            if not has_seed_results(rows):
                empty_batches.append(receipt.name)
                continue
            passed = (len(canary) == 2 and {row["seed"] % 2 for row in canary} == {0, 1}
                      and all(expected_canary(row) for row in canary))
            if not passed:
                print(f"{receipt}: missing canary pass or expected red", file=sys.stderr)
                canary_ok = False
    if deferrals:
        key = "boat-dispatch", "batch_deferred", None
        counts[key] = deferrals
        samples[key] = {"receipt": None, "build": None, "digest": None, "seed": None}
    if empty_batches:
        key = "boat-dispatch", "batch_no_seed_results", None
        counts[key] = len(empty_batches)
        samples[key] = {"receipt": empty_batches[0], "build": None, "digest": None, "seed": None}
    if not_run:
        key = "boat-dispatch", "sweep_not_run", None
        counts[key] = 1
        samples[key] = {"receipt": None, "build": None, "digest": None, "seed": None}
    if require_canary and not canary_ok:
        print(f"{run}: no verified canary result", file=sys.stderr)
        key = CANARY, "canary_missing", None
        counts[key] = 1
        samples[key] = {"receipt": None, "build": None, "digest": None, "seed": None}
    for row in probe_reds:
        key = group(row)
        counts[key] += 1
        samples[key] = {"receipt": "receipts.ndjson", "build": row["build"],
                        "seed": None, "hits": row["hits"], "runs": row["runs"],
                        "severity": row["severity"]}
    negatives = run / "negative.jsonl"
    if negatives.is_file():
        for row in result_rows(negatives):
            if not row["rejected"]:
                key = row["oracle"], "negative_control_red", None
                counts[key] = 1
                samples[key] = {"receipt": negatives.name, "seed": None, "exit_status": row["exit_status"]}
    recordings = None
    output = run / "failure-groups.tmp"
    with output.open("w") as report:
        for key, sample in samples.items():
            if tape := sample.get("sem8_tape"):
                try:
                    if recordings is None:
                        recordings = ({law["law"]: law.get("recording") for law in json.loads(manifest.read_text())}
                                      if manifest is not None else {})
                    recording = recordings.get(key[0])
                    if recording is None:
                        raise ValueError("missing recording image")
                    sample["tape_replay_hint"] = replay_hint(run, tape, manifest.parent / recording)
                except (OSError, ValueError, KeyError, TypeError) as error:
                    artifact_error = True
                    sample["tape_replay_hint_error"] = str(error)
                    print(f"{key[0]} seed {sample['seed']}: could not generate a replay hint: {error}",
                          file=sys.stderr)
            print(json.dumps({"group": key, "new": key not in previous, "count": counts[key],
                              **sample}), file=report)
    output.replace(run / "failure-groups.jsonl")
    for (law, _, _), sample in samples.items():
        if script := sample.get("script"):
            print(f"{law} {script['script']}: replay with {sample['replay']}", file=sys.stderr)
        if hint := sample.get("tape_replay_hint"):
            print(f"{law} seed {sample['seed']}: replay with {hint}", file=sys.stderr)
    if not canary_ok or artifact_error:
        return 2
    if empty_batches:
        print(f"{run}: {len(empty_batches)} batch(es) returned no seeded results", file=sys.stderr)
        return 2
    if not_run:
        print(f"{run}: the sweep dispatched no batch; no seeds ran", file=sys.stderr)
        return os.EX_TEMPFAIL
    if require_canary and deferrals == len(batches) and batches:
        print(f"{run}: Boat deferred every batch; no seeds ran", file=sys.stderr)
        return os.EX_TEMPFAIL
    return 3 if any(key[1] == "prepare_red" for key in counts) else 0


if __name__ == "__main__":
    sys.exit(publish(Path(sys.argv[1]).resolve(), require_canary=True))
