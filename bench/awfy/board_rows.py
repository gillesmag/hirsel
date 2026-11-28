"""Normalize measured and fixed-count rows for the nightly board."""

import json
import math

from law_board import S4_COUNTS


def ratios(samples, fields):
    numerator = samples.get("hirsel", {})
    result = {}
    for side in ("rust", "goose"):
        denominator = samples.get(side, {})
        result[side] = {}
        if numerator.get("status") != "ok" or denominator.get("status") != "ok":
            continue
        for field in fields:
            left, right = float(numerator[field]), float(denominator[field])
            if math.isfinite(left) and math.isfinite(right) and left > 0 and right > 0:
                result[side][field] = left / right
    return result


def read_s4(path, commit):
    if path is None or not path.is_file():
        return
    evidence = json.loads(path.read_text())
    if not isinstance(evidence, dict) or evidence.keys() - S4_COUNTS.keys():
        raise ValueError("unexpected S4 evidence")
    for name, row in evidence.items():
        if not isinstance(row, dict) or row.get("status") not in ("ok", "failed", "incomplete", "missing"):
            raise ValueError(f"S4/{name}: invalid verdict")
        counts = row.get("counts", {})
        if not isinstance(counts, dict) or any(type(value) is not int or value < 0 for value in counts.values()):
            raise ValueError(f"S4/{name}: invalid counts")
        if row["status"] == "ok" and counts != S4_COUNTS[name]:
            raise ValueError(f"S4/{name}: passing verdict requires exact counts")
        yield {
            **{key: row[key] for key in ("status", "workload", "reason", "cases", "observations") if key in row},
            "goal": "S4", "row": name, "commit": commit,
            "expected_counts": S4_COUNTS[name], "metrics": tuple(counts),
            "samples": {"hirsel": {**counts, "status": row["status"]}} if counts else {},
        }
