"""Publication, frozen ancestors, and alert transitions in the receiver transaction."""

from decimal import Decimal
import json
from pathlib import Path
from statistics import median
import subprocess
import sys

from perf_board import wire
from perf_board.wire import require

# The same work/build comparison used by the native measurement receipts.
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "bench/awfy"))
import receipt_identity

SCHEMA = """
CREATE TABLE IF NOT EXISTS board_scope (
    suite TEXT NOT NULL, shard TEXT NOT NULL, host_class TEXT NOT NULL,
    epoch INTEGER NOT NULL DEFAULT 0, minimum_generation INTEGER NOT NULL DEFAULT 0,
    attempt_id TEXT REFERENCES attempt,
    PRIMARY KEY (suite, shard, host_class)
);
CREATE TABLE IF NOT EXISTS publication (
    attempt_id TEXT NOT NULL, row TEXT NOT NULL, engine TEXT NOT NULL, epoch INTEGER NOT NULL,
    PRIMARY KEY (attempt_id, row, engine),
    FOREIGN KEY (attempt_id, row, engine) REFERENCES sample
);
CREATE TABLE IF NOT EXISTS comparison (
    attempt_id TEXT NOT NULL, row TEXT NOT NULL, metric TEXT NOT NULL, series TEXT NOT NULL,
    baseline_attempt_id TEXT REFERENCES attempt, verdict TEXT NOT NULL, anchor INTEGER NOT NULL,
    trend INTEGER NOT NULL, trend_count INTEGER NOT NULL,
    PRIMARY KEY (attempt_id, row, metric)
);
CREATE INDEX IF NOT EXISTS comparison_series ON comparison(series, row, metric);
CREATE INDEX IF NOT EXISTS attempt_scope ON attempt(suite, shard, host_class, generation);
CREATE TABLE IF NOT EXISTS frozen_ancestor (
    attempt_id TEXT NOT NULL REFERENCES attempt, ancestor_id TEXT NOT NULL REFERENCES attempt,
    PRIMARY KEY (attempt_id, ancestor_id)
);
CREATE TABLE IF NOT EXISTS incident (
    id INTEGER PRIMARY KEY, rule TEXT NOT NULL, series TEXT NOT NULL,
    opened_at TEXT NOT NULL, closed_at TEXT,
    candidate_event_id TEXT REFERENCES event, baseline_event_id TEXT REFERENCES event
);
CREATE UNIQUE INDEX IF NOT EXISTS open_incident ON incident(rule, series) WHERE closed_at IS NULL;
CREATE TABLE IF NOT EXISTS alert (
    id INTEGER PRIMARY KEY, incident_id INTEGER NOT NULL REFERENCES incident,
    transition TEXT NOT NULL, at TEXT NOT NULL, details TEXT NOT NULL,
    UNIQUE (incident_id, transition)
);
CREATE TABLE IF NOT EXISTS page_generation (
    id INTEGER PRIMARY KEY CHECK (id=1), version INTEGER NOT NULL
);
INSERT OR IGNORE INTO page_generation VALUES (1, 0);
CREATE TABLE IF NOT EXISTS fence_outcome (
    attempt_id TEXT PRIMARY KEY REFERENCES attempt, disposition TEXT NOT NULL
);
CREATE VIEW IF NOT EXISTS accepted_value AS
    SELECT a.suite, a.shard, a.commit_sha, a.host_class, a.generation, a.rowid AS selection_order,
           p.epoch, o.*, s.event_id, s.contract, s.cohort, s.host_id, s.measured_at, s.evidence,
           c.series, c.baseline_attempt_id, c.verdict, c.anchor, c.trend, c.trend_count
    FROM publication p JOIN attempt a USING(attempt_id)
    JOIN sample s USING(attempt_id,row,engine) JOIN observation o USING(attempt_id,row,engine)
    LEFT JOIN comparison c ON o.engine='hirsel'
        AND c.attempt_id=o.attempt_id AND c.row=o.row AND c.metric=o.metric;
CREATE VIEW IF NOT EXISTS row_result AS
    SELECT * FROM (SELECT accepted_value.*, ROW_NUMBER() OVER (
        PARTITION BY suite,row,commit_sha,host_class,engine,metric ORDER BY generation DESC,selection_order DESC
    ) AS preference FROM accepted_value) WHERE preference=1;
CREATE VIEW IF NOT EXISTS display_cell AS
    SELECT * FROM (SELECT accepted_value.*, ROW_NUMBER() OVER (
        PARTITION BY suite,shard,row,host_class,engine,metric ORDER BY generation DESC,selection_order DESC
    ) AS preference FROM accepted_value JOIN board_scope USING(suite,shard,host_class,epoch))
    WHERE preference=1;
"""


def bump(db):
    db.execute("UPDATE page_generation SET version=version+1 WHERE id=1")


def _scope(attempt):
    return tuple(attempt[name] for name in ("suite", "shard", "host_class"))


def _ancestors(attempt, commits):
    declared = wire.decode(attempt["booking"]).get("ancestors")
    if declared is not None:
        return set(declared)
    commit = attempt["commit_sha"]
    if not (commits - {commit}):
        return set()
    result = subprocess.run(["git", "rev-list", "--first-parent", commit],
                            cwd=Path(__file__).resolve().parents[2], capture_output=True, text=True)
    require(result.returncode == 0, f"cannot verify first-parent ancestry for {commit}")
    return set(result.stdout.splitlines()) - {commit}


def select(db, attempt):
    """Publish a new claimed selection and freeze all then-eligible ancestor attempts."""
    if attempt["purpose"] != "ordinary":
        return
    scope = _scope(attempt)
    db.execute("INSERT OR IGNORE INTO board_scope(suite,shard,host_class) VALUES (?,?,?)", scope)
    head = db.execute("""SELECT b.*, a.commit_sha, a.generation, a.rowid AS selection_order FROM board_scope b
        LEFT JOIN attempt a USING(attempt_id) WHERE b.suite=? AND b.shard=? AND b.host_class=?""", scope).fetchone()
    order = db.execute("SELECT rowid FROM attempt WHERE attempt_id=?", (attempt["attempt_id"],)).fetchone()[0]
    generation = attempt["generation"]
    if generation < head["minimum_generation"] or (
        head["attempt_id"] is not None and (generation, order) <= (head["generation"], head["selection_order"])
    ):
        return
    candidates = db.execute("""SELECT DISTINCT v.attempt_id, v.commit_sha FROM accepted_value v
        WHERE v.suite=? AND v.shard=? AND v.host_class=? AND v.epoch=? AND v.engine='hirsel'
          AND v.anchor=1 AND v.generation <= ?""", (*scope, head["epoch"], generation)).fetchall()
    commits = {candidate["commit_sha"] for candidate in candidates}
    if head["commit_sha"] is not None:
        commits.add(head["commit_sha"])
    ancestors = _ancestors(attempt, commits)
    require(head["commit_sha"] is None or head["commit_sha"] in ancestors | {attempt["commit_sha"]},
            "main ancestry changed; re-anchor before claiming")
    db.executemany("INSERT INTO frozen_ancestor VALUES (?,?)",
                   ((attempt["attempt_id"], candidate["attempt_id"]) for candidate in candidates
                    if candidate["commit_sha"] in ancestors and candidate["commit_sha"] != attempt["commit_sha"]))
    db.execute("UPDATE board_scope SET attempt_id=? WHERE suite=? AND shard=? AND host_class=?",
               (attempt["attempt_id"], *scope))
    bump(db)


def is_head(db, attempt_id):
    return db.execute("SELECT epoch FROM board_scope WHERE attempt_id=?", (attempt_id,)).fetchone()


def current(db, attempt, now):
    if attempt["purpose"] != "ordinary" or attempt["fenced_at"] is not None:
        return None
    if attempt["lease_until"] is not None and (attempt["released_at"] or now) >= attempt["lease_until"]:
        return None
    row = is_head(db, attempt["attempt_id"])
    return row[0] if row is not None else None


def reanchor(db, suite, shard, host_class, generation):
    scope = (suite, shard, host_class)
    prior = db.execute("""SELECT b.minimum_generation, a.generation FROM board_scope b
        LEFT JOIN attempt a USING(attempt_id) WHERE b.suite=? AND b.shard=? AND b.host_class=?""", scope).fetchone()
    require(prior is None or (generation > prior["minimum_generation"]
            and (prior["generation"] is None or generation > prior["generation"])), "re-anchor requires a newer generation")
    db.execute("""INSERT INTO board_scope(suite,shard,host_class,epoch,minimum_generation) VALUES (?,?,?,1,?)
        ON CONFLICT(suite,shard,host_class) DO UPDATE SET epoch=epoch+1, minimum_generation=excluded.minimum_generation,
        attempt_id=NULL""", (*scope, generation))
    bump(db)


def sample_record(db, attempt_id, row, engine):
    record = db.execute("""SELECT e.raw FROM sample s JOIN event e USING(event_id)
        WHERE s.attempt_id=? AND s.row=? AND s.engine=?""", (attempt_id, row, engine)).fetchone()
    return wire.decode(record["raw"]) if record else None


def validate_identity(identity):
    require(isinstance(identity, dict), "missing measurement receipt identity")
    for field in receipt_identity.CANDIDATE_HASHES + ("fixture_sha256",):
        wire.digest(identity.get(field), field)
    for field in ("suite", "mode", "marker", "stdout"):
        require(isinstance(identity.get(field), str), f"invalid receipt {field}")
    for field in ("argv", "flags"):
        items = identity.get(field)
        require(isinstance(items, list) and all(isinstance(item, str) for item in items), f"invalid receipt {field}")
    affinity = identity.get("affinity")
    require(isinstance(affinity, list) and bool(affinity), "invalid receipt affinity")
    for cpu in affinity:
        wire.count(cpu, "receipt CPU")


def _compatible(left, right, policy):
    if policy.get("receipt_identity"):
        try:
            receipt_identity.match_rows(right["row"], left["identity"], right["identity"])
        except (ValueError, KeyError, TypeError):
            return False
    # A new image with the same declared inputs cannot be compared as a source change.
    elif left["pins"].get("image") != right["pins"].get("image"):
        inputs = (left["pins"].keys() | right["pins"].keys()) - {"image"}
        if all(left["pins"].get(name) == right["pins"].get(name) for name in inputs):
            return False
    return True


def _series(scope, epoch, sample, policy, metric, peers):
    pins = {name: sample["pins"][name] for name in policy.get("comparison_pins", [])}
    peer_pins = {peer["engine"]: peer["pins"] for peer in peers if peer is not None}
    identity = sample.get("identity") if policy.get("receipt_identity") else None
    method = [receipt_identity.identity_value(identity, field) for field in (
        *receipt_identity.WORKLOAD_IDENTITY, "marker", "stdout")] if identity is not None else None
    return wire.canonical([scope, epoch, sample["row"], metric, sample["contract"], pins, peer_pins, method]).decode()


def _baseline(db, attempt_id, candidate, policy, series, metric):
    rows = db.execute("""SELECT v.attempt_id FROM frozen_ancestor f
        JOIN accepted_value v ON v.attempt_id=f.ancestor_id
        WHERE f.attempt_id=? AND v.row=? AND v.metric=? AND v.series=? AND v.anchor=1
        ORDER BY v.generation DESC,v.selection_order DESC""", (attempt_id, candidate["row"], metric, series))
    for row in rows:
        baseline = sample_record(db, row[0], candidate["row"], "hirsel")
        if _compatible(baseline, candidate, policy):
            return baseline
    return None


def _value(sample, metric):
    return Decimal(str(sample["metrics"][metric]["value"]))


def _fails(gate, direction, sample, baseline, metric):
    after = _value(sample, metric)
    if ("minimum" in gate and after < Decimal(str(gate["minimum"]))) or (
            "maximum" in gate and after > Decimal(str(gate["maximum"]))):
        return True
    if baseline is None:
        return False
    before = _value(baseline, metric)
    worse = after - before if direction == "cost" else before - after
    if "increase" in gate and worse >= Decimal(str(gate["increase"])):
        return True
    if "percent" not in gate or 100 * worse <= Decimal(str(gate["percent"])) * before:
        return False
    cycles = gate.get("guard_b")
    return cycles is None or 100 * (_value(sample, cycles) - _value(baseline, cycles)) > 3 * _value(baseline, cycles)


def trend(values):
    if len(values) != 7:
        return 0
    slopes = [(right - left) / (j - i) for i, left in enumerate(values)
              for j, right in enumerate(values) if j > i]
    score = sum((slope > 0) - (slope < 0) for slope in slopes)
    slope = median(slopes)
    if abs(score) >= 15 and abs(slope) * 6 > Decimal("0.05") * median(values):
        return (slope > 0) - (slope < 0)
    return 0


def acquisitions(db, series, candidate, policy, metric, limit, *, same_sha=False):
    """Read the latest compatible acquisitions in measurement order."""
    sha = candidate["commit"] if same_sha else None
    rows = db.execute("""SELECT v.attempt_id,v.cohort,v.value,v.measured_at,v.selection_order,v.event_id
        FROM accepted_value v
        WHERE v.series=? AND v.attempt_id<>? AND (? IS NULL OR v.commit_sha=?)
          AND v.verdict NOT IN ('pending-peer','pending-metric') AND (? IS NULL OR v.verdict <> 'regression')
        ORDER BY v.measured_at DESC,v.selection_order DESC""", (series, candidate["attempt_id"], sha, sha, sha))
    order = db.execute("SELECT rowid FROM attempt WHERE attempt_id=?", (candidate["attempt_id"],)).fetchone()[0]
    values = [((wire.utc(candidate["measured_at"]), order), candidate["event_id"], _value(candidate, metric))]
    seen = {candidate["cohort"]}
    for prior in rows:
        if len(values) > limit:
            break
        if prior["cohort"] not in seen and _compatible(
            sample_record(db, prior["attempt_id"], candidate["row"], "hirsel"), candidate, policy
        ):
            seen.add(prior["cohort"])
            values.append(((prior["measured_at"], prior["selection_order"]), prior["event_id"], Decimal(prior["value"])))
    return sorted(values)[-limit:]


def transition(db, rule, series, raised, now, details, *, event_id=None, baseline_event=None, recover=True):
    existing = db.execute("SELECT id FROM incident WHERE rule=? AND series=? AND closed_at IS NULL",
                          (rule, series)).fetchone()
    if raised and existing is None:
        event = db.execute("""INSERT INTO incident(rule,series,opened_at,candidate_event_id,baseline_event_id)
            VALUES (?,?,?,?,?)""", (rule, series, now, event_id, baseline_event))
        operation = "opened"
        incident = event.lastrowid
    elif not raised and recover and existing is not None:
        incident = existing["id"]
        db.execute("UPDATE incident SET closed_at=?,candidate_event_id=NULL,baseline_event_id=NULL WHERE id=?",
                   (now, incident))
        operation = "recovered"
    else:
        return False
    db.execute("INSERT INTO alert(incident_id,transition,at,details) VALUES (?,?,?,?)",
               (incident, operation, now, json.dumps(details, sort_keys=True)))
    return True


def received(db, attempt, catalog, event, now):
    if is_head(db, attempt["attempt_id"]) is None:
        return
    bump(db)
    epoch = current(db, attempt, now)
    if epoch is None or event["kind"] != "sample" or event["status"] != "ok":
        return
    attempt_id, row = event["attempt_id"], event["row"]
    db.execute("INSERT INTO publication VALUES (?,?,?,?)", (attempt_id, row, event["engine"], epoch))
    candidate = sample_record(db, attempt_id, row, "hirsel")
    if candidate is None or candidate["status"] != "ok":
        return
    policy = catalog.shard(event["suite"], event["shard"])["rows"][row]
    peers = [sample_record(db, attempt_id, row, peer) for peer in policy.get("required_peers", [])]
    for metric in candidate["metrics"]:
        rule = policy["metrics"][metric]
        eligible = all(peer and peer["status"] == "ok" and metric in peer["metrics"]
                       and peer["host"] == candidate["host"] for peer in peers)
        series = _series(_scope(attempt), epoch, candidate, policy, metric, peers)
        _compare(db, candidate, policy, series, metric, rule, eligible, now)


def _already_anchored(db, sample, policy, series):
    rows = db.execute("""SELECT v.attempt_id FROM accepted_value v
        WHERE v.series=? AND v.commit_sha=? AND v.anchor=1""", (series, sample["commit"]))
    return any(_compatible(sample_record(db, row[0], sample["row"], "hirsel"), sample, policy) for row in rows)


def _compare(db, sample, policy, series, metric, rule, eligible, now):
    key = (sample["attempt_id"], sample["row"], metric)
    baseline, direction, count, anchor = None, 0, 0, False
    if not eligible:
        verdict = "pending-peer"
    elif "guard_b" in rule.get("gate", {}) and rule["gate"]["guard_b"] not in sample["metrics"]:
        verdict = "pending-metric"
    else:
        baseline = _baseline(db, sample["attempt_id"], sample, policy, series, metric)
        verdict = "pass" if baseline else "seed"
        if _fails(rule.get("gate", {}), rule["direction"], sample, baseline, metric):
            verdict = "regression"
        elif baseline is None and policy.get("seed_samples", 1) > 1:
            required = policy["seed_samples"]
            if len(acquisitions(db, series, sample, policy, metric, required, same_sha=True)) < required:
                verdict = "qualifying"
        if verdict in ("seed", "pass"):
            anchor = not _already_anchored(db, sample, policy, series)
        if rule.get("trend"):
            window = [item[2] for item in acquisitions(db, series, sample, policy, metric, 7)]
            direction = trend(window) * (1 if rule["direction"] == "cost" else -1)
            count = len(window)
        details = dict(suite=sample["suite"], row=sample["row"], metric=metric, attempt_id=sample["attempt_id"],
                       event_id=sample["event_id"], baseline_event_id=baseline["event_id"] if baseline else None)
        transition(db, "baseline", series, verdict == "regression", now, details, event_id=sample["event_id"],
                   baseline_event=details["baseline_event_id"], recover=verdict in ("seed", "pass"))
        if count == 7:
            transition(db, "trend", series, direction > 0, now, details, event_id=sample["event_id"])
    db.execute("""INSERT INTO comparison VALUES (?,?,?,?,?,?,?,?,?) ON CONFLICT(attempt_id,row,metric)
        DO UPDATE SET series=excluded.series,baseline_attempt_id=excluded.baseline_attempt_id,
        verdict=excluded.verdict,anchor=MAX(anchor,excluded.anchor),
        trend=excluded.trend,trend_count=excluded.trend_count""",
               (*key, series, baseline["attempt_id"] if baseline else None, verdict, anchor, direction, count))
