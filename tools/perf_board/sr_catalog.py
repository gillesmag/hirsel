"""Performance contracts for the Store and Runner producers."""

from perf_producer import metric, row
from perf_sr import DURABLE_ACK, PROFILES, S4_CELLS, SESSIONS, STORE_COUNTERS, USER_COUNTERS


def store_contract(identifier, *, pins):
    workload, profile, *mode = identifier.split("/")[1:]
    backend = PROFILES[profile]
    if mode == ["fsync"]:
        fields = {"kernel_instructions": metric("instructions:k", integer=True),
                  "wall_seconds": metric("s")}
    else:
        fields = {name: metric(unit, integer=True)
                  for name, _, unit in (USER_COUNTERS if workload == "r1" else STORE_COUNTERS)}
        if workload == "r5":
            del fields["instructions"]
            fields["instructions_per_commit"] = metric("instructions/commit", gate={"percent": 2})
        else:
            fields["instructions"]["gate"] = {"percent": 2}
    return row(("hirsel",), fields, [identifier, backend, "shipping release runtime", "READY/DONE"], pins=pins)


def checkbox_rows(pins):
    result = {}
    for kind in ("converge", "memory-subscribed", "memory-unsubscribed"):
        metrics = ({"toggles_per_second": metric("toggles/s", direction="rate")}
                   if kind == "converge" else {"rss_per_session": metric("B/session", gate={"percent": 10})})
        label = f"checkbox/{kind}/c{SESSIONS}"
        result[label] = row(("hirsel", "rust"), metrics, [kind, SESSIONS, "private", "same wants and loader"],
                            pins=pins, required_peers=["rust"])
    return result


def metal_rows(cells, pins):
    return {f"metal/{cell}/{window}": row(("hirsel",), {name: spec}, [cell, window, 5, 15, DURABLE_ACK], pins=pins)
            for cell in cells for window, name, spec in (
                ("place-cpu", "place_cpu_per_ack", metric("us/ack")),
                ("tps", "tps", metric("transactions/s", direction="rate")),
            )}


def s4_rows(pins):
    engines = ("hirsel", "rust", "spacetimedb")
    metrics = {"tps": metric("transactions/s", direction="rate", aggregation="mean"),
               "p50": metric("ms", aggregation="median"),
               "p99": metric("ms", aggregation="median")}
    return {f"keynote2/{cell}": row(engines, metrics, [cell, 3, 30, 300, DURABLE_ACK,
                                                   "confirmed reads, rotated arms and reopen"],
                                   rounds=3, pins=pins, required_peers=["rust", "spacetimedb"])
            for cell in S4_CELLS}
