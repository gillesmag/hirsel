"""Controller-owned SQLite tickets and immutable performance observations."""

from contextlib import contextmanager
from datetime import datetime, timedelta
from errno import ENOTEMPTY
import fcntl
from hashlib import sha256
import json
import os
from pathlib import Path
import sqlite3
import tempfile
from uuid import UUID, uuid4, uuid5

from perf_board.catalog import Catalog
from perf_board import projection, reader, retention, wire
from perf_board.wire import require

try:
    from tools.lib.atomic import sync_dir as _sync_dir
except ModuleNotFoundError:
    from lib.atomic import sync_dir as _sync_dir

SCHEMA = """
CREATE TABLE IF NOT EXISTS catalog (
    revision TEXT PRIMARY KEY, document BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS attempt (
    attempt_id TEXT PRIMARY KEY, suite TEXT NOT NULL, shard TEXT NOT NULL,
    commit_sha TEXT NOT NULL, catalog_revision TEXT NOT NULL REFERENCES catalog,
    owner TEXT NOT NULL, purpose TEXT NOT NULL, host_class TEXT NOT NULL, host_id TEXT,
    generation INTEGER, slot TEXT, retry INTEGER NOT NULL DEFAULT 0, cohort TEXT NOT NULL,
    selected_at TEXT NOT NULL, claimed_at TEXT, lease_until TEXT, released_at TEXT, fenced_at TEXT,
    fence_reason TEXT, booking BLOB NOT NULL,
    UNIQUE(suite, shard, slot, commit_sha, host_class, retry)
);
CREATE UNIQUE INDEX IF NOT EXISTS active_slot ON attempt(suite, shard, host_class)
    WHERE claimed_at IS NOT NULL AND released_at IS NULL AND purpose = 'ordinary';
CREATE TABLE IF NOT EXISTS event (
    event_id TEXT PRIMARY KEY, attempt_id TEXT NOT NULL REFERENCES attempt,
    kind TEXT NOT NULL, raw BLOB NOT NULL, arrived_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sample (
    attempt_id TEXT NOT NULL REFERENCES attempt, row TEXT NOT NULL, engine TEXT NOT NULL,
    event_id TEXT NOT NULL UNIQUE REFERENCES event, status TEXT NOT NULL, reason TEXT,
    host_id TEXT NOT NULL, cohort TEXT NOT NULL, measured_at TEXT, finished_at TEXT NOT NULL,
    evidence TEXT NOT NULL, contract TEXT NOT NULL,
    PRIMARY KEY (attempt_id, row, engine)
);
CREATE TABLE IF NOT EXISTS observation (
    attempt_id TEXT NOT NULL, row TEXT NOT NULL, engine TEXT NOT NULL,
    metric TEXT NOT NULL, unit TEXT NOT NULL, value TEXT NOT NULL,
    PRIMARY KEY (attempt_id, row, engine, metric),
    FOREIGN KEY (attempt_id, row, engine) REFERENCES sample
);
CREATE TABLE IF NOT EXISTS finish (
    attempt_id TEXT PRIMARY KEY REFERENCES attempt, event_id TEXT NOT NULL UNIQUE REFERENCES event,
    finished_at TEXT NOT NULL, disposition TEXT NOT NULL, reason TEXT
);
CREATE TABLE IF NOT EXISTS expected_delivery (
    attempt_id TEXT NOT NULL REFERENCES finish, event_id TEXT NOT NULL UNIQUE,
    PRIMARY KEY (attempt_id, event_id)
);
CREATE TABLE IF NOT EXISTS check_status (
    event_id TEXT PRIMARY KEY, job TEXT NOT NULL, subject TEXT NOT NULL,
    commit_sha TEXT NOT NULL, attempt_id TEXT NOT NULL, selected_at TEXT NOT NULL,
    observed_at TEXT NOT NULL, started_at TEXT, finished_at TEXT, checked INTEGER NOT NULL,
    expected INTEGER, outcome TEXT NOT NULL, first_error TEXT, evidence TEXT NOT NULL,
    complete INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS check_subject ON check_status(job, subject, selected_at, observed_at);
CREATE TABLE IF NOT EXISTS law_history (
    event_id TEXT PRIMARY KEY REFERENCES check_status, reports TEXT NOT NULL
);
"""


def _clear_spool(path):
    path.unlink(missing_ok=True)
    try:
        path.parent.rmdir()
    except FileNotFoundError:
        pass
    except OSError as error:
        if error.errno != ENOTEMPTY:
            raise


class Store:
    def __init__(self, base, *, clock=wire.now):
        self.base = Path(base)
        self.base.mkdir(parents=True, exist_ok=True, mode=0o700)
        self.inbox = self.base / "inbox"
        self.inbox.mkdir(exist_ok=True, mode=0o700)
        self.path = self.base / "results.sqlite"
        self.clock = clock
        self._catalogs = {}
        with self._connection() as db:
            db.execute("PRAGMA journal_mode=WAL")
            db.executescript(SCHEMA)
            db.executescript(projection.SCHEMA)
            db.executescript(reader.SCHEMA)
            db.executescript(retention.SCHEMA)

    @contextmanager
    def _connection(self):
        db = sqlite3.connect(self.path, timeout=30.0, isolation_level=None)
        db.row_factory = sqlite3.Row
        try:
            db.execute("PRAGMA busy_timeout=30000")
            db.execute("PRAGMA foreign_keys=ON")
            db.execute("PRAGMA synchronous=FULL")
            yield db
        finally:
            db.close()

    @contextmanager
    def snapshot(self):
        with self._connection() as db:
            db.execute("PRAGMA query_only=ON")
            db.execute("BEGIN")
            yield db

    def board_snapshot(self, catalog=None, *, db=None):
        """Read renderer inputs and pending alert transitions from one SQLite snapshot."""
        if db is not None:
            return reader.snapshot(db, catalog, self._terminal, catalogs=self._catalogs)
        with self.snapshot() as connection:
            return reader.snapshot(connection, catalog, self._terminal, catalogs=self._catalogs)

    @staticmethod
    def enqueue_page(db):
        """Request a render in the transaction that changed correctness or performance."""
        projection.bump(db)

    def publication_pending(self, destination):
        """True when committed state has not yet been rendered to destination."""
        if not Path(destination).is_file():
            return True
        with self.snapshot() as db:
            generation = db.execute("SELECT version FROM page_generation WHERE id=1").fetchone()[0]
            rendered = db.execute("SELECT acknowledged_generation FROM page_render WHERE id=1").fetchone()[0]
            if generation > rendered:
                return True
            return False

    def acknowledge_page(self, generation):
        """Acknowledge a page generation after its file has been replaced."""
        wire.count(generation, "page generation")
        published = self._now()
        with self._write() as db:
            latest = db.execute("SELECT version FROM page_generation WHERE id=1").fetchone()[0]
            require(generation <= latest, "cannot acknowledge a page generation that has not been committed")
            db.execute("INSERT OR IGNORE INTO page_publication VALUES (?, ?)", (generation, published))
            db.execute("UPDATE page_render SET acknowledged_generation=MAX(acknowledged_generation,?) WHERE id=1",
                       (generation,))

    def prune(self, *, rows_days=30, evidence_days=7, evidence_root=None, now=None):
        """Retire old rows, then reclaim their unreferenced controller evidence."""
        now = wire.utc(now) if now is not None else self._now()
        current = datetime.fromisoformat(now)
        rows_before = wire.utc((current - timedelta(days=wire.count(rows_days, "history days"))).isoformat())
        evidence_before = wire.utc((current - timedelta(days=wire.count(evidence_days, "evidence days"))).isoformat())
        root = Path(evidence_root) if evidence_root is not None else self.base / "evidence"
        with self._spool_lock():
            self._recover()
            with self._write() as db:
                retired = retention.retire(db, rows_before, evidence_before, now)
            with self._write() as db:
                expired = retention.expire(db, root, evidence_before)
        return {"rows": retired, "evidence_files": expired}

    def acknowledge_alerts(self, through_id):
        """Record an exported alert prefix. Retry is safe after exporter restart."""
        wire.count(through_id, "alert ID")
        with self._write() as db:
            last = db.execute("SELECT COALESCE(max(id),0) FROM alert").fetchone()[0]
            require(through_id <= last, "cannot acknowledge an alert that has not been committed")
            db.execute("UPDATE alert_export SET acknowledged_through=MAX(acknowledged_through,?) WHERE id=1",
                       (through_id,))

    @contextmanager
    def _write(self):
        with self._connection() as db:
            db.execute("BEGIN IMMEDIATE")
            yield db
            db.commit()

    def law_seconds(self, window=7):
        """Longest of each Laws subject's last `window` timed runs, in whole seconds.

        The maximum keeps a fast startup failure from hiding a subject's real cost."""
        with self.snapshot() as db:
            rows = db.execute("""
                SELECT subject, MAX(seconds) FROM (
                    SELECT subject, (julianday(finished_at) - julianday(started_at)) * 86400 AS seconds,
                           ROW_NUMBER() OVER (PARTITION BY subject ORDER BY started_at DESC) AS recent
                    FROM check_status
                    WHERE job='laws' AND started_at IS NOT NULL AND finished_at IS NOT NULL)
                WHERE recent <= ? GROUP BY subject""", (window,))
            return {subject: round(seconds) for subject, seconds in rows}

    def check_status(self, db=None, *, job=None):
        """Latest check per subject, with independent full-completion freshness."""
        if db is None:
            with self.snapshot() as snapshot:
                return self.check_status(snapshot, job=job)
        rows = db.execute("""WITH ranked AS (
            SELECT c.*, ROW_NUMBER() OVER (PARTITION BY job, subject
                ORDER BY a.generation DESC, c.selected_at DESC, a.retry DESC, a.rowid DESC,
                         c.finished_at IS NOT NULL DESC, c.outcome='running' DESC,
                         c.observed_at DESC, c.rowid DESC) AS latest,
                MAX(CASE WHEN complete THEN finished_at END)
                OVER (PARTITION BY job, subject) AS last_completed_at
            FROM check_status c LEFT JOIN attempt a USING (attempt_id)
            WHERE (? IS NULL OR job=?) AND (a.purpose IS NULL OR a.purpose='ordinary')
        )
        SELECT job, subject, commit_sha AS "commit", attempt_id, checked, expected,
               started_at, finished_at, outcome, first_error, evidence, last_completed_at
        FROM ranked WHERE latest=1 ORDER BY job, subject""", (job, job))
        return [dict(row) for row in rows]

    @staticmethod
    def _record_check(db, job, selected_at, check):
        values = (check["event_id"], job, check["subject"], check["commit"], check["attempt_id"],
                  selected_at, wire.utc(check["observed_at"]),
                  wire.utc(check["started_at"]) if check["started_at"] else None,
                  wire.utc(check["finished_at"]) if check["finished_at"] else None,
                  check["checked"], check["expected"], check["outcome"], check["first_error"],
                  check["evidence"], check["complete"])
        prior = db.execute("SELECT * FROM check_status WHERE event_id=?", (check["event_id"],)).fetchone()
        if prior is None:
            db.execute("INSERT INTO check_status VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)", values)
            if "laws" in check:
                db.execute("INSERT INTO law_history VALUES (?, ?)", (check["event_id"], wire.canonical(check["laws"])))
            Store.enqueue_page(db)
        else:
            require(tuple(prior) == values, "conflicting check replay")

    def import_vopr(self, status):
        """Import an authoritative full-scope nightly receipt on the controller."""
        wire.check(status)
        require(status["subject"] == "nightly", "unexpected VOPR campaign")
        wire.uuid(status["event_id"], "VOPR receipt ID")
        wire.uuid(status["attempt_id"], "VOPR attempt ID")
        wire.digest(status["commit"], "commit", (40,))
        with self._write() as db:
            self._record_check(db, "vopr", wire.utc(status["started_at"] or status["observed_at"]), status)

    @classmethod
    def _scheduler_check(cls, db, attempt, now, outcome, reason=None, *, subjects=()):
        """Track jobs that the scheduler ends before the worker emits a verdict."""
        identifier = attempt["attempt_id"]
        if outcome == "pending":
            subjects = dict.fromkeys(subjects)
        else:
            latest = db.execute("""SELECT * FROM (
                SELECT *, ROW_NUMBER() OVER (PARTITION BY subject
                    ORDER BY finished_at IS NOT NULL DESC,outcome='running' DESC,observed_at DESC,rowid DESC
                ) AS latest
                FROM check_status WHERE attempt_id=? AND job=?
            ) WHERE latest=1 AND finished_at IS NULL""", (identifier, attempt["suite"]))
            subjects = {row["subject"]: row for row in latest}
        for subject, prior in subjects.items():
            cls._record_check(db, attempt["suite"], attempt["selected_at"], {
                "event_id": str(uuid5(UUID(identifier), f"scheduler-check:{subject}:{outcome}")),
                "attempt_id": identifier, "commit": attempt["commit_sha"], "subject": subject,
                "observed_at": now, "started_at": prior["started_at"] if prior else None,
                "finished_at": None if outcome == "pending" else now,
                "checked": prior["checked"] if prior else 0, "expected": prior["expected"] if prior else None,
                "outcome": outcome, "first_error": reason, "complete": False,
                "evidence": f"dispatch/{identifier}",
            })

    def _now(self):
        return wire.utc(self.clock())

    @staticmethod
    def _attempt(db, attempt_id):
        attempt = db.execute("SELECT * FROM attempt WHERE attempt_id = ?", (attempt_id,)).fetchone()
        require(attempt is not None, "unknown attempt")
        return attempt

    @staticmethod
    def _ticket(attempt):
        ticket = dict(attempt)
        ticket["commit"] = ticket.pop("commit_sha")
        booking = wire.decode(ticket.pop("booking"))
        if "subjects" in booking:
            ticket["subjects"] = booking["subjects"]
        return ticket

    @staticmethod
    def _remember(db, catalog):
        db.execute("INSERT OR IGNORE INTO catalog VALUES (?, ?)", (catalog.revision, catalog.raw))

    def schedule(self, catalog, suite, shard, commit, host_class, generation, slot, *,
                 host_id=None, cohort=None):
        """Book a slot with a controller-generated ID."""
        request = (suite, shard, commit, host_class, generation, slot)
        booking = self._booking(catalog, *request, host_id=host_id, cohort=cohort)
        with self._write() as db:
            attempt = db.execute("""SELECT * FROM attempt WHERE suite=? AND shard=? AND slot=?
                                  AND commit_sha=? AND host_class=? AND retry=0""",
                                 (suite, shard, slot, commit, host_class)).fetchone()
            if attempt is None:
                return self._register(db, catalog, str(uuid4()), booking)
            require(attempt["booking"] == wire.canonical(booking), "scheduled selection already has different booking")
            return self._ticket(attempt)

    @staticmethod
    def _booking(catalog, suite, shard, commit, host_class, generation, slot, *,
                 host_id=None, cohort=None, retry=0, lease_until=None, ancestors=None):
        wire.digest(commit, "commit", (40,))
        wire.count(generation, "generation")
        wire.count(retry, "retry")
        wire.text(slot, "slot")
        booked = catalog.shard(suite, shard)
        require(host_class in booked["hosts"], "unknown booked host class")
        if host_id is not None:
            wire.text(host_id, "host ID")
        if cohort is not None:
            wire.identifier(cohort)
        if ancestors is not None:
            ancestors = sorted({wire.digest(parent, "first-parent ancestor", (40,)) for parent in ancestors})
            require(commit not in ancestors, "a commit cannot be its own ancestor")
        booking = dict(suite=suite, shard=shard, commit=commit, host_class=host_class, generation=generation,
                       slot=slot, host_id=host_id, cohort=cohort, retry=retry, ancestors=ancestors,
                       lease_until=wire.utc(lease_until) if lease_until is not None else None,
                       catalog_revision=catalog.revision)
        if booked["kind"] == "check":
            booking["subjects"] = booked["subjects"]
        return booking

    def register_ticket(self, catalog, attempt_id, suite, shard, commit, host_class, generation, slot, *,
                        host_id=None, cohort=None, retry=0, lease_until=None, ancestors=None):
        """Register the scheduler's durable attempt UUID. The booked attributes are immutable."""
        wire.uuid(attempt_id, "attempt ID")
        booking = self._booking(catalog, suite, shard, commit, host_class, generation, slot,
                                host_id=host_id, cohort=cohort, retry=retry, lease_until=lease_until,
                                ancestors=ancestors)
        with self._write() as db:
            return self._register(db, catalog, attempt_id, booking)

    def _register(self, db, catalog, attempt_id, booking):
        previous = db.execute("SELECT * FROM attempt WHERE attempt_id=?", (attempt_id,)).fetchone()
        raw = wire.canonical(booking)
        if previous is not None:
            require(previous["booking"] == raw, "conflicting registration under existing attempt ID")
            return self._ticket(previous)
        self._remember(db, catalog)
        fields = ("suite", "shard", "commit", "host_class", "host_id", "generation", "slot", "retry", "lease_until")
        try:
            db.execute("""INSERT INTO attempt
                (attempt_id, catalog_revision, owner, purpose, cohort, selected_at, booking,
                 suite, shard, commit_sha, host_class, host_id, generation, slot, retry, lease_until)
                VALUES (?, ?, ?, 'ordinary', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)""",
                (attempt_id, catalog.revision, catalog.suites[booking["suite"]]["owner"],
                 booking["cohort"] or attempt_id, self._now(), raw, *(booking[name] for name in fields)))
        except sqlite3.IntegrityError as error:
            raise ValueError("scheduled selection already has a different attempt ID") from error
        attempt = self._attempt(db, attempt_id)
        shard = catalog.shard(booking["suite"], booking["shard"])
        if shard["kind"] == "check":
            self._scheduler_check(db, attempt, attempt["selected_at"], "pending", subjects=shard["subjects"])
        return self._ticket(attempt)

    def claim(self, catalog, owner, suite, shard, commit, *, diagnostic=False, host_class=None,
              attempt_id=None, lease_until=None):
        wire.digest(commit, "commit", (40,))
        booked = catalog.shard(suite, shard)
        require(catalog.suites[suite]["owner"] == owner, "foreign suite owner")
        now = self._now()
        lease_until = wire.utc(lease_until) if lease_until is not None else None
        require(lease_until is None or now < lease_until, "lease already expired")
        if host_class is not None:
            require(host_class in booked["hosts"], "unknown booked host class")
        with self._write() as db:
            if diagnostic:
                require(attempt_id is None, "diagnostic claim cannot use a scheduled ticket")
                if host_class is None:
                    require(len(booked["hosts"]) == 1, "choose a diagnostic host class")
                    host_class = booked["hosts"][0]
                self._remember(db, catalog)
                attempt_id = str(uuid4())
                db.execute("""INSERT INTO attempt
                    (attempt_id, suite, shard, commit_sha, catalog_revision, owner, purpose,
                     host_class, cohort, selected_at, booking) VALUES (?, ?, ?, ?, ?, ?, 'diagnostic', ?, ?, ?, ?)""",
                    (attempt_id, suite, shard, commit, catalog.revision, owner, host_class, attempt_id, now,
                     wire.canonical({"subjects": booked["subjects"]}) if booked["kind"] == "check" else b"{}"))
            else:
                candidates = db.execute("""SELECT * FROM attempt WHERE suite=? AND shard=? AND commit_sha=?
                    AND purpose='ordinary' AND claimed_at IS NULL AND released_at IS NULL
                    AND (? IS NULL OR host_class=?) AND (? IS NULL OR attempt_id=?)
                    ORDER BY generation DESC, retry DESC""",
                    (suite, shard, commit, host_class, host_class, attempt_id, attempt_id)).fetchall()
                require(bool(candidates), "no unclaimed scheduled ticket")
                attempt = candidates[0]
                require(host_class is not None or attempt_id is not None or
                        len({candidate["host_class"] for candidate in candidates}) == 1, "choose a scheduled host class")
                require(attempt["owner"] == owner, "foreign ticket owner")
                require(attempt["catalog_revision"] == catalog.revision, "scheduled catalog revision differs")
                if attempt["lease_until"] is not None:
                    require(lease_until is None or lease_until == attempt["lease_until"], "lease differs from booking")
                    lease_until = attempt["lease_until"]
                    require(now < lease_until, "booked lease already expired")
                attempt_id = attempt["attempt_id"]
                active = db.execute("""SELECT attempt_id FROM attempt WHERE suite=? AND shard=? AND host_class=?
                    AND purpose='ordinary' AND claimed_at IS NOT NULL AND released_at IS NULL""",
                    (suite, shard, attempt["host_class"])).fetchone()
                require(active is None, "an ordinary attempt already holds this slot")
            db.execute("UPDATE attempt SET claimed_at=?, lease_until=? WHERE attempt_id=?",
                       (now, lease_until, attempt_id))
            attempt = self._attempt(db, attempt_id)
            if booked["kind"] != "check":
                projection.select(db, attempt)
            return self._ticket(attempt)

    def reanchor(self, suite, shard, host_class, generation):
        """Start a new comparison epoch after an explicit change in main ancestry."""
        wire.count(generation, "generation")
        with self._write() as db:
            projection.reanchor(db, suite, shard, host_class, generation)

    def terminal(self, attempt_id):
        """Read the controller disposition and the sample event IDs currently committed."""
        wire.uuid(attempt_id, "attempt ID")
        with self.snapshot() as db:
            return self._terminal(db, self._attempt(db, attempt_id))

    def fence(self, attempt_id, reason="lease reclaimed", *, disposition="lost"):
        """Release a booking before reclaiming it. Late events remain admissible as history."""
        wire.uuid(attempt_id, "attempt ID")
        wire.text(reason, "fence reason")
        require(disposition in wire.FINISH_STATUS - {"ok"}, "invalid fence disposition")
        with self._write() as db:
            attempt = self._attempt(db, attempt_id)
            if attempt["released_at"] is None:
                now = self._now()
                db.execute("""UPDATE attempt SET fenced_at=?, released_at=?, fence_reason=?
                           WHERE attempt_id=?""", (now, now, reason, attempt_id))
                db.execute("INSERT INTO fence_outcome VALUES (?,?)", (attempt_id, disposition))
                check_outcome = {"timed-out": "timed-out", "deferred": "deferred", "deferred-capacity": "deferred",
                                 "refused": "refused"}.get(disposition, "startup-failed")
                self._scheduler_check(db, attempt, now, check_outcome, reason)
                if projection.is_head(db, attempt_id) is not None:
                    projection.bump(db)
            return self._terminal(db, self._attempt(db, attempt_id))

    @staticmethod
    def _terminal(db, attempt, *, catalog=None):
        attempt_id = attempt["attempt_id"]
        finish = db.execute("SELECT * FROM finish WHERE attempt_id=?", (attempt_id,)).fetchone()
        samples = db.execute("SELECT event_id,row,engine FROM delivered_sample WHERE attempt_id=? ORDER BY event_id",
                             (attempt_id,)).fetchall()
        received = {row["event_id"] for row in samples}
        have = {(row["row"], row["engine"]) for row in samples}
        if catalog is None:
            document = db.execute("SELECT document FROM catalog WHERE revision=?",
                                  (attempt["catalog_revision"],)).fetchone()[0]
            catalog = Catalog(wire.decode(document))
        shard = catalog.shard(attempt["suite"], attempt["shard"])
        expected = {(name, engine) for name, row in shard.get("rows", {}).items()
                    if attempt["host_class"] in row.get("hosts", shard["hosts"]) for engine in row["engines"]}
        delivery = {row[0] for row in db.execute("SELECT event_id FROM expected_delivery WHERE attempt_id=?", (attempt_id,))}
        state = "open"
        disposition = reason = None
        finish_event_id = finish["event_id"] if finish else None
        if attempt["fenced_at"] is not None:
            state = "fenced"
            outcome = db.execute("SELECT disposition FROM fence_outcome WHERE attempt_id=?", (attempt_id,)).fetchone()
            disposition, reason = (outcome[0] if outcome else "lost"), attempt["fence_reason"]
        elif finish is not None:
            state = "finished"
            disposition, reason = finish["disposition"], finish["reason"]
        result = {"state": state, "received_event_ids": sorted(received),
                "finish_event_id": finish_event_id,
                "disposition": disposition, "reason": reason,
                "missing_delivery": sorted(delivery - received),
                "missing_arms": [{"row": row, "engine": engine} for row, engine in sorted(expected - have)]}
        if shard["kind"] == "check":
            result["received_event_ids"] = [row[0] for row in db.execute(
                "SELECT event_id FROM event WHERE attempt_id=? AND kind='check' ORDER BY event_id", (attempt_id,))]
            checks = db.execute("""SELECT event_id, subject, outcome, first_error FROM check_status
                WHERE attempt_id=? AND finished_at IS NOT NULL ORDER BY outcome='ok', observed_at DESC""",
                                (attempt_id,)).fetchall()
            result["missing_subjects"] = sorted(set(shard["subjects"]) - {check["subject"] for check in checks})
            if state == "open" and not result["missing_subjects"]:
                worst = checks[0]
                result.update(state="finished", finish_event_id=worst["event_id"],
                              disposition=worst["outcome"], reason=worst["first_error"])
        return result

    def _stage(self, attempt_id, event_id, raw):
        directory = self.inbox / attempt_id
        directory.mkdir(exist_ok=True, mode=0o700)
        _sync_dir(self.base)
        _sync_dir(self.inbox)
        path = directory / (event_id + ".json")
        if path.exists():
            require(path.read_bytes() == raw, "conflicting bytes under existing event ID")
            _sync_dir(directory)
            return path
        fd, temporary = tempfile.mkstemp(prefix=".pending-", dir=directory)
        try:
            with os.fdopen(fd, "wb") as output:
                output.write(raw)
                output.flush()
                os.fsync(output.fileno())
            os.replace(temporary, path)
            _sync_dir(directory)
        finally:
            Path(temporary).unlink(missing_ok=True)
        return path

    @contextmanager
    def _spool_lock(self):
        with (self.inbox / ".lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            yield

    def _recover(self):
        for path in sorted(self.inbox.glob("*/*.json")):
            try:
                raw = path.read_bytes()
            except FileNotFoundError:
                continue
            event = wire.event(raw)
            require((path.parent.name, path.stem) == (event["attempt_id"], event["event_id"]), "misfiled inbox event")
            with self.snapshot() as db:
                owner = self._attempt(db, event["attempt_id"])["owner"]
            self._submit(owner, raw)
        # A process may have died while writing a temporary spool file.
        for path in self.inbox.glob("*/.pending-*"):
            _clear_spool(path)

    def recover(self):
        """Re-submit inbox entries left between spool rename and commit or acknowledgment."""
        with self._spool_lock():
            self._recover()

    def submit(self, owner, raw):
        with self._spool_lock():
            self._recover()
            try:
                return self._submit(owner, raw)
            except ValueError as error:
                self._record_refusal(owner, raw, str(error))
                raise

    def _record_refusal(self, owner, raw, reason):
        try:
            envelope = wire.decode(raw)
            attempt_id = wire.uuid(envelope.get("attempt_id") if isinstance(envelope, dict) else None, "attempt ID")
        except ValueError:
            return
        with self._write() as db:
            attempt = db.execute(
                "SELECT suite FROM attempt WHERE attempt_id=? AND claimed_at IS NOT NULL AND owner=?",
                (attempt_id, owner)).fetchone()
            if attempt is not None:
                details = dict(suite=attempt["suite"], attempt_id=attempt_id, reason=reason)
                if projection.transition(db, "receiver", attempt["suite"], True, self._now(), details):
                    projection.bump(db)

    def _submit(self, owner, raw):
        event = wire.event(raw)
        attempt_id, event_id = event["attempt_id"], event["event_id"]
        staged = None
        with self._write() as db:
            attempt = self._attempt(db, attempt_id)
            require(attempt["claimed_at"] is not None and attempt["owner"] == owner, "foreign or unclaimed ticket owner")
            require(attempt["catalog_revision"] == event["catalog_revision"], "ticket catalog revision differs")
            require((attempt["suite"], attempt["shard"], attempt["commit_sha"]) ==
                    (event["suite"], event["shard"], event["commit"]), "event differs from ticket selection")
            existing = db.execute("SELECT raw FROM event WHERE event_id=?", (event_id,)).fetchone()
            retired = db.execute("SELECT digest FROM retired_sample WHERE event_id=?", (event_id,)).fetchone()
            if existing is not None:
                require(existing["raw"] == raw, "conflicting bytes under existing event ID")
            elif retired is not None:
                require(retired["digest"] == sha256(raw).hexdigest(), "conflicting bytes under existing event ID")
            else:
                now = self._now()
                before = db.execute("SELECT version FROM page_generation WHERE id=1").fetchone()[0]
                booked = db.execute("SELECT document FROM catalog WHERE revision=?",
                                    (attempt["catalog_revision"],)).fetchone()
                catalog = Catalog(wire.decode(booked["document"]))
                self._validate_delivery(db, attempt, catalog, event)
                staged = self._stage(attempt_id, event_id, raw)
                db.execute("INSERT INTO event VALUES (?, ?, ?, ?, ?)", (event_id, attempt_id, event["kind"], raw, now))
                if event["kind"] == "sample":
                    self._record_sample(db, event)
                elif event["kind"] == "finish":
                    self._record_finish(db, attempt_id, event, now)
                elif attempt["fenced_at"] is None:
                    self._record_check(db, attempt["suite"], attempt["selected_at"], event)
                    if event["finished_at"] is not None:
                        finished = db.execute("""SELECT COUNT(DISTINCT subject) FROM check_status
                            WHERE attempt_id=? AND finished_at IS NOT NULL""", (attempt_id,)).fetchone()[0]
                        if finished == len(catalog.shard(attempt["suite"], attempt["shard"])["subjects"]):
                            db.execute("""UPDATE attempt SET released_at=COALESCE(released_at, ?)
                                          WHERE attempt_id=?""", (now, attempt_id))
                if event["kind"] != "check":
                    projection.received(db, attempt, catalog, event, now)
                if attempt["purpose"] == "ordinary" and projection.transition(
                    db, "receiver", attempt["suite"], False, now, dict(suite=attempt["suite"], attempt_id=attempt_id)
                ):
                    projection.bump(db)
                db.execute("""INSERT INTO receipt_generation
                    SELECT ?, version FROM page_generation WHERE id=1 AND version > ?""", (event_id, before))
            receipt = self._receipt(db, attempt_id, event_id)
        path = staged or self.inbox / attempt_id / (event_id + ".json")
        _clear_spool(path)
        return receipt

    @staticmethod
    def _validate_delivery(db, attempt, catalog, event):
        shard = catalog.validate_event_kind(event)
        attempt_id, event_id = event["attempt_id"], event["event_id"]
        finish = db.execute("SELECT * FROM finish WHERE attempt_id=?", (attempt_id,)).fetchone()
        reserved = db.execute("SELECT attempt_id FROM expected_delivery WHERE event_id=?", (event_id,)).fetchone()
        require(reserved is None or (event["kind"] == "sample" and reserved["attempt_id"] == attempt_id),
                "event ID belongs to a different delivery")
        if event["kind"] == "check":
            catalog.evidence(event["evidence"])
            if event["finished_at"] is not None:
                prior = db.execute("""SELECT event_id FROM check_status WHERE attempt_id=? AND subject=?
                    AND finished_at IS NOT NULL""", (attempt_id, event["subject"])).fetchone()
                require(prior is None or attempt["fenced_at"] is not None, "check subject already has a terminal verdict")
            return
        if event["kind"] == "sample":
            catalog.validate_sample(attempt, event)
            policy = shard["rows"][event["row"]]
            if event["engine"] == "hirsel" and event["status"] == "ok" and policy.get("receipt_identity"):
                projection.validate_identity(event.get("identity"))
            prior = db.execute("SELECT event_id FROM delivered_sample WHERE attempt_id=? AND row=? AND engine=?",
                               (attempt_id, event["row"], event["engine"])).fetchone()
            require(prior is None, "different event ID for an immutable attempt/row/engine")
            if finish is not None:
                require(reserved is not None, "sample omitted from the finish event")
                require(wire.utc(event.get("finished_at", event["measured_at"])) <= finish["finished_at"],
                        "sample ends after finish")
            return
        require(finish is None, "attempt already has a finish event")
        ids = set(event["sample_event_ids"])
        received = db.execute("SELECT event_id, finished_at FROM delivered_sample WHERE attempt_id=?", (attempt_id,)).fetchall()
        require(all(row["event_id"] in ids for row in received), "finish omitted an already delivered sample")
        require(all(row["finished_at"] <= wire.utc(event["finished_at"]) for row in received),
                "finish precedes delivered samples")
        for sample_id in ids:
            other = db.execute("""SELECT attempt_id,kind FROM event WHERE event_id=?
                UNION ALL SELECT attempt_id,'sample' FROM retired_sample WHERE event_id=?""", (sample_id, sample_id)).fetchone()
            reservation = db.execute("SELECT attempt_id FROM expected_delivery WHERE event_id=?", (sample_id,)).fetchone()
            require((other is None or (other["attempt_id"], other["kind"]) == (attempt_id, "sample"))
                    and reservation is None, "finish lists a foreign sample event ID")

    @staticmethod
    def _record_sample(db, sample):
        measured = wire.utc(sample["measured_at"]) if sample["measured_at"] is not None else None
        finished = wire.utc(sample["finished_at"]) if "finished_at" in sample else measured
        key = (sample["attempt_id"], sample["row"], sample["engine"])
        db.execute("INSERT INTO sample VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                   (*key, sample["event_id"], sample["status"], sample.get("reason"), sample["host"]["id"],
                    sample["cohort"], measured, finished, sample["evidence"], sample["contract"]))
        db.executemany("INSERT INTO observation VALUES (?, ?, ?, ?, ?, ?)",
                       ((*key, name, metric["unit"], json.dumps(metric["value"])) for name, metric in sample["metrics"].items()))

    @staticmethod
    def _record_finish(db, attempt_id, event, now):
        db.execute("INSERT INTO finish VALUES (?, ?, ?, ?, ?)",
                   (attempt_id, event["event_id"], wire.utc(event["finished_at"]), event["disposition"], event.get("reason")))
        db.executemany("INSERT INTO expected_delivery VALUES (?, ?)",
                       ((attempt_id, event_id) for event_id in event["sample_event_ids"]))
        # A natural finish releases the active slot. The finish still permits its declared late deliveries.
        db.execute("UPDATE attempt SET released_at=COALESCE(released_at, ?) WHERE attempt_id=?", (now, attempt_id))

    @staticmethod
    def _receipt(db, attempt_id, event_id):
        missing = db.execute("""SELECT expected_delivery.event_id FROM expected_delivery
            LEFT JOIN delivered_sample USING(event_id)
            WHERE expected_delivery.attempt_id=? AND delivered_sample.event_id IS NULL ORDER BY expected_delivery.event_id""",
            (attempt_id,))
        return {"attempt_id": attempt_id, "event_id": event_id, "missing_delivery": [row[0] for row in missing]}
