"""Publish the controller's correctness and nightly performance status."""

from contextlib import suppress
import json
from pathlib import Path

from perf_board import output, wire
from perf_board.nightly import CROSS_PLACE_ROWS, OUTCOMES, row_metrics


SEVERITY = ("failed", "timed-out", "startup-failed", "refused", "unavailable",
            "deferred", "zero-seeds", "partial", "running", "pending", "ok")


def correctness(catalog, checks):
    declared = {(suite, subject)
                for suite, spec in catalog.suites.items()
                for shard in spec["shards"].values() if shard["kind"] == "check"
                for subject in shard["subjects"]}
    records = {(record["job"], record["subject"]): record for record in checks}
    fields = []
    for suite, label in (("laws", "Laws"), ("vopr", "VOPR")):
        selected = [records.get(key) for key in declared if key[0] == suite]
        present = [record for record in selected if record is not None]
        if not present:
            fields.append(f"{label} awaiting status")
            continue
        outcomes = {record["outcome"] if record is not None else "pending" for record in selected}
        status = next((state for state in SEVERITY if state in outcomes), "unavailable")
        checked = sum(record["checked"] for record in present)
        expected = [record["expected"] for record in present]
        total = f"/{sum(expected)}" if len(present) == len(selected) and None not in expected else ""
        unit = "seeds" if suite == "vopr" else "checked"
        fields.append(f"{label} {status}, {checked}{total} {unit}")

    other = {key[0] for key in declared if key[0] not in ("laws", "vopr")}
    green = {job for job in other if all(records.get(key, {}).get("outcome") == "ok"
                                         for key in declared if key[0] == job)}
    if other:
        fields.append(f"Other checks {len(green)}/{len(other)} jobs ok")
    failures = [record for key, record in records.items()
                if key in declared and record["first_error"]]
    if failures:
        newest = max(failures, key=lambda record: (record["finished_at"] or record["started_at"] or "",
                                                   record["job"], record["subject"]))
        detail = " ".join(newest["first_error"].split())[:240]
        safe = detail.translate(str.maketrans({"<": "&lt;", ">": "&gt;", "|": "\\|", "`": "\\`"}))
        fields.append(f"{newest['job']}/{newest['subject']} at {newest['commit'][:8]} · {safe}")
    return "Correctness · " + " · ".join(fields)


def nightly(state):
    try:
        report = json.loads((state / "nightly/latest.json").read_bytes())
    except FileNotFoundError:
        return "Nightly · 0 rows admitted · awaiting the first qualified run\n\n" + cross_place({})
    admitted = wire.count(report["admitted"], "admitted rows")
    measured = wire.count(report["measured"], "measured rows")
    previous = report["admitted_week_ago"]
    previous = "unavailable" if previous is None else wire.count(previous, "previously admitted rows")
    commit = wire.digest(report["head"], "nightly head", (40,))
    wire.require(report["outcome"] in OUTCOMES, "invalid nightly outcome")
    wire.require(measured <= admitted, "nightly measured count exceeds admission")
    fields = [f"{report['outcome']} at {commit[:12]}",
              f"{measured}/{admitted} admitted rows measured" if admitted else "0 rows admitted"]
    if frames := report["families"].get("frames"):
        paired = wire.count(frames["paired"], "paired Frames rows")
        rows = wire.count(frames["rows"], "Frames rows")
        over = wire.count(report["frames_over"]["head"], "head frames over budget")
        fields.append(f"Frames {paired}/{rows} paired, {over} over budget")
    return f"Nightly · {' · '.join(fields)} · admitted a week ago {previous}\n\n" + cross_place(
        report.get("cross_place", {}))


def cross_place(results):
    wire.object_fields(results, set(), CROSS_PLACE_ROWS)
    lines = ["| Workload | Disk p50 / p99 | Streamed Bucket p50 / p99 |", "| --- | ---: | ---: |"]
    for row, name in CROSS_PLACE_ROWS.items():
        metrics = results.get(row)
        if metrics is None:
            lines.append(f"| {name} | Awaiting qualified measurement | Awaiting qualified measurement |")
            continue
        wire.object_fields(metrics, row_metrics(row))
        def display(backing):
            p50, p99 = (wire.count(metrics[f"{backing}_p{p}_ns"], "cross-Place latency") for p in (50, 99))
            return f"{p50 / 1000:,.1f} / {p99 / 1000:,.1f} µs"
        lines.append(f"| {name} | {display('disk')} | {display('bucket')} |")
    return "\n".join(lines)


def publish(store, catalog, destination, *, wait=True):
    """Replace PERF.md atomically from one correctness snapshot and the latest nightly receipt."""
    destination = Path(destination)
    with output.renderer_lock(store.base, wait=wait):
        with store.snapshot() as db:
            checks = store.check_status(db=db)
            generation = db.execute("SELECT version FROM page_generation WHERE id=1").fetchone()[0]
            rendered = db.execute("SELECT acknowledged_generation FROM page_render WHERE id=1").fetchone()[0]
        content = f"# Hirsel performance\n\n{correctness(catalog, checks)}\n\n{nightly(store.base)}\n".encode()
        previous = None
        with suppress(FileNotFoundError):
            previous = destination.read_bytes()
        if generation != rendered or previous != content:
            output.replace_file(destination, content)
            store.acknowledge_page(generation)
        return generation
