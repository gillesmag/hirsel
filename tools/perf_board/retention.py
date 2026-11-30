"""Reclaim unreachable performance history and controller-owned evidence."""

from contextlib import ExitStack
from errno import ELOOP
from hashlib import sha256
import json
import os
from pathlib import Path
import stat

from perf_board import projection, wire
from perf_board.catalog import Catalog

SCHEMA = """
CREATE TABLE IF NOT EXISTS retired_sample (
    event_id TEXT PRIMARY KEY, attempt_id TEXT NOT NULL REFERENCES attempt,
    row TEXT NOT NULL, engine TEXT NOT NULL, finished_at TEXT NOT NULL, digest TEXT NOT NULL,
    UNIQUE(attempt_id,row,engine)
);
CREATE VIEW IF NOT EXISTS delivered_sample AS
    SELECT event_id, attempt_id, row, engine, finished_at FROM sample
    UNION ALL SELECT event_id, attempt_id, row, engine, finished_at FROM retired_sample;
CREATE TABLE IF NOT EXISTS evidence_expiry (path TEXT PRIMARY KEY);
"""


def _pin_visible(db):
    # Preserve the most recent attempted row even when the suite's current run omitted it.
    db.execute("""INSERT OR IGNORE INTO pin_event SELECT event_id FROM (
        SELECT s.event_id, ROW_NUMBER() OVER (
            PARTITION BY a.suite,a.shard,a.host_class,s.row,s.engine
            ORDER BY a.generation DESC,a.rowid DESC) AS preference
        FROM sample s JOIN attempt a USING(attempt_id)
        JOIN board_scope b USING(suite,shard,host_class)
        WHERE a.purpose='ordinary' AND a.generation>=b.minimum_generation
        ) WHERE preference=1""")
    db.execute("""INSERT OR IGNORE INTO pin_event SELECT event_id FROM sample
        WHERE attempt_id IN (SELECT attempt_id FROM board_scope)""")
    db.execute("""INSERT OR IGNORE INTO pin_event SELECT event_id FROM (
        SELECT v.event_id,ROW_NUMBER() OVER (
            PARTITION BY v.suite,v.shard,v.host_class,v.row,v.engine,v.metric
            ORDER BY v.generation DESC,v.selection_order DESC) AS preference
        FROM accepted_value v JOIN board_scope b USING(suite,shard,host_class,epoch)
        WHERE NOT EXISTS (SELECT 1 FROM comparison c WHERE c.attempt_id=v.attempt_id AND c.row=v.row
                          AND c.metric=v.metric AND v.engine='hirsel' AND c.verdict='qualifying')
        ) WHERE preference=1""")
    db.execute("""INSERT OR IGNORE INTO pin_event SELECT candidate_event_id FROM incident
        WHERE closed_at IS NULL AND candidate_event_id IS NOT NULL""")
    db.execute("""INSERT OR IGNORE INTO pin_event SELECT baseline_event_id FROM incident
        WHERE closed_at IS NULL AND baseline_event_id IS NOT NULL""")
    db.execute("""INSERT OR IGNORE INTO pin_event
        SELECT base.event_id FROM pin_event p JOIN sample selected USING(event_id)
        JOIN comparison c ON c.attempt_id=selected.attempt_id AND c.row=selected.row
        JOIN sample base ON base.attempt_id=c.baseline_attempt_id AND base.row=c.row AND base.engine='hirsel'""")


def _pin_comparisons(db):
    for scope in db.execute("""SELECT b.*,a.catalog_revision FROM board_scope b
        JOIN attempt a USING(attempt_id)""").fetchall():
        document = db.execute("SELECT document FROM catalog WHERE revision=?", (scope["catalog_revision"],)).fetchone()[0]
        shard = Catalog(wire.decode(document)).shard(scope["suite"], scope["shard"])
        for row, policy in shard["rows"].items():
            if scope["host_class"] not in policy.get("hosts", shard["hosts"]):
                continue
            for metric, rule in policy["metrics"].items():
                candidates = db.execute("""SELECT v.* FROM accepted_value v
                    WHERE v.suite=? AND v.shard=? AND v.host_class=? AND v.epoch=? AND v.row=? AND v.metric=?
                      AND v.contract=? AND v.series IS NOT NULL AND v.verdict NOT IN ('pending-peer','pending-metric')
                    ORDER BY v.generation DESC,v.selection_order DESC""",
                    (scope["suite"], scope["shard"], scope["host_class"], scope["epoch"], row, metric,
                     policy["contract"])).fetchall()
                _pin_series(db, candidates, policy, metric, rule)


def _pin_series(db, candidates, policy, metric, rule):
    # Retain current anchors for every still applicable pin/provenance series. Keep a
    # previous SHA so that restarting the latest SHA never selects itself as baseline.
    revisions = {}
    for value in candidates:
        if value["anchor"] and _catalog_matches_series(value["series"], policy):
            commits = revisions.setdefault(value["series"], set())
            if len(commits) < 2 or value["commit_sha"] in commits:
                commits.add(value["commit_sha"])
                db.execute("INSERT OR IGNORE INTO pin_event VALUES (?)", (value["event_id"],))
    if rule.get("trend"):
        eligible = next((row for row in candidates if _catalog_matches_series(row["series"], policy)), None)
        if eligible:
            candidate = projection.sample_record(db, eligible["attempt_id"], eligible["row"], "hirsel")
            window = projection.acquisitions(db, eligible["series"], candidate, policy, metric, 7)
            db.executemany("INSERT OR IGNORE INTO pin_event VALUES (?)", ((item[1],) for item in window))


def _catalog_matches_series(series, policy):
    _, _, _, _, _, pins, peers, *_ = json.loads(series)
    compared = policy["engines"].get("hirsel", {})
    return (set(pins) == set(policy.get("comparison_pins", []))
            and all(compared[name] is None or compared[name] == pin for name, pin in pins.items())
            and set(peers) == set(policy.get("required_peers", []))
            and all(wanted is None or actual.get(name) == wanted
                    for engine, actual in peers.items() for name, wanted in policy["engines"][engine].items()))


def retire(db, rows_before, evidence_before, now):
    db.execute("CREATE TEMP TABLE pin_event (event_id TEXT PRIMARY KEY)")
    _pin_visible(db)
    _pin_comparisons(db)
    db.execute("""DELETE FROM frozen_ancestor AS f WHERE NOT EXISTS (
        SELECT 1 FROM board_scope b JOIN attempt a USING(attempt_id)
        WHERE b.attempt_id=f.attempt_id AND a.fenced_at IS NULL
          AND (a.lease_until IS NULL OR COALESCE(a.released_at,?)<a.lease_until)
          AND (a.released_at IS NULL OR EXISTS (
              SELECT 1 FROM expected_delivery d LEFT JOIN delivered_sample s USING(event_id)
              WHERE d.attempt_id=a.attempt_id AND s.event_id IS NULL)))""", (now,))
    db.execute("""INSERT OR IGNORE INTO pin_event SELECT s.event_id FROM sample s
        JOIN frozen_ancestor f ON f.ancestor_id=s.attempt_id""")
    # A pinned measurement may refer to another arm in the same acquisition.
    db.execute("""INSERT OR IGNORE INTO pin_event SELECT other.event_id
        FROM pin_event p JOIN sample selected USING(event_id)
        JOIN sample other ON (other.attempt_id,other.row)=(selected.attempt_id,selected.row)""")
    db.execute("""INSERT OR IGNORE INTO evidence_expiry SELECT s.evidence FROM sample s
        JOIN event e USING(event_id) LEFT JOIN pin_event p USING(event_id)
        WHERE instr(s.evidence,'://')=0 GROUP BY s.evidence
        HAVING max(e.arrived_at)<? AND count(p.event_id)=0""", (evidence_before,))

    old = db.execute("""SELECT s.*,e.raw FROM sample s JOIN event e USING(event_id)
        WHERE e.arrived_at<? AND NOT EXISTS(SELECT 1 FROM pin_event p WHERE p.event_id=s.event_id)""",
        (rows_before,)).fetchall()
    for sample in old:
        key = (sample["attempt_id"], sample["row"], sample["engine"])
        db.execute("INSERT INTO retired_sample VALUES (?,?,?,?,?,?)", (
            sample["event_id"], *key, sample["finished_at"], sha256(sample["raw"]).hexdigest()))
        if key[2] == "hirsel":
            db.execute("DELETE FROM comparison WHERE attempt_id=? AND row=?", key[:2])
        db.execute("DELETE FROM publication WHERE attempt_id=? AND row=? AND engine=?", key)
        db.execute("DELETE FROM observation WHERE attempt_id=? AND row=? AND engine=?", key)
        db.execute("DELETE FROM sample WHERE event_id=?", (sample["event_id"],))
        db.execute("DELETE FROM event WHERE event_id=?", (sample["event_id"],))
    return len(old)


def expire(db, root, evidence_before):
    paths = [row[0] for row in db.execute("SELECT path FROM evidence_expiry ORDER BY path")]
    if not paths:
        return 0
    # Acceptance and file removal share the writer lock. Recheck age and
    # references in case a sample arrived after the retirement committed.
    db.execute("CREATE TEMP TABLE pin_event (event_id TEXT PRIMARY KEY)")
    _pin_visible(db)
    _pin_comparisons(db)
    db.execute("""INSERT OR IGNORE INTO pin_event SELECT s.event_id FROM sample s
        JOIN frozen_ancestor f ON f.ancestor_id=s.attempt_id""")
    removed = 0
    for path in paths:
        protected = db.execute("""SELECT 1 FROM sample s JOIN event e USING(event_id)
            WHERE s.evidence=? AND (e.arrived_at>=? OR EXISTS (
                SELECT 1 FROM sample same_cell JOIN pin_event p ON p.event_id=same_cell.event_id
                WHERE (s.attempt_id,s.row)=(same_cell.attempt_id,same_cell.row)))""", (path, evidence_before)).fetchone()
        if protected is None:
            removed += int(_unlink_file(root, path))
        db.execute("DELETE FROM evidence_expiry WHERE path=?", (path,))
    return removed


def _unlink_file(root, relative):
    parts = Path(relative).parts
    if not parts or any(part in {"/", ".", ".."} for part in parts):
        return False
    try:
        with ExitStack() as directories:
            flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
            fd = os.open(root, flags)
            directories.callback(os.close, fd)
            for part in parts[:-1]:
                fd = os.open(part, flags, dir_fd=fd)
                directories.callback(os.close, fd)
            mode = os.stat(parts[-1], dir_fd=fd, follow_symlinks=False).st_mode
            if not stat.S_ISREG(mode):
                return False
            os.unlink(parts[-1], dir_fd=fd)
            os.fsync(fd)
    except (FileNotFoundError, NotADirectoryError):
        return False
    except OSError as error:
        if error.errno == ELOOP:
            return False
        raise
    return True
