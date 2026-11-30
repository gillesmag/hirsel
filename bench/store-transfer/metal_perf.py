"""Read a short durable-transfer window and its post-round reopen receipt."""

import json
from pathlib import Path


def read_window(row, assets):
    _, cell, window = row.split("/")
    path = Path(assets["result"])
    report = json.loads(path.read_text())
    reopen = Path(assets["reopen"])
    verified, = (json.loads(line)["verified"] for line in reopen.read_text().splitlines()
                 if line.startswith('{"verified"'))
    result = report["result"]
    settings = assets["window"]
    if (report["connector"] != "hirsel" or report["pipelined"] is not ("-40-" in cell)
            or (report["pipelined"] and report["max_inflight_per_worker"] != 40)):
        raise ValueError("Metal client used a different connector or pipeline")
    raw = dict(settings, totals=report["verify"]["totals"],
               reopened_totals=verified["totals"], failures=result["failed"])
    if window == "place-cpu":
        before, after = json.loads(Path(assets["cpu_window"]).read_text())
        first, last = (int(dict(line.split() for line in reading["cpu"].splitlines())["usage_usec"])
                       for reading in (before, after))
        if int(after["time"]) <= int(before["time"]) or last <= first:
            raise ValueError("Metal cgroup counters must advance across the Place window")
        raw.update(place_cpu_us=last - first, acks_through_drain=result["completed_total"])
    elif window == "tps":
        raw.update(acks_in_window=result["samples"])
    return raw, path.parent
