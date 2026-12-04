"""Persistent selection, artifact readiness and fenced leases for the perf board."""
from contextlib import contextmanager
from dataclasses import asdict, dataclass, field, replace
import hashlib
import json
from pathlib import Path
import re
import sqlite3
import uuid

PROFILE = {
    "awfy": (3600, 0, 35 * 60, 21600),
    "langarena": (3600, 10 * 60, 45 * 60, 21600),
    "frames": (21600, 40 * 60, 10 * 60, 0),
    "structures": (21600, 20 * 60, 30 * 60, 0),
    "compile": (21600, 30 * 60, 40 * 60, 0),
    "r1": (21600, 0, 20 * 60, 0),
    "checkbox": (21600, 0, 30 * 60, 0),
    "store": (86400, 0, 90 * 60, 0),
    "metal": (86400, 0, 30 * 60, 0),
    "s4": (86400, 0, 270 * 60, 0),
    "laws": (86400, 3 * 3600 + 15 * 60, 30 * 60, 0),
}

CANONICAL_TARGETS = ("//:hirsel-cli-bin-hirsel", "//:hirsel-core-rt-archives", "//:hirsel-toolchain")
RELEASE_PLATFORM = "//tools/buck2:release"
BUILD_SECONDS = 45 * 60
CLAIM_SECONDS = 120
BACKOFF_SECONDS = 60
BOAT_TRANSFER_SECONDS = 10 * 60
BOAT_POOLS = {"boat", "boat-law"}
ACTIVE = ("leased", "running")
OUTCOMES = {"ok", "failed-oracle", "regression", "build-error", "timeout",
            "infrastructure", "deferred-capacity", "unavailable"}


def kiln_route(pool, reservation):
    """Recognize the named machine in an operator's reserved Kiln placement."""
    return (reservation.get("slice") == "hirsel_perf.slice"
            and reservation.get("hostname") == pool
            and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.-]*", pool) is not None)


@dataclass(frozen=True)
class Job:
    suite: str
    shard: str
    host: str
    interval: int
    offset: int
    seconds: int
    targets: tuple = ()
    prepare: tuple = ()
    freshness: int = 0
    resource: str = ""
    command: tuple = ()
    kit: tuple = ()
    owner: str = ""
    reservation: dict = field(default_factory=dict)
    platform: str = RELEASE_PLATFORM
    configuration: str = "release"
    arguments: dict = field(default_factory=dict)
    on_build: bool = False
    # The host class, resource and reservation that take this job's selection when its own
    # pool is out of start capacity. It is a separate machine label with its own series.
    fallback: dict = field(default_factory=dict)

    def __post_init__(self):
        if any(not isinstance(part, str) or not part for part in (self.suite, self.shard, self.host)):
            raise ValueError("suite, shard and host must be nonempty")
        if any(type(value) is not int for value in (self.interval, self.offset, self.seconds, self.freshness)):
            raise ValueError("cadence and budget must be integer seconds")
        if (not 0 <= self.offset < self.interval or self.seconds <= 0
                or self.freshness and self.freshness < self.interval):
            raise ValueError("invalid cadence or budget")
        if self.configuration != "release":
            raise ValueError("perf builds require the release configuration")
        if self.fallback and (self.fallback.keys() != {"host", "resource", "reservation"}
                              or self.fallback["host"] in ("", self.host)):
            raise ValueError("a fallback names another host class, its resource and its reservation")
        if set(self.targets) & set(self.prepare):
            raise ValueError("a target must belong to one build phase")
        for target in (*self.targets, *self.prepare):
            if not re.fullmatch(r"(?:root)?//[A-Za-z0-9_./-]*:[A-Za-z0-9_./-]+(?:\[[A-Za-z0-9_-]+\])?", target):
                raise ValueError(f"invalid perf target {target!r}")

    @property
    def pool(self):
        return self.resource or self.host

    def standby(self):
        """This job as it runs on its fallback host class, or None without one."""
        return replace(self, **self.fallback, fallback={}) if self.fallback else None


def build_address(sha, platform, configuration):
    return f"{sha}/{platform}/{configuration}"


class Schedule:
    def __init__(self, root):
        self.root = Path(root)
        self.root.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.db = sqlite3.connect(self.root / "results.sqlite", timeout=30.0)
        self.db.row_factory = sqlite3.Row
        self.db.execute("PRAGMA busy_timeout=30000")
        self.db.execute("PRAGMA journal_mode=WAL")
        self.db.execute("PRAGMA foreign_keys=ON")
        self.db.executescript("""
            CREATE TABLE IF NOT EXISTS dispatch_selection (
                number INTEGER PRIMARY KEY,
                suite TEXT NOT NULL, shard TEXT NOT NULL, host TEXT NOT NULL,
                phase TEXT NOT NULL, pool TEXT NOT NULL, sha TEXT NOT NULL,
                slot INTEGER NOT NULL, selected INTEGER NOT NULL, payload TEXT NOT NULL,
                due INTEGER NOT NULL, state TEXT NOT NULL DEFAULT 'queued',
                retries INTEGER NOT NULL DEFAULT 0, outcome TEXT, evidence TEXT,
                UNIQUE (phase, suite, shard, host, slot, sha)
            );
            CREATE INDEX IF NOT EXISTS dispatch_ready ON dispatch_selection(state, due);
            CREATE TABLE IF NOT EXISTS dispatch_attempt (
                id TEXT PRIMARY KEY,
                selection INTEGER NOT NULL REFERENCES dispatch_selection(number),
                claimed INTEGER NOT NULL, started INTEGER, deadline INTEGER NOT NULL,
                ended INTEGER, outcome TEXT, result TEXT
            );
            CREATE UNIQUE INDEX IF NOT EXISTS dispatch_attempt_live
                ON dispatch_attempt(selection) WHERE ended IS NULL;
            CREATE TABLE IF NOT EXISTS dispatch_artifact (
                address TEXT NOT NULL, target TEXT NOT NULL, artifact TEXT NOT NULL,
                PRIMARY KEY (address, target)
            );
            CREATE TABLE IF NOT EXISTS dispatch_tip (
                sha TEXT PRIMARY KEY, observed INTEGER NOT NULL
            );
        """)

    def close(self):
        self.db.close()

    @contextmanager
    def transaction(self):
        with self.db:
            self.db.execute("BEGIN IMMEDIATE")
            yield

    def enqueue(self, suite, shard, host, phase, pool, sha, slot, now, payload, selected=None):
        """Queue one selection; re-requesting a superseded one revives it at the given place."""
        self.db.execute("""
            INSERT INTO dispatch_selection(suite, shard, host, phase, pool, sha, slot, selected, payload, due)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT DO UPDATE SET
                state = 'queued', outcome = NULL, evidence = NULL, selected = excluded.selected, due = excluded.due,
                payload = excluded.payload
            WHERE outcome = 'superseded'
        """, (suite, shard, host, phase, pool, sha, slot, now if selected is None else selected,
              json.dumps(payload), now))

    def select_bisect(self, job, sha, incident, regression, now):
        payload = asdict(job)
        payload["arguments"]["regression"] = regression
        with self.transaction():
            self.enqueue(job.suite, job.shard, job.host, "measure", job.pool, sha, incident, now, payload)

    def build_sha(self, green, distance, canonical):
        """The one SHA this tick measures: the sentinel's green head when it is newer than the
        newest built SHA and its release build has not failed, else the newest built SHA."""
        built = min(self.db.execute("""
            SELECT sha, MAX(number) AS number FROM dispatch_selection
            WHERE phase = 'build' AND suite = 'kiln' AND outcome = 'ok' GROUP BY sha
        """), key=lambda row: (distance.get(row["sha"], len(distance)), -row["number"]), default=None)
        if green not in distance:
            return built and built["sha"]
        age = distance.get(built["sha"], len(distance)) if built else len(distance)
        failed = bool(self.db.execute("""
            SELECT 1 FROM dispatch_selection WHERE phase = 'build' AND sha = ? AND outcome = 'build-error'
        """, (green,)).fetchone()) and bool(set(canonical) - self.built_targets(green))
        if failed or age <= distance[green]:
            return built and built["sha"]
        return green

    def built_targets(self, sha):
        return {row[0] for row in self.db.execute("""
            SELECT DISTINCT output.key FROM dispatch_selection s
            JOIN dispatch_attempt a ON a.selection = s.number
            JOIN json_each(a.result, '$.artifacts') output
            WHERE s.sha = ? AND s.host = ? AND s.phase IN ('build', 'prepare')
        """, (sha, RELEASE_PLATFORM))}

    def select(self, green, jobs, now, distance, *, canonical=CANONICAL_TARGETS, canary_target=None, canary_sha=None):
        """Snap each due release selection to the one build SHA of this tick.

        `green` is the newest main head the sentinel built green and `distance` maps main's
        first-parent SHAs to their distance from the tip. A red or unchecked head is never built.
        The canary prebuild builds `canary_sha`, the newest head the sentinel judged green on its
        canary inputs too, and nothing without one."""
        with self.transaction():
            sha = self.build_sha(green, distance, canonical)
            if sha is None:
                return
            self.db.execute("INSERT INTO dispatch_tip VALUES (?, ?) ON CONFLICT DO NOTHING", (sha, now))
            for job in jobs:
                slot = now - (now - job.offset) % job.interval
                previous = self.db.execute("""
                    SELECT number, sha, slot, selected, state, payload,
                        (SELECT MAX(started) FROM dispatch_attempt WHERE selection = number
                         AND outcome IS NOT 'deferred-capacity') AS last_start
                    FROM dispatch_selection
                    WHERE phase = 'measure' AND suite = ? AND shard = ? AND host = ?
                    AND outcome IS NOT 'superseded'
                    ORDER BY slot DESC, number DESC LIMIT 1
                """, (job.suite, job.shard, job.host)).fetchone()
                if previous and previous["state"] == "queued":
                    # A waiting selection keeps its place and takes its job's current registration.
                    # While the build of its SHA has not started it follows the build SHA, so
                    # every waiting suite shares one build.
                    waiting = asdict(job)
                    records = (job.pool, json.dumps(waiting))
                    self.db.execute("""UPDATE dispatch_selection SET pool = ?, payload = ?
                        WHERE number = ? AND (pool != ? OR payload != ?)""",
                                    (*records, previous["number"], *records))
                    address = build_address(previous["sha"], waiting["platform"], waiting["configuration"])
                    if (previous["sha"] != sha
                            and {*waiting["targets"], *waiting["prepare"]} - self.artifacts(address).keys()
                            and not self.db.execute("""
                                SELECT 1 FROM dispatch_selection WHERE phase IN ('build', 'prepare')
                                AND sha = ? AND state IN ('leased', 'running')
                            """, (previous["sha"],)).fetchone()):
                        self.db.execute("""
                            UPDATE dispatch_selection SET state = 'terminal', outcome = 'superseded' WHERE number = ?
                        """, (previous["number"],))
                        self.enqueue(job.suite, job.shard, job.host, "measure", job.pool, sha, previous["slot"],
                                     now, waiting, selected=previous["selected"])
                    continue
                if previous:
                    freshness_from = previous["last_start"] or previous["slot"]
                    same_sha = job.freshness and previous["sha"] == sha
                    same_build = job.on_build and previous["sha"] == sha
                    if (same_build or previous["slot"] >= slot or same_sha and (
                            previous["state"] != "terminal" or now - freshness_from < job.freshness)):
                        continue
                self.enqueue(job.suite, job.shard, job.host, "measure", job.pool, sha, slot, now, asdict(job))
            self.plan_builds(sha, now, canonical, canary_target, canary_sha)

    def artifacts(self, address):
        ready = {}
        for row in self.db.execute("SELECT target, artifact FROM dispatch_artifact WHERE address = ?", (address,)):
            artifact = json.loads(row["artifact"])
            if "path" not in artifact or Path(artifact["path"]).exists():
                ready[row["target"]] = artifact
        return ready

    def retire_artifacts(self):
        """Detach unused snapshots before allowing the controller to remove their files."""
        dispatch = self.root.absolute() / "dispatch"
        with self.transaction():
            needed = set()
            for row in self.db.execute("""
                SELECT sha, payload FROM dispatch_selection
                WHERE phase = 'measure' AND state IN ('queued', 'leased', 'running')
            """):
                job = json.loads(row["payload"])
                address = build_address(row["sha"], job["platform"], job["configuration"])
                needed.update((address, target) for target in (*job["targets"], *job["prepare"]))

            indexed = {}
            retained = set()
            for row in self.db.execute("SELECT address, target, artifact FROM dispatch_artifact"):
                location = json.loads(row["artifact"]).get("path")
                if location is None:
                    continue
                path = Path(location)
                attempt, directory, *_ = path.relative_to(dispatch).parts
                if directory != "artifacts":
                    raise ValueError(f"invalid dispatch artifact path: {path}")
                snapshot = dispatch / attempt / directory
                key = (row["address"], row["target"])
                available = path.exists()
                indexed[key] = (snapshot, available)
                if key in needed and available:
                    retained.add(snapshot)
            self.db.executemany("DELETE FROM dispatch_artifact WHERE address = ? AND target = ?",
                                (key for key, (snapshot, available) in indexed.items()
                                 if not available or snapshot not in retained))
        return retained

    def supersede_removed(self, suites):
        """Retire queued measurements whose suite or shard has left the catalog."""
        with self.transaction():
            removed = []
            for row in self.db.execute("""
                SELECT number, suite, shard FROM dispatch_selection
                WHERE state = 'queued' AND phase = 'measure'
            """):
                suite, shard = row["suite"], row["shard"]
                if suite not in suites or shard not in suites[suite]["shards"]:
                    evidence = {"phase": "select", "reason": f"{suite}/{shard} removed from the active catalog"}
                    removed.append((json.dumps(evidence), row["number"]))
            self.db.executemany("""
                UPDATE dispatch_selection SET state = 'terminal', outcome = 'superseded', evidence = ?
                WHERE number = ?
            """, removed)

    def plan_builds(self, head, now, canonical, canary_target, canary_sha):
        observed = self.db.execute("SELECT observed FROM dispatch_tip WHERE sha = ?", (head,)).fetchone()[0]
        wanted = {}
        wanted_scopes = {}
        latest_consumer = {}

        def require(sha, platform, configuration, phase, targets, selected):
            if targets:
                key = (sha, platform, configuration, phase)
                wanted.setdefault(key, set()).update(targets)
                latest_consumer[key] = max(selected, latest_consumer.get(key, 0))
                scope = (build_address(*key[:3]), "canary" if phase == "canary-prebuild" else "materialized")
                wanted_scopes.setdefault(scope, set()).update(targets)

        if set(canonical) - self.built_targets(head):
            require(head, RELEASE_PLATFORM, "release", "build", canonical, observed)
        if canary_target and canary_sha:
            require(canary_sha, RELEASE_PLATFORM, "release", "canary-prebuild", (canary_target,), observed)
        for row in self.db.execute("""
            SELECT sha, selected, payload FROM dispatch_selection WHERE phase = 'measure' AND state = 'queued'
        """):
            job = json.loads(row["payload"])
            address = (row["sha"], job["platform"], job["configuration"])
            require(*address, "build", job["targets"], row["selected"])
            require(*address, "prepare", job["prepare"], row["selected"])

        pending = {}
        queued = {}
        broken = {}
        for row in list(self.db.execute("""
            SELECT * FROM dispatch_selection WHERE phase IN ('build', 'prepare', 'canary-prebuild')
            ORDER BY number DESC
        """)):
            payload = json.loads(row["payload"])
            address = build_address(row["sha"], row["host"], payload["configuration"])
            scope = (address, "canary" if row["phase"] == "canary-prebuild" else "materialized")
            targets = set(payload["targets"])
            if row["state"] == "queued" and not targets & wanted_scopes.get(scope, set()):
                self.db.execute("""
                    UPDATE dispatch_selection SET state = 'terminal', outcome = 'superseded' WHERE number = ?
                """, (row["number"],))
            elif row["state"] != "terminal":
                pending.setdefault(scope, set()).update(targets)
                if row["state"] == "queued":
                    queued.setdefault((scope, row["phase"]), []).append(row)
            elif row["outcome"] not in ("superseded", "deferred-capacity"):
                by_target = broken.setdefault(scope, {})
                built = json.loads(row["evidence"] or "{}").get("artifacts", {})
                for target in targets:
                    failure = None if target in built else (row["outcome"], row["slot"], row["evidence"])
                    by_target.setdefault(target, failure)

        for (sha, platform, configuration, phase), targets in wanted.items():
            address = build_address(sha, platform, configuration)
            scope = (address, "canary" if phase == "canary-prebuild" else "materialized")
            key = (sha, platform, configuration, phase)
            selected = latest_consumer[key]
            missing = targets - self.artifacts(scope_address(*scope)).keys() - pending.get(scope, set())
            missing -= {target for target, failure in broken.get(scope, {}).items()
                        if failure and (failure[0] == "build-error" or failure[1] >= selected)}
            # Additional targets requested after a canonical build use preparation slots.
            lane = phase
            if phase == "build" and self.db.execute("""
                SELECT 1 FROM dispatch_selection WHERE phase = 'build' AND sha = ? AND host = ?
                AND (state IN ('leased', 'running') OR outcome IN ('ok', 'build-error'))
            """, (sha, platform)).fetchone():
                # A new request for an unbuilt target does not replace the shared bundle.
                lane = "prepare"
            # One unclaimed build per address and lane: fold queued requests into a single
            # build that keeps the earliest place, so a later consumer never adds a serial build.
            if not missing and len(queued.get((scope, lane), ())) < 2:
                continue
            waiting = queued.pop((scope, lane), [])
            place = min((row["selected"] for row in waiting), default=now)
            for row in waiting:
                missing |= set(json.loads(row["payload"])["targets"])
                self.db.execute("""
                    UPDATE dispatch_selection SET state = 'terminal', outcome = 'superseded' WHERE number = ?
                """, (row["number"],))
            payload = {"targets": sorted(missing), "seconds": BUILD_SECONDS, "platform": platform,
                       "configuration": configuration, "address": scope_address(*scope)}
            digest = hashlib.sha256(json.dumps(payload["targets"]).encode()).hexdigest()
            # Materialized artifacts share the same checkout path. Buck invocations
            # there must serialize until compiler source paths are checkout-independent.
            pool = "canary-prebuild" if lane == "canary-prebuild" else "build"
            # A later consumer can need the same targets after the earlier snapshot retired.
            self.enqueue("kiln", digest, platform, lane, pool, sha, now, now, payload, selected=place)
            queued[(scope, lane)] = [self.db.execute("""
                SELECT * FROM dispatch_selection WHERE phase = ? AND suite = 'kiln' AND shard = ? AND host = ?
                AND slot = ? AND sha = ?
            """, (lane, digest, platform, now, sha)).fetchone()]
            pending.setdefault(scope, set()).update(missing)

        for row in list(self.db.execute("SELECT * FROM dispatch_selection WHERE phase = 'measure' AND state = 'queued'")):
            job = json.loads(row["payload"])
            address = build_address(row["sha"], job["platform"], job["configuration"])
            ready = self.artifacts(address)
            for target in set(job["targets"] + job["prepare"]) - ready.keys() - pending.get((address, "materialized"), set()):
                failure = broken.get((address, "materialized"), {}).get(target)
                if failure is None:
                    continue
                outcome, _, evidence = failure
                self.db.execute("""
                    UPDATE dispatch_selection SET state = 'terminal', outcome = ?, evidence = ? WHERE number = ?
                """, (outcome, evidence, row["number"]))
                break

    def claim(self, now):
        """Persist leases before dispatching any worker."""
        with self.transaction():
            live = list(self.db.execute("""
                SELECT suite, shard, host, pool FROM dispatch_selection WHERE state IN ('leased', 'running')
            """))
            active = {(row["suite"], row["shard"], row["host"]) for row in live}
            counts = {}
            for row in live:
                counts[row["pool"]] = counts.get(row["pool"], 0) + 1
            claims = []
            for row in list(self.db.execute("""
                SELECT * FROM dispatch_selection WHERE state = 'queued' AND due <= ? ORDER BY selected, number
            """, (now,))):
                key = (row["suite"], row["shard"], row["host"])
                pool = row["pool"]
                job = json.loads(row["payload"])
                if row["phase"] == "measure":
                    address = build_address(row["sha"], job["platform"], job["configuration"])
                    artifacts = self.artifacts(address)
                    targets = set(job["targets"] + job["prepare"])
                    if targets - artifacts.keys():
                        # Waiting on its build is not a capacity deferral: clear any earlier one.
                        self.db.execute("UPDATE dispatch_selection SET outcome = NULL, evidence = NULL "
                                        "WHERE number = ? AND outcome IS NOT NULL", (row["number"],))
                        continue
                    job["artifacts"] = {target: artifacts[target] for target in sorted(targets)}
                else:
                    job["checkout"] = str(self.root / f"{pool}-checkout")
                if key in active or counts.get(pool, 0) >= (4 if pool in BOAT_POOLS else 1):
                    evidence = json.dumps({"phase": "admit", "reason": f"{pool} reservation is busy"})
                    self.db.execute("UPDATE dispatch_selection SET outcome = 'deferred-capacity', evidence = ? "
                                    "WHERE number = ?", (evidence, row["number"]))
                    continue
                attempt = str(uuid.uuid4())
                self.db.execute("UPDATE dispatch_selection SET state = 'leased', outcome = NULL, evidence = NULL "
                                "WHERE number = ?", (row["number"],))
                self.db.execute("""
                    INSERT INTO dispatch_attempt(id, selection, claimed, deadline) VALUES (?, ?, ?, ?)
                """, (attempt, row["number"], now, now + CLAIM_SECONDS))
                ordinal = self.db.execute("SELECT COUNT(*) - 1 FROM dispatch_attempt WHERE selection = ?",
                                          (row["number"],)).fetchone()[0]
                claims.append(self.request(row, attempt, ordinal, job))
                active.add(key)
                counts[pool] = counts.get(pool, 0) + 1
            return claims

    def request(self, row, attempt, ordinal, payload):
        return payload | {key: row[key] for key in
                          ("suite", "shard", "host", "phase", "pool", "sha", "slot", "selected")} | {
            "id": attempt, "generation": row["number"], "retry": ordinal}

    def attempt(self, attempt):
        row = self.db.execute("""
            SELECT dispatch_selection.*, dispatch_attempt.*, dispatch_attempt.outcome AS attempt_outcome
            FROM dispatch_attempt JOIN dispatch_selection ON selection = number WHERE id = ?
        """, (attempt,)).fetchone()
        if row is None:
            raise ValueError("unknown perf attempt")
        result = dict(row)
        result["result"] = json.loads(row["result"]) if row["result"] else None
        result["outcome"] = result.pop("attempt_outcome")
        return result

    def start(self, attempt, now):
        with self.transaction():
            row = self.attempt(attempt)
            if row["ended"] is not None or row["state"] != "leased" or now >= row["deadline"]:
                return False
            payload = json.loads(row["payload"])
            budget = payload["seconds"]
            if row["pool"] in BOAT_POOLS or kiln_route(row["pool"], payload.get("reservation", {})):
                budget += BOAT_TRANSFER_SECONDS
            self.db.execute("UPDATE dispatch_attempt SET started = ?, deadline = ? WHERE id = ?",
                            (now, now + budget, attempt))
            self.db.execute("UPDATE dispatch_selection SET state = 'running' WHERE number = ?", (row["selection"],))
            return True

    def expired(self, now):
        return [self.attempt(row[0]) for row in self.db.execute(
            "SELECT id FROM dispatch_attempt WHERE ended IS NULL AND deadline <= ?", (now,))]

    def active(self):
        return [self.attempt(row[0]) for row in self.db.execute(
            "SELECT id FROM dispatch_attempt WHERE ended IS NULL ORDER BY claimed")]

    def finish(self, attempt, outcome, now, result):
        if outcome not in OUTCOMES:
            raise ValueError(f"unknown perf outcome {outcome!r}")
        with self.transaction():
            row = self.attempt(attempt)
            if row["ended"] is not None or row["state"] not in ACTIVE:
                return False
            selection = row["selection"]
            payload = json.loads(row["payload"])
            self.db.execute("""
                UPDATE dispatch_attempt SET ended = ?, outcome = ?, result = ? WHERE id = ?
            """, (now, outcome, json.dumps(result), attempt))
            self.db.execute("""
                UPDATE dispatch_selection SET state = 'terminal', outcome = ?, evidence = ? WHERE number = ?
            """, (outcome, json.dumps(result), selection))
            artifacts = result.get("artifacts", {})
            if row["phase"] != "measure":
                if set(artifacts) - set(payload["targets"]) or (outcome == "ok" and set(artifacts) != set(payload["targets"])):
                    raise ValueError("build receipt does not match the leased targets")
                self.db.executemany("INSERT INTO dispatch_artifact VALUES (?, ?, ?) ON CONFLICT DO NOTHING",
                                    [(payload["address"], label, json.dumps(output)) for label, output in artifacts.items()])
            if payload.get("fallback") and (
                outcome == "deferred-capacity" and result.get("starts_exhausted")
                or outcome == "unavailable" and result.get("cpu_class_mismatch")
            ):
                self.place_fallback(row, payload, now)
            elif outcome == "deferred-capacity" or (outcome == "infrastructure" and not row["retries"]):
                self.db.execute("""
                    UPDATE dispatch_selection SET state = 'queued', due = ?, retries = retries + ? WHERE number = ?
                """, (now + BACKOFF_SECONDS, int(outcome == "infrastructure"), selection))
            return True

    def place_fallback(self, row, payload, now):
        """Queue a selection on its fallback class, under that class's own identity.

        One selection waits per fallback class: a newer SHA takes the earliest waiting place."""
        standby = payload | payload["fallback"] | {"fallback": {}}
        host = standby["host"]
        waiting = list(self.db.execute("""
            SELECT number, selected FROM dispatch_selection
            WHERE phase = 'measure' AND suite = ? AND shard = ? AND host = ? AND state = 'queued'
        """, (row["suite"], row["shard"], host)))
        self.db.executemany("""
            UPDATE dispatch_selection SET state = 'terminal', outcome = 'superseded' WHERE number = ?
        """, [(other["number"],) for other in waiting])
        place = min([row["selected"], *(other["selected"] for other in waiting)])
        self.enqueue(row["suite"], row["shard"], host, "measure", standby["resource"] or host, row["sha"],
                     row["slot"], now, standby, selected=place)


def scope_address(address, kind):
    return f"{address}/canary" if kind == "canary" else address
