"""Read one publication generation for the board renderer and alert exporter."""

from collections import Counter
import json

from perf_board import freshness, wire
from perf_board.catalog import Catalog


SCHEMA = """
CREATE TABLE IF NOT EXISTS alert_export (
    id INTEGER PRIMARY KEY CHECK (id=1), acknowledged_through INTEGER NOT NULL
);
INSERT OR IGNORE INTO alert_export VALUES (1,0);
CREATE TABLE IF NOT EXISTS page_render (
    id INTEGER PRIMARY KEY CHECK (id=1), acknowledged_generation INTEGER NOT NULL
);
INSERT OR IGNORE INTO page_render VALUES (1,0);
CREATE TABLE IF NOT EXISTS page_publication (
    generation INTEGER PRIMARY KEY, published_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS receipt_generation (
    event_id TEXT PRIMARY KEY REFERENCES event ON DELETE CASCADE,
    generation INTEGER NOT NULL
);
"""


def _decisions(db, attempt_id, row, engine):
    if engine != "hirsel":
        return {}
    decisions = db.execute("""SELECT c.metric,c.verdict,c.anchor,c.trend,c.trend_count,c.baseline_attempt_id,
           o.value,o.unit,s.event_id,a.commit_sha,s.measured_at,s.evidence
        FROM comparison c
        LEFT JOIN publication p
            ON p.attempt_id=c.baseline_attempt_id AND p.row=c.row AND p.engine='hirsel'
        LEFT JOIN observation o
            ON o.attempt_id=p.attempt_id AND o.row=p.row AND o.engine=p.engine AND o.metric=c.metric
        LEFT JOIN sample s
            ON s.attempt_id=o.attempt_id AND s.row=o.row AND s.engine=o.engine
        LEFT JOIN attempt a
            ON a.attempt_id=s.attempt_id
        WHERE c.attempt_id=? AND c.row=?""", (attempt_id, row))
    output = {}
    for decision in decisions:
        anchor = None
        if decision["baseline_attempt_id"] is not None:
            anchor = dict(attempt_id=decision["baseline_attempt_id"], event_id=decision["event_id"],
                          commit=decision["commit_sha"], value=json.loads(decision["value"]), unit=decision["unit"],
                          measured_at=decision["measured_at"], evidence=decision["evidence"])
        output[decision["metric"]] = dict(verdict=decision["verdict"], anchor=anchor,
                                         advances_anchor=bool(decision["anchor"]),
                                         trend=decision["trend"], trend_count=decision["trend_count"])
    return output


def _arms(db, ticket):
    attempt_id = ticket["attempt_id"]
    scope = (ticket["suite"], ticket["shard"], ticket["host_class"])
    order = (ticket["generation"], ticket["selection_order"])
    current = {}
    for record in db.execute("""SELECT s.row,s.engine,e.raw,e.arrived_at,p.epoch FROM sample s
        JOIN event e USING(event_id) LEFT JOIN publication p USING(attempt_id,row,engine) WHERE s.attempt_id=?""",
                             (attempt_id,)):
        current[record["row"], record["engine"]] = _arm(db, record, attempt_id, order)
    previous, previous_metric, arms = {}, {}, {}
    for record in db.execute("""SELECT * FROM (
        SELECT p.*,a.generation,a.rowid AS selection_order,o.metric,e.arrived_at,e.raw,ROW_NUMBER() OVER (
            PARTITION BY p.row,p.engine,o.metric ORDER BY a.generation DESC,a.rowid DESC) AS preference
        FROM publication p JOIN attempt a USING(attempt_id) JOIN sample s USING(attempt_id,row,engine)
        JOIN observation o USING(attempt_id,row,engine)
        JOIN event e ON e.event_id=s.event_id
        WHERE (a.suite,a.shard,a.host_class)=(?,?,?) AND p.epoch=?
          AND NOT EXISTS(SELECT 1 FROM comparison c WHERE c.attempt_id=p.attempt_id AND c.row=p.row
                         AND c.metric=o.metric AND p.engine='hirsel' AND c.verdict='qualifying')
        ) WHERE preference=1""", (*scope, ticket["epoch"])):
        key = (record["row"], record["engine"])
        sample_key = (*key, record["attempt_id"])
        if sample_key not in arms:
            arms[sample_key] = _arm(db, record, record["attempt_id"],
                                    (record["generation"], record["selection_order"]))
        previous_metric[(*key, record["metric"])] = arms[sample_key]
        previous[key] = max((previous.get(key) or arms[sample_key], arms[sample_key]), key=lambda arm: arm["selection"])
    return current, previous, previous_metric


def _arm(db, record, attempt_id, order):
    return dict(sample=wire.decode(record["raw"]), arrived_at=record["arrived_at"],
                eligible=record["epoch"] is not None, selection=order,
                comparisons=_decisions(db, attempt_id, record["row"], record["engine"]))


def _catalog_scope(catalog):
    if catalog is not None:
        for suite, group in catalog.suites.items():
            for shard, policy in group["shards"].items():
                for host in policy["hosts"]:
                    yield (suite, shard, host), policy["kind"]


def _non_ok_streak(db, scope):
    counts = Counter()
    for record in db.execute("""
        SELECT COALESCE(x.disposition,f.disposition,'lost') AS disposition,
            EXISTS(SELECT 1 FROM expected_delivery d
                LEFT JOIN delivered_sample s USING(event_id)
                WHERE d.attempt_id=a.attempt_id AND s.event_id IS NULL) AS undelivered
        FROM attempt a
        LEFT JOIN finish f USING(attempt_id)
        LEFT JOIN fence_outcome x USING(attempt_id)
        WHERE (a.suite,a.shard,a.host_class)=(?,?,?) AND a.purpose='ordinary'
            AND a.generation>=? AND (a.fenced_at IS NOT NULL OR f.attempt_id IS NOT NULL)
        ORDER BY a.generation DESC,a.rowid DESC""",
        (scope["suite"], scope["shard"], scope["host_class"], scope["minimum_generation"])):
        disposition = "undelivered" if record["undelivered"] else record["disposition"]
        if disposition == "ok":
            break
        counts[disposition] += 1
    return dict(counts)


def snapshot(db, catalog, terminal, *, catalogs=None):
    generation = db.execute("SELECT version FROM page_generation WHERE id=1").fetchone()[0]
    rendered = db.execute("SELECT acknowledged_generation FROM page_render WHERE id=1").fetchone()[0]
    cursor = db.execute("SELECT acknowledged_through FROM alert_export WHERE id=1").fetchone()[0]
    transitions = [dict(item, details=json.loads(item["details"])) for item in db.execute("""
        SELECT a.*,i.rule FROM alert a JOIN incident i ON i.id=a.incident_id WHERE a.id>? ORDER BY a.id""", (cursor,))]
    active = [dict(item, details=json.loads(item["details"])) for item in db.execute("""
        SELECT a.*,i.rule FROM alert a JOIN incident i ON i.id=a.incident_id
        WHERE a.transition='opened' AND i.closed_at IS NULL ORDER BY a.id""")]
    booked = {(row["suite"], row["shard"], row["host_class"]): row for row in db.execute("SELECT * FROM board_scope")}
    freshness_rows = {
        row["series"]: {"initial_due": row["initial_due"], "state": row["state"]}
        for row in db.execute("SELECT series,initial_due,state FROM freshness")
    }
    catalogs = {} if catalogs is None else catalogs
    if catalog is not None:
        catalogs.setdefault(catalog.revision, catalog)

    def load_catalog(revision):
        loaded = catalogs.get(revision)
        if loaded is None:
            document = db.execute("SELECT document FROM catalog WHERE revision=?", (revision,)).fetchone()[0]
            loaded = catalogs[revision] = Catalog(wire.decode(document))
        return loaded

    installed = dict(_catalog_scope(catalog))
    scopes = []
    for key in sorted(installed.keys() | booked.keys()):
        if installed.get(key) == "check":
            continue
        suite, shard, host = key
        scope = booked.get(key)
        attempt = outcome = None
        current, previous, previous_metric = {}, {}, {}
        epoch = scope["epoch"] if scope is not None else 0
        active_catalog = catalog if key in installed else None
        if scope is not None and scope["attempt_id"] is not None:
            attempt = db.execute("""SELECT rowid AS selection_order,attempt_id,suite,shard,commit_sha,
                catalog_revision,owner,purpose,host_class,host_id,generation,slot,retry,cohort,
                selected_at,claimed_at,lease_until,released_at,fenced_at,fence_reason
                FROM attempt WHERE attempt_id=?""", (scope["attempt_id"],)).fetchone()
            active_catalog = load_catalog(attempt["catalog_revision"])
            if active_catalog.shard(suite, shard)["kind"] != "perf":
                continue
            outcome = terminal(db, attempt, catalog=active_catalog)
            ticket = {**dict(attempt), "epoch": epoch}
            current, previous, previous_metric = _arms(db, ticket)
        rows = {}
        if active_catalog is not None:
            policy = active_catalog.shard(suite, shard)
            head = dict(suite=suite, shard=shard, host_class=host, epoch=epoch)
            for row, recipe in policy["rows"].items():
                if host not in recipe.get("hosts", policy["hosts"]):
                    continue
                arms = {}
                for engine in recipe["engines"]:
                    arm = current.get((row, engine))
                    states = {}
                    for metric in recipe["metrics"]:
                        key = freshness.series(head, row, engine, metric, recipe["contract"])
                        age = freshness_rows.get(key)
                        states[metric] = dict(
                            current=arm if arm and metric in arm["sample"]["metrics"] else None,
                            last_eligible=previous_metric.get((row, engine, metric)),
                            freshness=dict(age) if age else None)
                    arms[engine] = dict(current=arm, last_eligible=previous.get((row, engine)), metrics=states)
                rows[row] = {"policy": recipe, "arms": arms}
        scopes.append(dict(suite=suite, shard=shard, host_class=host, epoch=epoch,
                           catalog_revision=active_catalog.revision if active_catalog else None,
                           attempt=_attempt_summary(attempt), terminal=outcome, rows=rows,
                           non_ok_streak=_non_ok_streak(db, scope) if scope is not None else {}))
    return dict(generation=generation, rendered_generation=rendered, scopes=scopes, active_alert_ids=[item["id"] for item in active],
                active_alerts=active, alerts=transitions,
                acknowledged_alert_id=cursor)


def _attempt_summary(attempt):
    if attempt is None:
        return None
    fields = ("attempt_id", "generation", "commit_sha", "slot", "retry", "selected_at", "claimed_at", "lease_until",
              "released_at", "fenced_at", "fence_reason")
    return {field: attempt[field] for field in fields}
