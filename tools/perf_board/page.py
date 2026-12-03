"""Markdown projection of a single performance board snapshot."""

from collections import Counter, defaultdict
from dataclasses import dataclass, field
from datetime import datetime, timedelta
from fractions import Fraction
import os
import re
from pathlib import Path
from urllib.parse import quote

from perf_board import wire

PEERS = {"rust": "Rust", "goose": "Goose", "spacetimedb": "SpacetimeDB"}
ENGINES = ("hirsel", *PEERS)
STALE_AFTER = {"hourly": 2 * 3600, "six-hourly": 8 * 3600, "nightly": 26 * 3600}
CHECK_SEVERITY = ("failed", "timed-out", "startup-failed", "refused", "unavailable",
                  "deferred", "zero-seeds", "partial", "running", "pending", "ok")
EMPTY = "—"


@dataclass(frozen=True)
class Measurement:
    value: int | float
    commit: str
    measured_at: str
    attempt_id: str
    cohort: str
    host_id: str
    contract: str
    evidence: str
    pins: dict
    host: dict = field(default_factory=dict)


@dataclass(frozen=True)
class Attempt:
    commit: str
    state: str
    at: str
    reason: str | None = None
    outstanding: int = 0
    epoch: int = 0
    non_ok_streak: dict[str, int] = field(default_factory=dict)


@dataclass(frozen=True)
class Timing:
    stale_after: int
    initial_due: str
    next_due: str | None = None
    tip_lag: int | None = None
    # A fallback class is measured only while its primary class is out of starts,
    # so its age is shown and never alerted.
    standby: bool = False
    on_demand: bool = False

    @classmethod
    def for_cadence(cls, cadence, *, initial_due, next_due=None, tip_lag=None, standby=False):
        return cls(STALE_AFTER[cadence], initial_due, next_due, tip_lag, standby)


@dataclass(frozen=True)
class Row:
    suite: str
    name: str
    metric: str
    host: str
    unit: str
    direction: str
    engines: tuple[str, ...]
    required: tuple[str, ...]
    arms: dict[str, Measurement]
    timing: Timing
    previous: Measurement | None = None
    verdict: str | None = None
    trend_count: int | None = None
    trend: str | None = None
    statuses: dict[str, str] = field(default_factory=dict)

    @property
    def key(self):
        return self.suite, self.name, self.metric, self.host


@dataclass(frozen=True)
class Coverage:
    row: Row
    fresh: frozenset[str]
    ratio: Fraction | None
    peer: str | None
    state: str | None


def _datetime(at):
    return datetime.fromisoformat(wire.utc(at))


def _same_acquisition(left, right):
    return (left.attempt_id, left.cohort, left.host_id, left.contract, left.host) == (
        right.attempt_id, right.cohort, right.host_id, right.contract, right.host
    )


def coverage(row, now):
    cutoff = _datetime(now) - timedelta(seconds=row.timing.stale_after)
    fresh = frozenset(engine for engine, arm in row.arms.items() if _datetime(arm.measured_at) > cutoff)
    hirsel = row.arms.get("hirsel")
    peers = set(row.engines) - {"hirsel"}
    if "hirsel" not in row.engines:
        return Coverage(row, fresh, None, None, "peer only")
    if hirsel is None:
        state = "Hirsel qualifying" if row.statuses.get("hirsel") == "qualifying" else "Hirsel pending"
        return Coverage(row, fresh, None, None, state)
    if "hirsel" not in fresh:
        return Coverage(row, fresh, None, None, "stale")
    if not peers:
        return Coverage(row, fresh, None, None, "Hirsel only")

    gaps = {}
    missing = set()
    for engine in sorted(peers):
        peer = row.arms.get(engine)
        if peer is None:
            missing.add("peer pending")
        elif engine not in fresh:
            missing.add("stale peer")
        elif not _same_acquisition(hirsel, peer):
            missing.add("unmatched peer")
        else:
            slower, faster = (hirsel, peer) if row.direction == "cost" else (peer, hirsel)
            if faster.value == 0:
                missing.add("zero denominator")
            else:
                gaps[engine] = _number(slower.value) / _number(faster.value)
    state = ", ".join(sorted(missing)) or None
    peer = max(gaps, key=gaps.get) if gaps else None
    return Coverage(row, fresh, gaps.get(peer), peer, state)


def _number(value):
    return Fraction(str(value))


def _text(value):
    value = " ".join(str(value).split())
    return re.sub(r"([\\`*_{}\[\]<>|&])", r"\\\1", value)


def _utc(at):
    if at is None:
        return EMPTY
    date, time = wire.utc(at).removesuffix("Z").split("T")
    return f"{date} {time.rstrip('0').rstrip('.') if '.' in time else time}Z"


def _link(text, evidence, root, title=""):
    if not evidence:
        return _text(text)
    if evidence.startswith("https://"):
        path = quote(evidence, safe=":/@")
    else:
        path = quote(f"{root}/{evidence}" if root != "." else evidence, safe="/")
    title = _text(title).replace('"', '&quot;')
    suffix = f' "{title}"' if title else ""
    return f"[{_text(text)}]({path}{suffix})"


def _measurement(arm, root):
    if arm is None:
        return EMPTY
    pins = ", ".join(f"{key} {value}" for key, value in sorted(arm.pins.items()))
    title = f"{arm.commit} · {arm.host_id} · {_utc(arm.measured_at)} · attempt {arm.attempt_id} · contract {arm.contract}"
    if pins:
        title += f" · {pins}"
    return _link(f"{arm.value:,}", arm.evidence, root, title)


def _ratio(value):
    if value < Fraction(1, 1000) and value != 0:
        return "&lt;0.001×"
    # Format without converting counts or their ratios to binary floating point.
    rounded = round(value * 1000)
    prefix = "&lt;" if rounded in (1000, 1250, 2000) and value * 1000 < rounded else ""
    whole, decimal = divmod(rounded, 1000)
    return f"{prefix}{whole:,}.{decimal:03d}×"


def _delta(row):
    current = row.arms.get("hirsel")
    if current is None or row.previous is None:
        return EMPTY
    difference = _number(current.value) - _number(row.previous.value)
    if row.previous.value == 0:
        return f"+{current.value:,} {row.unit}"
    percent = 100 * difference / _number(row.previous.value)
    sign = "+" if percent >= 0 else "-"
    whole, decimal = divmod(round(abs(percent) * 100), 100)
    return f"{sign}{whole:,}.{decimal:02d}%"


def _provenance(row):
    groups = defaultdict(list)
    for engine in (*ENGINES, *sorted(row.arms.keys() - set(ENGINES))):
        arm = row.arms.get(engine)
        if arm is None:
            continue
        groups[(arm.commit[:8], arm.host_id, _utc(arm.measured_at))].append(engine)
    lines = [_text(row.host)]
    for provenance, engines in groups.items():
        names = ", ".join(PEERS.get(engine, engine.capitalize()) for engine in sorted(engines))
        prefix = f"{names} · " if len(groups) > 1 else ""
        lines.append(_text(prefix + " · ".join(provenance)))
    return "<br>".join(lines)


def _arm_cell(view, engine, root):
    arm = view.row.arms.get(engine)
    if arm is None:
        return "pending" if engine in view.row.engines else EMPTY
    value = _measurement(arm, root)
    return value if engine in view.fresh else f"{value}<br>stale"


def _table_row(view, root, extra_peers):
    row = view.row
    gap = EMPTY if view.ratio is None else f"{_ratio(view.ratio)} {_text(PEERS.get(view.peer, view.peer))}"
    flags = []
    if view.ratio is not None and view.ratio >= 2:
        flags.append("**≥2×**")
    elif view.ratio is not None and view.ratio >= Fraction(5, 4):
        flags.append("**≥1.25×**")
    if row.verdict:
        flags.append(_text(row.verdict))
    if row.trend_count is not None:
        suffix = f" ({_text(row.trend)})" if row.trend else ""
        flags.append(f"trend {row.trend_count}/7{suffix}")
    if view.state:
        flags.append(_text(view.state))
    for engine, status in sorted(row.statuses.items()):
        label = f"{PEERS.get(engine, engine.capitalize())} {status}"
        if label != view.state:
            flags.append(_text(label))
    delta = _text(_delta(row))
    if row.previous is not None:
        delta += f"<br>Previous {_measurement(row.previous, root)}"
    if flags:
        delta += "<br>" + " · ".join(flags)
    name = f"{row.suite} / {row.name}" if not row.name.startswith(f"{row.suite}/") else row.name
    values = [_arm_cell(view, engine, root) for engine in ENGINES]
    if extra_peers:
        values.append("<br>".join(
            f"{_text(engine)} {_arm_cell(view, engine, root)}"
            for engine in sorted(set(row.engines) - set(ENGINES))
        ) or EMPTY)
    metric = row.unit if row.unit.split(":")[0] == row.metric else f"{row.metric} · {row.unit}"
    return [_text(name), _text(metric), *values, gap, delta, _provenance(row)]


def _checks(records, root):
    def attempted_at(record):
        return record["finished_at"] or record["started_at"]

    def recency(record):
        return wire.utc(at) if (at := attempted_at(record)) else ""

    for job, label in (("laws", "Laws"), ("vopr", "VOPR")):
        selected = [record for record in records
                    if record["job"] == job and (job != "vopr" or record["subject"] == "nightly")]
        if not selected:
            yield f"{label} · awaiting status"
            continue
        if len(selected) > 1:
            outcomes = {record["outcome"] for record in selected}
            worst = next(state for state in CHECK_SEVERITY if state in outcomes)
            checked = sum(record["checked"] for record in selected)
            expected = [record["expected"] for record in selected]
            tally = str(checked) if None in expected else f"{checked}/{sum(expected)}"
            failure = max((record for record in selected if record["first_error"]),
                          key=recency, default=None)
            detail = (" · " + _link(f"{failure['subject']} · {failure['first_error']}", failure["evidence"], root)
                      if failure else "")
            latest = max(selected, key=recency)
            age = f" · latest {latest['commit'][:8]} · {_utc(attempted_at(latest))}"
            yield f"{label} · {worst} · {tally} checked{detail}{age}"
            continue
        record = selected[0]
        count = str(record["checked"])
        if record["expected"] is not None:
            count += f"/{record['expected']}"
        count += " seeds" if job == "vopr" else " checked"
        message = f"{record['subject']} · {record['outcome']} · {count} · {record['commit'][:8]}"
        at = attempted_at(record)
        if at:
            message += f" · {_utc(at)}"
        line = _link(message, record["evidence"], root, f"attempt {record['attempt_id']}")
        if record["last_completed_at"]:
            line += f" · last {'full sweep' if job == 'vopr' else 'complete'} {_utc(record['last_completed_at'])}"
        if record["first_error"]:
            line += f" · {_text(record['first_error'])}"
        yield f"{label} · {line}"


def markdown(rows, attempts, checks, now, *, directory, evidence_root):
    """Project all sections, then globally sort one row per workload, metric and host class."""
    root = os.path.relpath(Path(evidence_root), Path(directory))
    by_suite = defaultdict(list)
    views = [coverage(row, now) for row in rows]
    for view in views:
        by_suite[view.row.suite].append(view)
    lines = ["# Hirsel performance", ""]
    check_lines = tuple(_checks(checks, root))
    for suite, group in sorted(by_suite.items()):
        lines.extend((f"## {_text(suite)}", ""))
        summary = []
        required = [view.row.arms.get(engine) for view in group for engine in view.row.required]
        shown = [arm for arm in required if arm is not None]
        latest = max((arm.measured_at for view in group for arm in view.row.arms.values()), key=_datetime, default=None)
        cutoff = min((arm.measured_at for arm in shown), key=_datetime, default=None)
        incomplete = " · never complete" if len(shown) < len(required) else ""
        age = ""
        if latest:
            minutes = max(0, int((_datetime(now) - _datetime(latest)).total_seconds() // 60))
            hours, minutes = divmod(minutes, 60)
            age = f" ({hours}h {minutes}m old)"
        summary.append(f"Measured through {_utc(cutoff)} · latest valid {_utc(latest)}{age}{incomplete}")
        # Each machine label is its own series, so each counts its own fresh rows.
        for host in sorted({view.row.host for view in group}):
            labelled = [view for view in group if view.row.host == host]
            fresh = sum(engine in view.fresh for view in labelled for engine in view.row.required)
            total = sum(len(view.row.required) for view in labelled)
            if all(view.row.timing.on_demand for view in labelled):
                due = "on demand"
            elif all(view.row.timing.standby for view in labelled):
                due = "fallback"
            else:
                due = "next due " + _utc(min((view.row.timing.next_due for view in labelled
                                              if view.row.timing.next_due), key=_datetime, default=None))
            summary.append(f"{fresh}/{total} fresh · {_text(host)} · {due}")
        for slot, attempt in sorted(attempts.get(suite, {}).items()):
            reason = f" · {_text(attempt.reason)}" if attempt.reason else ""
            outstanding = f" · {attempt.outstanding} deliveries pending" if attempt.outstanding else ""
            epoch = f" · epoch {attempt.epoch}" if attempt.epoch else ""
            streak = ""
            if attempt.non_ok_streak:
                count = sum(attempt.non_ok_streak.values())
                detail = ", ".join(f"{n} {state}" for state, n in attempt.non_ok_streak.items())
                streak = f" · {count} consecutive non-ok ({_text(detail)})"
            summary.append(f"Attempt {_text(slot)} · {attempt.commit[:8]} · {_text(attempt.state)}"
                           f" · {_utc(attempt.at)}{reason}{outstanding}{epoch}{streak}")
        if not attempts.get(suite):
            summary.append("Awaiting first attempt")
        lag = {view.row.timing.tip_lag for view in group if view.row.timing.tip_lag is not None}
        if lag:
            summary.append(f"Canary tip lag {max(lag)} commits")
        states = Counter(state for view in group if view.state for state in view.state.split(", "))
        if states:
            summary.append(" · ".join(f"{count} {state}" for state, count in sorted(states.items())))
        lines.extend(("  \n".join((*summary, *check_lines)), ""))
    if not by_suite:
        lines.extend(("  \n".join(check_lines), ""))
    extra = any(set(row.engines) - set(ENGINES) for row in rows)
    header = ["Section / row", "Metric", "Hirsel", *PEERS.values()]
    if extra:
        header.append("Other peers")
    header.extend(("Worst matched gap", "Baseline Δ / flags", "Machine · SHA · host · measured UTC"))
    align = ["---"] * len(header)
    align[2:6] = ["---:"] * 4

    def table_line(columns):
        return "| " + " | ".join(columns) + " |"

    lines.extend((table_line(header), table_line(align)))
    for view in sorted(views, key=lambda view: (view.ratio is None, -(view.ratio or 0), view.row.key)):
        lines.append(table_line(_table_row(view, root, extra)))
    return "\n".join(lines) + "\n"
