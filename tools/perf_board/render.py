"""Read and publish the unified board. The dispatcher supplies the output path."""

from pathlib import Path

from perf_board import output, wire
from perf_board.page import Attempt, Measurement, Row, markdown


def _measurement(arm, metric):
    sample = arm["sample"]
    return Measurement(
        sample["metrics"][metric]["value"], sample["commit"], sample["measured_at"], sample["attempt_id"],
        sample["cohort"], sample["host"]["id"], sample["contract"], sample["evidence"], sample["pins"], sample["host"],
    )


def _previous(anchor, host_class, contract):
    return Measurement(
        anchor["value"], anchor["commit"], anchor["measured_at"], anchor["attempt_id"],
        "", host_class, contract, anchor["evidence"], {},
    )


def _slot(scope):
    return scope["suite"], scope["shard"], scope["host_class"]


def _attempt_status(scope):
    attempt, terminal = scope["attempt"], scope["terminal"]
    if attempt is None:
        return None
    state = terminal["disposition"] or terminal["state"]
    if state == "open":
        state = "running" if attempt["claimed_at"] else "scheduled"
    elif terminal["missing_delivery"]:
        state = f"{state} · undelivered"
    reason = terminal["reason"]
    at = (terminal.get("finished_at") or attempt["fenced_at"] or attempt["released_at"]
          or attempt["claimed_at"] or attempt["selected_at"])
    return Attempt(attempt["commit_sha"], state, at, reason, len(terminal["missing_delivery"]), scope["epoch"],
                   scope["non_ok_streak"])


def _matches_policy(arm, policy, engine, metric):
    sample = arm["sample"]
    if (sample["contract"] != policy["contract"]
            or sample["metrics"][metric]["unit"] != policy["metrics"][metric]["unit"]):
        return False
    return all(
        key in sample["pins"] and (expected is None or sample["pins"][key] == expected)
        for key, expected in policy["engines"][engine].items()
    )


def _rows(scope, timing):
    suite, _, host_class = _slot(scope)
    for name, row in scope["rows"].items():
        policy, arms = row["policy"], row["arms"]
        contract = policy["contract"]
        engines = tuple(policy["engines"])
        required = tuple(engine for engine in engines
                         if engine == "hirsel" or engine in policy.get("required_peers", ()))
        for metric, spec in policy["metrics"].items():
            eligible = {}
            statuses = {}
            for engine, arm in arms.items():
                cell = arm["metrics"][metric]
                current = cell["current"]
                shown = cell["last_eligible"]
                if shown is not None and _matches_policy(shown, policy, engine, metric):
                    eligible[engine] = shown
                if arm["current"] is not None:
                    sample = arm["current"]["sample"]
                    if sample["status"] != "ok":
                        statuses[engine] = f"{sample['status']} · {sample['reason']}"
                    elif current is None:
                        statuses[engine] = "metric pending"
                    elif current["comparisons"].get(metric, {}).get("verdict") == "qualifying":
                        statuses[engine] = "qualifying"
            measurements = {engine: _measurement(arm, metric) for engine, arm in eligible.items()}
            hirsel = eligible.get("hirsel")
            comparison = hirsel["comparisons"].get(metric, {}) if hirsel else {}
            anchor = comparison.get("anchor")
            trend = comparison.get("trend", 0)
            yield Row(
                suite, name, metric, host_class, spec["unit"], spec["direction"], engines, required,
                measurements, timing, previous=_previous(anchor, host_class, contract) if anchor else None,
                verdict=comparison.get("verdict"),
                trend_count=comparison.get("trend_count", 0) if spec.get("trend") else None,
                trend="worse" if trend > 0 else "improved" if trend < 0 else None,
                statuses=statuses,
            )


def _view(snapshot, timing):
    rows = []
    attempts = {}
    for scope in snapshot["scopes"]:
        if not scope["rows"]:
            continue
        suite, shard, host = _slot(scope)
        if (suite, shard, host) not in timing:
            continue  # a host class the installed catalog no longer books
        attempt = _attempt_status(scope)
        if attempt:
            attempts.setdefault(suite, {})[f"{shard} · {host}"] = attempt
        rows.extend(_rows(scope, timing[(suite, shard, host)]))
    return rows, attempts


def publish(store, catalog, destination, *, timing, evidence_root, wait=True):
    """Publish one coherent Markdown snapshot and export its pending alert IDs.

    Supply a Timing for each performance (suite, shard, host class), with the first
    scheduled deadline and the next due time. Resolve relative receipt links against
    evidence_root. Call on accepted updates and on idle minute ticks.
    """
    destination = Path(destination)
    with output.renderer_lock(store.base, wait=wait):
        now = wire.utc(store.clock())
        policies = {slot: {"initial_due": window.initial_due, "stale_after": window.stale_after}
                    for slot, window in timing.items() if not (window.standby or window.on_demand)}
        store.evaluate_freshness(catalog, policies, now=now)
        with store.snapshot() as db:
            snapshot = store.board_snapshot(catalog, db=db)
            checks = store.check_status(db=db)
        declared = {
            suite: {subject for shard in spec["shards"].values() if shard["kind"] == "check"
                    for subject in shard["subjects"]}
            for suite, spec in catalog.suites.items()
            if any(shard["kind"] == "check" for shard in spec["shards"].values())
        }
        checks = [record for record in checks
                  if record["job"] not in declared or record["subject"] in declared[record["job"]]]
        rows, attempts = _view(snapshot, timing)
        content = markdown(rows, attempts, checks, now, directory=destination.parent, evidence_root=evidence_root).encode()
        try:
            previous = destination.read_bytes()
        except FileNotFoundError:
            previous = None
        generation = snapshot["generation"]
        if generation != snapshot["rendered_generation"] or previous != content:
            output.replace_file(destination, content)
            store.acknowledge_page(generation)
        if snapshot["alerts"]:
            output.export_alerts(store.base / "alerts", snapshot["alerts"])
            store.acknowledge_alerts(snapshot["alerts"][-1]["id"])
        return generation
