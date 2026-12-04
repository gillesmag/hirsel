"""The board history should ignore flat counters and short wall-time series."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
from uuid import uuid4

TOOLS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(TOOLS))
PYTHON = sys.executable or "python3"

def perf_row(contract, *, peers=(), trend=False):
    return {
        "contract": contract * 64, "rounds": 1,
        "engines": {"hirsel": {"toolchain": None}, **{peer: {"engine": "d" * 40} for peer in peers}},
        "required_peers": list(peers),
        "metrics": {"instructions": {"unit": "instructions:u", "direction": "cost", "aggregation": "single",
                                     "integer": True, "zero": False,
                                     **({"trend": True} if trend else {"gate": {"percent": 2}})}},
    }


class PerfFixture:
    def __init__(self, base, rows):
        from perf_board.catalog import Catalog
        from perf_board.store import Store

        self.now = "2026-11-30T08:04:00Z"
        self.store = Store(base, clock=lambda: self.now)
        self.catalog = Catalog({
            "hosts": {"boat": {"cpu_model": "EPYC"}},
            "suites": {"store": {"owner": "store", "shards": {"r1": {"kind": "perf", "hosts": ["boat"], "rows": rows}}}},
        })
        self.generation = 0
        self.delivered = {}

    def claim(self, commit, *, ancestors=(), retry_of=None):
        if retry_of:
            generation, slot, retry = (retry_of[key] for key in ("generation", "slot", "retry"))
        else:
            self.generation += 1
            generation, slot, retry = self.generation, f"slot{self.generation}", -1
        booking = self.store.register_ticket(self.catalog, str(uuid4()), "store", "r1", commit,
                                             "boat", generation, slot, ancestors=ancestors, retry=retry + 1)
        ticket = self.store.claim(self.catalog, "store", "store", "r1", commit, attempt_id=booking["attempt_id"])
        self.delivered[ticket["attempt_id"]] = []
        return ticket

    @staticmethod
    def event(ticket, kind):
        fields = {key: ticket[key] for key in ("attempt_id", "catalog_revision", "suite", "shard", "commit")}
        return dict(fields, schema="hirsel.perf/1", kind=kind, event_id=str(uuid4()))

    def document(self, ticket, row, value, *, engine="hirsel", evidence=None, cycles=None):
        recipe = self.catalog.shard("store", "r1")["rows"][row]
        event = self.event(ticket, "sample")
        metrics = {"instructions": {"value": value, "unit": "instructions:u"}}
        if cycles is not None:
            metrics["cycles"] = {"value": cycles, "unit": "cycles:u"}
        return dict(event, row=row, engine=engine, cohort=ticket["cohort"], contract=recipe["contract"],
                    host={"class": "boat", "id": "vm-1", "cpu_model": "EPYC", "core_kind": "physical",
                          "cpus": {"measure": [2]}, "kernel": "6.18", "environment": "2" * 64},
                    pins={"toolchain": ticket["commit"]} if engine == "hirsel" else {"engine": "d" * 40},
                    started_at=self.now, measured_at=self.now,
                    rounds=1, failures=0, status="ok", evidence=evidence or f"runs/{event['event_id']}.json",
                    metrics=metrics)

    def sample(self, ticket, row, value, **kwargs):
        event = self.document(ticket, row, value, **kwargs)
        raw = json.dumps(event).encode()
        self.store.submit("store", raw)
        self.delivered[ticket["attempt_id"]].append(event["event_id"])
        return event, raw

    def finish(self, ticket):
        event = dict(self.event(ticket, "finish"), finished_at=self.now, disposition="ok",
                     sample_event_ids=self.delivered[ticket["attempt_id"]])
        self.store.submit("store", json.dumps(event).encode())

    def result(self, row, commit, metric="instructions"):
        with self.store.snapshot() as db:
            result = db.execute("""SELECT value,verdict,baseline_attempt_id FROM row_result
                WHERE row=? AND commit_sha=? AND engine='hirsel' AND metric=?""", (row, commit, metric)).fetchone()
            return (json.loads(result[0]), result[1], result[2]) if result else None

    def alerts(self):
        return [(alert["details"]["row"], alert["transition"]) for alert in self.store.board_snapshot()["alerts"]]


class BoardHistoryTest(unittest.TestCase):
    def test_independent_correctness_outcomes_keep_prior_completion(self):
        from perf_board import wire
        from perf_board.catalog import Catalog
        from perf_board.check_jobs import Worker, laws, verdict
        from perf_board.store import Store

        previous, current = "a" * 40, "b" * 40
        package = "package/archive"
        cases = {"laws": (package, "timed-out", 1), "bootstrap": ("main", "startup-failed", 0),
                 "decoder": ("main", "deferred", 0)}
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            store = Store(base)
            catalog = Catalog({"hosts": {"host": {}}, "suites": {
                job: {"owner": "verification", "shards": {
                    shard: {"kind": "check", "hosts": ["host"], "subjects": [shard]}}}
                for job, (shard, _, _) in cases.items()
            } | {"law-traces": {"owner": "verification", "shards": {
                "main": {"kind": "check", "hosts": ["host"], "subjects": ["store", "fleet"]},
            }}}})

            def worker(job, sha, generation):
                shard = cases[job][0]
                ticket = store.schedule(catalog, job, shard, sha, "host", generation, str(generation))
                ticket = store.claim(catalog, "verification", job, shard, sha, attempt_id=ticket["attempt_id"])
                return Worker(dict(ticket=ticket, sha=sha, evidence_output=base / ticket["attempt_id"],
                                   evidence_dir=f"dispatch/{ticket['attempt_id']}", state=base,
                                   artifacts={"//:hirsel-toolchain": {"paths": [str(base)]}}))

            def package_result(w, code, *, empty=False):
                result = w.out / "laws/archive"
                result.mkdir()
                phase = {"phase": "compile_check", "pid": 1, "start_ns": 10, "end_ns": 100,
                         "store": {
                             "hit": {"count": 1, "elapsed_ns": 5},
                             "miss": {"count": 0, "elapsed_ns": 0},
                             "error": {"count": 0, "elapsed_ns": 0},
                             "write": {"count": 0, "elapsed_ns": 0},
                             "slowest": [{"outcome": "hit", "start_ns": 20, "elapsed_ns": 5}],
                         }}
                report = {"summary": {"not_run": 0}, "reach": {
                    "package": "archive@1", "tripwires": {"reached": 0, "total": 0},
                    "definitions": [], "reached_outside": [],
                }, "tests": [] if empty else [
                    {"definition": "archive@1/archive/read", "passed": True, "timed_out": False,
                     "source": "executed", "laws": []},
                    *([{"definition": "archive@1/archive/replay", "passed": False,
                        "timed_out": True}] if code else []),
                ]}
                (result / "tests.jsonl").write_bytes(b"\n".join(map(wire.canonical, (phase, report))) + b"\n")
                return code

            with patch.dict(os.environ, {"HIRSEL_PERF_EMIT": ""}):
                green = worker("laws", previous, 1)
                with patch.object(green, "command", side_effect=lambda *_args, **_kw: package_result(green, 0)):
                    self.assertEqual(green.run(laws), 0)
                old, = store.check_status(job="laws")
                empty = worker("laws", current, 2)
                with patch.object(empty, "command", side_effect=lambda *_args, **_kw: package_result(empty, 0, empty=True)):
                    self.assertEqual(empty.run(laws), 1)
                partial, = store.check_status(job="laws")
                self.assertEqual((partial["commit"], partial["subject"], partial["outcome"],
                                  partial["checked"], partial["expected"], partial["first_error"]),
                                 (current, package, "partial", 0, 0, "zero executed law bodies"))
                self.assertEqual(partial["last_completed_at"], old["finished_at"])
                expired = worker("laws", current, 3)
                with patch.object(expired, "command", side_effect=lambda *_args, **_kw: package_result(expired, 124)):
                    self.assertEqual(expired.run(laws), 124)
                def startup_error(_):
                    raise OSError("exec refused")

                worker("bootstrap", current, 2).run(startup_error)
                worker("decoder", current, 2).run(lambda _: verdict(75))
            with store.snapshot() as db:
                statuses = {item["job"]: item for item in store.check_status(db=db)}
            for job, (subject, outcome, checked) in cases.items():
                with self.subTest(job=job):
                    found = statuses[job]
                    self.assertEqual((found["commit"], found["subject"], found["outcome"], found["checked"]),
                                     (current, subject, outcome, checked))
            self.assertEqual(statuses["laws"]["first_error"], "archive@1/archive/replay")
            self.assertEqual(statuses["laws"]["last_completed_at"], old["finished_at"])
            self.assertIsNone(statuses["decoder"]["last_completed_at"])
            trace = store.schedule(catalog, "law-traces", "main", current, "host", 2, "2")
            with store.snapshot() as db:
                self.assertEqual(store.board_snapshot(catalog, db=db)["scopes"], [])
                before = store.board_snapshot(db=db)["generation"]
                self.assertEqual(store.terminal(trace["attempt_id"])["missing_subjects"], ["fleet", "store"])
            store.fence(trace["attempt_id"], "test deadline expired", disposition="timed-out")
            with store.snapshot() as db:
                self.assertGreater(store.board_snapshot(db=db)["generation"], before)
                self.assertEqual({row["subject"]: row["outcome"] for row in store.check_status(db, job="law-traces")},
                                 {"store": "timed-out", "fleet": "timed-out"})
            self.assertEqual(store.terminal(trace["attempt_id"])["missing_subjects"], [])

    def test_check_subjects_close_the_lease_and_publish_in_one_transaction(self):
        from perf_board import wire
        from perf_board.catalog import Catalog
        from perf_board.store import Store

        commit = "a" * 40
        subjects = ["package/store", "package/fleet"]
        catalog = Catalog({"hosts": {"controller": {}}, "suites": {
            "laws": {"owner": "verification", "shards": {
                "batch": {"kind": "check", "hosts": ["controller"], "subjects": subjects},
            }},
        }})
        with tempfile.TemporaryDirectory() as directory:
            store = Store(directory)
            booking = store.schedule(catalog, "laws", "batch", commit, "controller", 1, "night")
            ticket = store.claim(catalog, "verification", "laws", "batch", commit,
                                 attempt_id=booking["attempt_id"])
            attempt = ticket["attempt_id"]
            history = [{"package": "store@1", "tests": 12, "law_count": 8,
                        "witnesses": [["store@1/laws/trace", "7", "recovered", 3],
                                      ["store@1/laws/trace", "7", "slow path", 0]],
                        "tripwires": {"reached": 7, "total": 9},
                        "definitions": {"store@1/store/recover": 2},
                        "reached_outside": ["runner@1/runner/apply#assert1"]}]
            for subject, outcome in zip(subjects, ("ok", "timed-out"), strict=True):
                observed = wire.now()
                raw = wire.canonical(dict(
                    schema=wire.SCHEMA, kind="check", event_id=str(uuid4()), attempt_id=attempt,
                    suite="laws", shard="batch", commit=commit, catalog_revision=catalog.revision,
                    subject=subject, observed_at=observed, started_at=observed, finished_at=observed,
                    checked=12 if outcome == "ok" else 4, expected=12, outcome=outcome,
                    first_error=None if outcome == "ok" else "fleet@1/laws/trace",
                    evidence=f"checks/{subject}.json", complete=outcome == "ok",
                    **({"laws": history} if outcome == "ok" else {})))
                before = store.board_snapshot(catalog)["generation"]
                store.submit("verification", raw)
                store.submit("verification", raw)
                with store.snapshot() as db:
                    board = store.board_snapshot(catalog, db=db)
                    status = {row["subject"]: row for row in store.check_status(db)}
                    observed_history = list(db.execute("""SELECT check_status.subject, reports
                        FROM law_history JOIN check_status USING(event_id)"""))
                self.assertEqual(board["generation"], before + 1)
                self.assertEqual([(row["subject"], wire.decode(row["reports"])) for row in observed_history],
                                 [(subjects[0], history)])
                self.assertEqual(board["scopes"], [])
                self.assertEqual(status[subject]["outcome"], outcome)
                if outcome == "ok":
                    self.assertEqual(store.terminal(attempt)["state"], "open")
                    self.assertEqual(store.terminal(attempt)["missing_subjects"], ["package/fleet"])
                    self.assertEqual(status[subject]["last_completed_at"], observed)
                else:
                    self.assertEqual(store.terminal(attempt)["state"], "finished")
                    self.assertEqual(store.terminal(attempt)["disposition"], "timed-out")
                    self.assertEqual(status[subject]["checked"], 4)
                    self.assertIsNone(status[subject]["last_completed_at"])

    def test_store_runner_contract_matrix_reaches_the_receiver(self):
        from perf_board import wire
        from perf_board.catalog import Catalog
        from perf_board.store import Store

        sys.path.insert(0, str(TOOLS.parent / "bench/awfy"))
        from perf_sr import envelope
        from sr_perf_fixture import DIGEST, PINS, R1_HOST, REVISION, contract_matrix, documents, expected_values, records, slot

        metric_specs = {
            "instructions": ("instructions:u", True), "cycles": ("cycles:u", True),
            "kernel_instructions": ("instructions:k", True), "instructions_per_commit": ("instructions/commit", False),
            "wall_seconds": ("s", False), "place_cpu_per_ack": ("us/ack", False),
            "tps": ("transactions/s", False), "toggles_per_second": ("toggles/s", False),
            "rss_per_session": ("B/session", False), "p50": ("ms", False), "p99": ("ms", False),
        }
        catalog_document = {"hosts": {}, "suites": {}}
        values = expected_values()
        for (row, engine), data in records().items():
            suite, shard = slot(row)
            host = data["host"]
            catalog_document["hosts"][host["class"]] = {"core_kind": host["core_kind"], "cpu_model": host["cpu_model"]}
            shards = catalog_document["suites"].setdefault(suite, {"owner": "store-runner", "shards": {}})["shards"]
            declaration = shards.setdefault(shard, {"kind": "perf", "hosts": [host["class"]], "rows": {}})
            declared_row = declaration["rows"].setdefault(row, {
                "contract": DIGEST, "engines": {}, "rounds": 3 if suite == "keynote2" else 1, "metrics": {},
            })
            declared_row["engines"][engine] = PINS
            for name in values[row, engine]:
                unit, integer = metric_specs[name]
                direction = "rate" if unit in ("transactions/s", "toggles/s") else "cost"
                declared_row["metrics"][name] = dict(unit=unit, integer=integer, direction=direction,
                                                    zero=False, aggregation="single")
        catalog = Catalog(catalog_document)

        def collect(change, rows, expected):
            with tempfile.TemporaryDirectory() as temporary:
                store = Store(Path(temporary), clock=lambda: "2026-11-30T08:04:00Z")
                owner = "store-runner"
                tickets = {}
                for suite, details in catalog.suites.items():
                    for shard, config in details["shards"].items():
                        host_class, = config["hosts"]
                        store.schedule(catalog, suite, shard, REVISION, host_class, 1, "01:00Z",
                                       host_id=R1_HOST if shard == "r1" else None)
                        tickets[suite, shard] = store.claim(catalog, owner, suite, shard, REVISION)
                received = {key: [] for key in tickets}
                events = documents(rows, tickets)
                for (row, engine), event in events.items():
                    if ((change == "CPU class" and event["host"]["core_kind"] == "e-core")
                            or (change == "host booking" and event["host"]["id"] == "other-kiln-host")):
                        with self.assertRaisesRegex(ValueError, "booked host"):
                            store.submit(owner, wire.canonical(event))
                        continue
                    if change == "reference" and event["row"] == "store/r1/dev":
                        wrong = event | {"metrics": {"unexpected": {"value": 1, "unit": "instructions:u"}}}
                        with self.assertRaisesRegex(ValueError, "metric IDs"):
                            store.submit(owner, wire.canonical(wrong))
                    raw = wire.canonical(event)
                    store.submit(owner, raw)
                    store.submit(owner, raw)
                    received[slot(row)].append(event["event_id"])

                for key, ticket in tickets.items():
                    finish = envelope(ticket, "finish", "finish") | {
                        "finished_at": "2026-11-30T08:03:00Z", "disposition": "ok", "sample_event_ids": received[key],
                    }
                    self.assertEqual(store.submit(owner, wire.canonical(finish))["missing_delivery"], [])
                actual = {key: {} for key in rows}
                with store.snapshot() as db:
                    for row in db.execute("SELECT row, engine, metric, value FROM observation"):
                        actual[row["row"], row["engine"]][row["metric"]] = json.loads(row["value"])
                    pairs = db.execute("""
                        SELECT h.row, p.engine, h.metric FROM observation h
                        JOIN observation p USING(attempt_id, row, metric, unit)
                        JOIN sample hs ON (h.attempt_id, h.row, h.engine) = (hs.attempt_id, hs.row, hs.engine)
                        JOIN sample ps ON (p.attempt_id, p.row, p.engine) = (ps.attempt_id, ps.row, ps.engine)
                        WHERE h.engine='hirsel' AND p.engine!='hirsel'
                          AND (hs.host_id, hs.cohort, hs.contract) = (ps.host_id, ps.cohort, ps.contract)
                    """)
                    actual_pairs = {tuple(pair) for pair in pairs}
                expected_pairs = {(row, engine, name) for (row, engine), metrics in expected.items()
                                  if engine != "hirsel"
                                  for name in metrics if name in expected[row, "hirsel"]}
                self.assertEqual(actual_pairs, expected_pairs)
                return actual

        contract_matrix(self, collect)

    def test_perf_feed_preserves_the_booked_acquisition_across_reordered_delivery(self):
        from perf_board.catalog import Catalog
        from perf_board.store import Store

        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            commit = "a" * 40
            contract = "1" * 64
            host = {"class": "boat", "id": "vm-1", "cpu_model": "EPYC", "core_kind": "physical",
                    "cpus": {"measure": [2]}, "kernel": "6.18", "environment": "2" * 64}
            catalog = Catalog({
                "hosts": {"boat": {"cpu_model": "EPYC", "core_kind": "physical"}},
                "suites": {"store": {"owner": "store", "shards": {"r1": {
                    "kind": "perf", "hosts": ["boat"], "rows": {"store/r1/dev": {
                        "contract": contract, "rounds": 1, "engines": {"hirsel": {"toolchain": None}},
                        "metrics": {"instructions": {"unit": "instructions:u", "direction": "cost",
                                                     "aggregation": "single", "integer": True, "zero": False}},
                    }},
                }}}},
            })
            store = Store(base, clock=lambda: "2026-11-30T08:04:00Z")
            attempt_id = str(uuid4())
            booking = (catalog, attempt_id, "store", "r1", commit, "boat", 7, "08:00Z")
            store.register_ticket(*booking)
            with self.assertRaisesRegex(ValueError, "owner"):
                store.claim(catalog, "other", "store", "r1", commit)
            with self.assertRaisesRegex(ValueError, "conflicting registration"):
                store.register_ticket(*booking[:-1], "09:00Z")
            (base / "catalog.json").write_bytes(catalog.raw)
            cli = [PYTHON, (TOOLS / "perf-board"), "--state", base, "--owner", "store"]
            ticket = json.loads(subprocess.check_output([*cli, "claim", "store", "r1", commit]))
            self.assertEqual(store.register_ticket(*booking)["claimed_at"], ticket["claimed_at"])
            with self.assertRaisesRegex(ValueError, "no unclaimed scheduled ticket"):
                store.claim(catalog, "store", "store", "r1", commit)
            fields = {key: ticket[key] for key in ("attempt_id", "catalog_revision", "suite", "shard", "commit")}
            sample = dict(fields, schema="hirsel.perf/1", kind="sample", event_id=str(uuid4()),
                          row="store/r1/dev", engine="hirsel", contract=contract, cohort=ticket["cohort"],
                          host=host, pins={"toolchain": commit}, started_at="2026-11-30T08:00:00Z",
                          measured_at="2026-11-30T08:03:00Z", rounds=1, failures=0, status="ok",
                          evidence="r1/receipt.json", metrics={"instructions": {"value": 8380121643,
                                                                                "unit": "instructions:u"}})
            finish = dict(fields, schema="hirsel.perf/1", kind="finish", event_id=str(uuid4()),
                          finished_at="2026-11-30T08:03:01Z", disposition="ok", sample_event_ids=[sample["event_id"]])

            def submit(document):
                return store.submit("store", json.dumps(document).encode())

            receipt = subprocess.check_output([*cli, "submit"], input=json.dumps(finish).encode())
            self.assertEqual(json.loads(receipt)["missing_delivery"], [sample["event_id"]])
            for mutation, diagnostic in [
                ({"catalog_revision": "f" * 64}, "revision"),
                ({"host": dict(host, core_kind="SMT")}, "booked host"),
                ({"metrics": {"instructions": {"value": 1, "unit": "cycles:u"}}}, "unit"),
                ({"row": "store/r1/release"}, "row"),
                ({"rounds": 0}, "rounds"),
            ]:
                with self.subTest(diagnostic=diagnostic), self.assertRaisesRegex(ValueError, diagnostic):
                    submit(dict(sample, **mutation))
            self.assertEqual(submit(sample)["missing_delivery"], [])
            submit(sample)
            result = store.terminal(attempt_id)
            self.assertEqual((result["state"], result["received_event_ids"]), ("finished", [sample["event_id"]]))

            late_id = str(uuid4())
            store.register_ticket(catalog, late_id, "store", "r1", commit, "boat", 8, "09:00Z")
            late = store.claim(catalog, "store", "store", "r1", commit, attempt_id=late_id)
            timeout = store.fence(late_id, "worker exceeded its lease", disposition="timed-out")
            self.assertEqual((timeout["disposition"], timeout["missing_arms"]),
                             ("timed-out", [{"row": "store/r1/dev", "engine": "hirsel"}]))
            store.register_ticket(catalog, str(uuid4()), "store", "r1", commit, "boat", 8, "09:00Z", retry=1)
            store.claim(catalog, "store", "store", "r1", commit)
            late_sample = dict(sample, attempt_id=late_id, cohort=late["cohort"], event_id=str(uuid4()))
            submit(late_sample)
            result = store.terminal(late_id)
            self.assertEqual((result["state"], result["received_event_ids"]), ("fenced", [late_sample["event_id"]]))
            with self.assertRaisesRegex(ValueError, "event ID"):
                submit(dict(sample, evidence="r1/changed.json"))
            with store.snapshot() as db:
                self.assertEqual([int(row["value"]) for row in db.execute(
                    "SELECT value FROM observation WHERE attempt_id=?", (attempt_id,))],
                                 [8380121643])

    def test_perf_baselines_hold_independently_of_repeats_peers_and_contracts(self):
        from perf_board.catalog import Catalog

        with tempfile.TemporaryDirectory() as temporary:
            paired = perf_row("2", peers=["rust"])
            paired["metrics"]["cycles"] = dict(unit="cycles:u", direction="cost", aggregation="single",
                                                integer=True, zero=False)
            fixture = PerfFixture(temporary, {
                "plain/r1": perf_row("1"),
                "paired/r1": paired,
                "method/r1": perf_row("3"),
            })
            a, b, c = (letter * 40 for letter in "abc")
            first = fixture.claim(a)
            fixture.sample(first, "plain/r1", 100)
            fixture.sample(first, "paired/r1", 100, cycles=90)
            fixture.sample(first, "paired/r1", 100, engine="rust", cycles=91)
            fixture.sample(first, "method/r1", 100)
            fixture.finish(first)

            repeat = fixture.claim(a)
            fixture.sample(repeat, "plain/r1", 300)
            self.assertEqual(fixture.result("plain/r1", a), (300, "seed", None))
            fixture.finish(repeat)

            document = json.loads(fixture.catalog.raw)
            document["suites"]["store"]["shards"]["r1"]["rows"]["method/r1"]["contract"] = "4" * 64
            fixture.catalog = Catalog(document)
            second = fixture.claim(b, ancestors=[a])
            fixture.sample(second, "plain/r1", 110)
            fixture.sample(second, "paired/r1", 101)
            fixture.sample(second, "method/r1", 200)
            self.assertEqual(fixture.result("plain/r1", b), (110, "regression", first["attempt_id"]))
            self.assertEqual(fixture.result("paired/r1", b), (101, "pending-peer", None))
            self.assertEqual(fixture.result("method/r1", b), (200, "seed", None))
            fixture.finish(second)

            late = fixture.claim(c, ancestors=[a, b])
            fixture.store.fence(late["attempt_id"], "worker disappeared")
            newer = fixture.claim(c, ancestors=[a, b], retry_of=late)
            fixture.sample(newer, "plain/r1", 108)
            fixture.sample(newer, "paired/r1", 102, engine="rust")
            fixture.sample(newer, "paired/r1", 102, cycles=92)
            fixture.sample(newer, "method/r1", 201)
            fixture.sample(late, "plain/r1", 80)
            self.assertEqual(fixture.result("plain/r1", c), (108, "regression", first["attempt_id"]))
            self.assertEqual(fixture.result("paired/r1", c), (102, "pass", first["attempt_id"]))
            self.assertEqual(fixture.result("method/r1", c), (201, "pass", second["attempt_id"]))
            self.assertEqual(fixture.alerts(), [("plain/r1", "opened")])
            board = fixture.store.board_snapshot()
            arm = board["scopes"][0]["rows"]["plain/r1"]["arms"]["hirsel"]
            self.assertEqual(arm["current"]["sample"]["metrics"]["instructions"]["value"], 108)
            comparison = arm["last_eligible"]["comparisons"]["instructions"]
            self.assertEqual((comparison["verdict"], comparison["anchor"]["value"]), ("regression", 100))
            peer_arms = board["scopes"][0]["rows"]["paired/r1"]["arms"]
            rust_cycles = peer_arms["rust"]["metrics"]["cycles"]
            self.assertIsNone(rust_cycles["current"])
            self.assertEqual(rust_cycles["last_eligible"]["sample"]["metrics"]["cycles"]["value"], 91)
            self.assertEqual(peer_arms["hirsel"]["current"]["comparisons"]["cycles"]["verdict"], "pending-peer")
            alert_id = board["alerts"][0]["id"]
            fixture.store.acknowledge_alerts(alert_id)
            acknowledged = fixture.store.board_snapshot()
            self.assertEqual((acknowledged["generation"], acknowledged["active_alert_ids"], acknowledged["alerts"]),
                             (board["generation"], [alert_id], []))

    def test_perf_spool_recovery_commits_value_and_alert_once(self):
        crash = """
import os
import sys
from contextlib import contextmanager
from perf_board.store import Store
class CrashingStore(Store):
    @contextmanager
    def _write(self):
        with super()._write() as db:
            yield db
            if sys.argv[2] == "before":
                os._exit(81)
        os._exit(82)
CrashingStore(sys.argv[1], clock=lambda: "2026-11-30T08:04:00Z").submit("store", sys.stdin.buffer.read())
"""
        from perf_board.store import Store
        for boundary, code in (("before", 81), ("after", 82)):
            with self.subTest(boundary=boundary), tempfile.TemporaryDirectory() as temporary:
                fixture = PerfFixture(temporary, {"plain/r1": perf_row("1")})
                a, b = "a" * 40, "b" * 40
                first = fixture.claim(a)
                fixture.sample(first, "plain/r1", 100)
                fixture.finish(first)
                second = fixture.claim(b, ancestors=[a])
                sample = fixture.document(second, "plain/r1", 150)
                raw = json.dumps(sample).encode()
                child = subprocess.run([PYTHON, "-c", crash, temporary, boundary], cwd=TOOLS, input=raw)
                self.assertEqual(child.returncode, code)
                self.assertEqual(fixture.result("plain/r1", b),
                                 None if boundary == "before" else (150, "regression", first["attempt_id"]))
                fixture.store = Store(temporary, clock=lambda: "2026-11-30T08:04:00Z")
                fixture.store.recover()
                fixture.store.submit("store", raw)
                fixture.store.recover()
                self.assertEqual(fixture.result("plain/r1", b), (150, "regression", first["attempt_id"]))
                self.assertEqual(fixture.alerts(), [("plain/r1", "opened")])

    def test_perf_freshness_uses_the_booked_due_window_and_measurement_time(self):
        with tempfile.TemporaryDirectory() as temporary:
            fixture = PerfFixture(temporary, {"plain/r1": perf_row("1")})
            scope = ("store", "r1", "boat")
            fixture.now = "2026-11-30T08:00:00Z"
            policies = {scope: {"initial_due": "2026-11-30T08:10:00Z", "stale_after": 600}}
            fixture.store.evaluate_freshness(fixture.catalog, policies)
            board = fixture.store.board_snapshot(fixture.catalog)
            self.assertEqual(board["alerts"], [])
            policies[scope]["initial_due"] = "2026-11-30T08:20:00Z"
            fixture.now = "2026-11-30T08:11:00Z"
            fixture.store.evaluate_freshness(fixture.catalog, policies)
            due = fixture.store.board_snapshot(fixture.catalog)
            self.assertEqual([(alert["rule"], alert["transition"]) for alert in due["alerts"]],
                             [("missing-initial", "opened")])
            fixture.store.acknowledge_page(board["generation"])
            self.assertGreater(due["generation"], fixture.store.board_snapshot()["rendered_generation"])

            attempt = fixture.claim("a" * 40)
            sample = fixture.document(attempt, "plain/r1", 100)
            sample["started_at"] = sample["measured_at"] = "2026-11-30T08:00:00Z"
            fixture.store.submit("store", json.dumps(sample).encode())
            with fixture.store.snapshot() as db:
                older = fixture.store.board_snapshot(fixture.catalog, db=db)
                fixture.store.evaluate_freshness(fixture.catalog, policies)
                self.assertEqual(fixture.store.board_snapshot(fixture.catalog, db=db), older)
            after = fixture.store.board_snapshot(fixture.catalog)
            self.assertEqual([(alert["rule"], alert["transition"]) for alert in after["alerts"]],
                             [("missing-initial", "opened"), ("missing-initial", "recovered"), ("stale", "opened")])
            fixture.store.acknowledge_page(after["generation"])
            fixture.store.evaluate_freshness(fixture.catalog, policies)
            rendered = fixture.store.board_snapshot(fixture.catalog)
            self.assertEqual((rendered["generation"], rendered["rendered_generation"]),
                             (after["generation"], after["generation"]))

    def test_perf_and_check_shards_refuse_each_others_events(self):
        from perf_board.catalog import Catalog

        with tempfile.TemporaryDirectory() as temporary:
            fixture = PerfFixture(temporary, {"plain/r1": perf_row("1")})
            document = json.loads(fixture.catalog.raw)
            shard = {"kind": "check", "hosts": ["boat"], "subjects": ["store/crash"]}
            document["suites"]["laws"] = {"owner": "store", "shards": {"nightly": shard}}
            for invalid in ({"hosts": ["boat"], "rows": {"plain/r1": perf_row("1")}},
                            {"hosts": ["boat"], "subjects": ["store/crash"]},
                            dict(shard, subjects=[]), dict(shard, subjects=["store/crash", "store/crash"]),
                            dict(shard, rows={"plain/r1": perf_row("1")})):
                with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                    Catalog({**document, "suites": {**document["suites"],
                            "laws": {"owner": "store", "shards": {"nightly": invalid}}}})
            fixture.catalog = Catalog(document)
            read = fixture.store.board_snapshot(fixture.catalog)
            self.assertEqual([(scope["suite"], scope["shard"]) for scope in read["scopes"]], [("store", "r1")])
            fixture.store.evaluate_freshness(fixture.catalog, {
                ("laws", "nightly", "boat"): {"initial_due": "2026-11-30T08:00:00Z", "stale_after": 600},
            })
            self.assertEqual(fixture.store.board_snapshot(fixture.catalog)["generation"], read["generation"])
            perf = fixture.claim("a" * 40)
            booking = fixture.store.register_ticket(fixture.catalog, str(uuid4()), "laws", "nightly",
                                                    "a" * 40, "boat", 1, "night")
            check = fixture.store.claim(fixture.catalog, "store", "laws", "nightly", "a" * 40,
                                         attempt_id=booking["attempt_id"])

            def status(ticket, subject):
                return dict(fixture.event(ticket, "check"), subject=subject, observed_at=fixture.now,
                            started_at=fixture.now, finished_at=fixture.now, checked=7, expected=7,
                            outcome="ok", first_error=None, evidence="runs/laws.json", complete=True)

            def submit(event):
                return fixture.store.submit("store", json.dumps(event).encode())

            with self.assertRaisesRegex(ValueError, "perf shard"):
                submit(status(perf, "store/crash"))
            with self.assertRaisesRegex(ValueError, "check shard"):
                submit(dict(fixture.event(check, "finish"), finished_at=fixture.now, disposition="ok",
                            sample_event_ids=[]))
            with self.assertRaisesRegex(ValueError, "subject"):
                submit(status(check, "store/unlisted"))
            finished = status(check, "store/crash")
            submit(finished)
            terminal = fixture.store.terminal(check["attempt_id"])
            self.assertEqual((terminal["state"], terminal["received_event_ids"]), ("finished", [finished["event_id"]]))
            with fixture.store.snapshot() as db:
                checks = fixture.store.check_status(db=db, job="laws")
                self.assertEqual([(entry["subject"], entry["checked"], entry["outcome"]) for entry in checks],
                                 [("store/crash", 7, "ok")])
                self.assertEqual([scope["suite"] for scope in fixture.store.board_snapshot(fixture.catalog, db=db)["scopes"]],
                                 ["store"])

    def test_perf_retention_keeps_display_anchors_and_seven_distinct_acquisitions(self):
        with tempfile.TemporaryDirectory() as temporary:
            fixture = PerfFixture(temporary, {"trend/r1": perf_row("1", trend=True), "held/r1": perf_row("2")})
            evidence = Path(temporary, "evidence")
            (evidence / "runs").mkdir(parents=True)
            commits = []
            for i in range(10):
                fixture.now = f"2026-10-{i + 1:02d}T08:04:00Z"
                commit = f"{i:040x}"
                attempt = fixture.claim(commit, ancestors=commits)
                commits.append(commit)
                sample, raw = fixture.sample(attempt, "trend/r1", 100 + i)
                (evidence / sample["evidence"]).write_text(str(100 + i))
                if i < 3:
                    value = (100, 150, 160)[i]
                    held, _ = fixture.sample(attempt, "held/r1", value)
                    (evidence / held["evidence"]).write_text(str(value))
                    if i == 1:
                        incident_path = evidence / held["evidence"]
                fixture.finish(attempt)
                if i == 0:
                    oldest = sample, raw

            fixture.now = "2026-11-16T08:04:00Z"
            diagnostic = fixture.store.claim(fixture.catalog, "store", "store", "r1", "c" * 40, diagnostic=True)
            sampled = fixture.document(diagnostic, "trend/r1", 135)
            fixture.store.submit("store", json.dumps(sampled).encode())
            diagnostic_path = evidence / sampled["evidence"]
            diagnostic_path.write_text("135")
            fixture.now = "2026-11-30T08:04:00Z"
            fixture.store.prune()
            old_sample, old_raw = oldest
            self.assertEqual(fixture.result("trend/r1", commits[0]), None)
            self.assertFalse((evidence / old_sample["evidence"]).exists())
            self.assertEqual(fixture.store.submit("store", old_raw)["missing_delivery"], [])
            with self.assertRaisesRegex(ValueError, "event ID"):
                fixture.store.submit("store", json.dumps(dict(old_sample, evidence="runs/changed")).encode())
            self.assertFalse(diagnostic_path.exists())
            with fixture.store.snapshot() as db:
                persisted = db.execute("SELECT value FROM observation WHERE attempt_id=?", (diagnostic["attempt_id"],))
                self.assertEqual([json.loads(row[0]) for row in persisted], [135])

            next_sha = "b" * 40
            next_attempt = fixture.claim(next_sha, ancestors=commits)
            fixture.sample(next_attempt, "trend/r1", 110)
            rows = fixture.store.board_snapshot()["scopes"][0]["rows"]
            kept = rows["held/r1"]["arms"]["hirsel"]["last_eligible"]
            instructions = kept["comparisons"]["instructions"]
            self.assertEqual((kept["sample"]["metrics"]["instructions"]["value"], instructions["anchor"]["value"]),
                             (160, 100))
            self.assertEqual((evidence / kept["sample"]["evidence"]).read_text(), "160")
            self.assertEqual(incident_path.read_text(), "150")
            self.assertEqual((evidence / instructions["anchor"]["evidence"]).read_text(), "100")
            window = rows["trend/r1"]["arms"]["hirsel"]["current"]["comparisons"]["instructions"]
            self.assertEqual((window["trend"], window["trend_count"]), (1, 7))


    def test_build_diagnostics_keep_execution_and_upload_separate_from_hits(self):
        from perf_board.build_diagnostics import action_groups, observe

        def event(cached, execution, upload, *, failed=False):
            report = {"details": {
                "command_kind": {"command": {"RemoteCommand": {
                    "action_digest": "test/1", "cache_hit": cached,
                    "details": {"platform": {"properties": []}},
                }}},
                "metadata": {"start_time": [100, 0], "execution_time_us": execution,
                             "input_materialization_duration_us": 200000, "queue_duration_us": 100000,
                             "wall_time_us": execution + upload + 300000},
            }}
            action = {"key": {"owner": {"TargetLabel": {
                "label": {"package": "root//", "name": "toolchain-package-store"},
            }}}, "name": {"category": "toolchain_packages", "identifier": "store"},
                      "commands": [report], "failed": failed}
            return {"Event": {"data": {"SpanEnd": {"data": {"ActionExecution": action}}}}}

        events = [event(True, 903689909, 432629715), event(False, 903689909, 432629715)]
        with tempfile.TemporaryDirectory() as temporary:
            log = Path(temporary) / "build.jsonl"
            log.write_text("".join(json.dumps(item) + "\n" for item in [*events, *events]))
            groups = action_groups(["root//:toolchain-package-store (release#fixture)"])
            packing = observe(log, groups)["packing"]["toolchain-package-store"]
        self.assertEqual((packing["wall"], packing["upload"], packing["cached"]), (903.689909, 432.629715, False))

    def test_build_diagnostics_classify_treats_cache_hits_as_satisfied_not_missing(self):
        from perf_board.build_diagnostics import action_groups, classify

        groups = action_groups(["root//:toolchain-package-store (release#fixture)"])
        all_cached = {
            stem: {target: {"cached": True, "failed": False} for target, _, _ in keys}
            for stem, keys in groups.items()
        }
        self.assertEqual(classify(all_cached, groups), {
            "executed": [], "cached": ["bundle", "driver", "packing"], "failed": [], "absent": [],
        })
        mixed_red = {
            "driver": all_cached["driver"],
            "packing": {"toolchain-package-store": {"cached": False, "failed": True}},
            "bundle": {},
        }
        self.assertEqual(classify(mixed_red, groups), {
            "executed": [], "cached": ["driver"], "failed": ["packing"], "absent": ["bundle"],
        })

    def test_sanitizer_failure_returns_report_and_log_without_cargo_outputs(self):
        from perf_board.catalog import Catalog
        from perf_board.check_jobs import Worker, main
        from perf_board.store import Store

        commit, suite = "c" * 40, "sanitizers-miri"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            store = Store(root)
            catalog = Catalog({"hosts": {"controller": {}}, "suites": {suite: {
                "owner": "verification", "shards": {
                    "main": {"kind": "check", "hosts": ["controller"], "subjects": ["main"]},
                },
            }}})
            booking = store.schedule(catalog, suite, "main", commit, "controller", 1, "1")
            ticket = store.claim(catalog, "verification", suite, "main", commit, attempt_id=booking["attempt_id"])
            work = root / "dispatch" / ticket["attempt_id"]
            work.mkdir(parents=True)
            request = work / "request.json"
            request.write_text(json.dumps({"ticket": ticket, "sha": commit}))
            evidence = work / "returned/perf-evidence"
            targets = []

            def cargo_failed(worker, argv):
                target = Path(argv[argv.index("--target-dir") + 1])
                targets.append(target)
                (target / "debug").mkdir(parents=True)
                (target / "debug/compiled").write_text("cargo output")
                Path(argv[argv.index("--json") + 1]).write_text('{"ok": false}')
                (worker.out / "run.log").write_text("sanitizer test failed\n")
                return 1

            with (patch.dict(os.environ, {"HIRSEL_PERF_EMIT": "", "HIRSEL_PERF_SUBMIT": ""}),
                  patch.object(sys, "argv", ["perf-check-worker", str(request)]),
                  patch.object(Worker, "command", cargo_failed)):
                self.assertEqual(main(), 1)
            target, = targets
            self.assertFalse(target.is_relative_to(evidence), "Cargo wrote into returned evidence")
            self.assertFalse(target.exists(), "the failed job left its scratch target behind")
            self.assertEqual(json.loads((evidence / "sanitizers.json").read_text()), {"ok": False})
            self.assertEqual((evidence / "run.log").read_text(), "sanitizer test failed\nfailed: exit 1\n")
            status, = store.check_status(job=suite)
            self.assertEqual(status["outcome"], "failed")

    def test_law_failure_reason_from_tests_jsonl_is_written_to_run_log_and_linked(self):
        from perf_board import wire
        from perf_board.catalog import Catalog
        from perf_board.check_jobs import Worker, laws
        from perf_board.store import Store

        commit = "c" * 40
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            store = Store(base)
            catalog = Catalog({"hosts": {"boat-law": {}}, "suites": {
                "laws": {"owner": "verification", "shards": {
                    "batch-1": {"kind": "check", "hosts": ["boat-law"], "subjects": ["package/store"]},
                }},
            }})
            ticket = store.schedule(catalog, "laws", "batch-1", commit, "boat-law", 1, "1")
            ticket = store.claim(catalog, "verification", "laws", "batch-1", commit, attempt_id=ticket["attempt_id"])
            w = Worker(dict(
                ticket=ticket, sha=commit, subject="package/store", expected_subjects=["package/store"],
                evidence_output=base / "out", evidence_dir=f"dispatch/{ticket['attempt_id']}/returned/perf-evidence",
                state=base, artifacts={"//:hirsel-toolchain": {"paths": [str(base)]}},
            ))

            def fake_cmd(*_args, **_kw):
                pkg_dir = w.out / "laws/store"
                pkg_dir.mkdir(parents=True, exist_ok=True)
                report = {
                    "summary": {"not_run": 0},
                    "reach": {"package": "store@1", "tripwires": {"reached": 0, "total": 0},
                              "definitions": [], "reached_outside": []},
                    "tests": [{
                        "definition": "store@1/tests/capacity_case",
                        "passed": False,
                        "timed_out": False,
                        "source": "executed",
                        "status": 101,
                        "failure": {"kind": "Capacity", "detail": "requested: 8, available: 0",
                                    "site": "@toolchain/std@1/codec.hirsel:366:26"},
                        "repro": "hirsel test core/programs/store --exact store@1/tests/capacity_case --laws",
                        "laws": [],
                    }],
                }
                (pkg_dir / "tests.jsonl").write_bytes(wire.canonical(report) + b"\n")
                return 1

            with patch.dict(os.environ, {"HIRSEL_PERF_EMIT": ""}), patch.object(w, "command", side_effect=fake_cmd):
                self.assertEqual(w.run(laws), 1)
            run_log = (w.out / "run.log").read_text()
            self.assertIn("Capacity: requested: 8, available: 0 at @toolchain/std@1/codec.hirsel:366:26", run_log)
            self.assertIn("repro: hirsel test core/programs/store --exact store@1/tests/capacity_case --laws", run_log)
            self.assertIn("laws/store/tests.jsonl", run_log)
            status, = store.check_status(job="laws")
            self.assertEqual(status["outcome"], "failed")
            self.assertIn("Capacity: requested: 8, available: 0", status["first_error"])
            self.assertTrue(status["evidence"].endswith("/laws/store/tests.jsonl"))


class PerfBoardRankingTest(unittest.TestCase):
    def test_rank_only_fresh_same_acquisition_arms(self):
        from dataclasses import replace
        from perf_board.page import Measurement, Row, Timing, markdown

        after = "2026-11-30T08:00:00Z"
        hirsel = Measurement(100, "a" * 40, after, "run", "cohort", "vm-a", "1" * 64, "run/h.json", {})
        rust = replace(hirsel, evidence="run/r.json")
        row = Row("suite", "row", "cost", "boat", "cost", "cost", ("hirsel", "rust"),
                  ("hirsel", "rust"), {}, Timing(7200, after))
        cases = [
            ("zero-rate", "rate", 0, rust, None),
            ("below", "cost", 124_999, replace(rust, value=100_000), None),
            ("tied-rate", "rate", 80, rust, None),
            ("two", "cost", 200, rust, None),
            ("tied-cost", "cost", 125, rust, None),
            ("lead", "cost", 80, rust, None),
            ("zero-cost", "cost", 125, replace(rust, value=0), None),
            ("zero-numerator", "cost", 0, rust, None),
            ("other-cohort", "cost", 500, replace(rust, cohort="other"), None),
            ("other-contract", "cost", 500, replace(rust, contract="2" * 64), None),
            ("other-host", "cost", 500, replace(rust, host_id="vm-b"), None),
            ("other-attempt", "cost", 500, replace(rust, attempt_id="other"), None),
            ("old-peer", "cost", 500, replace(rust, measured_at="2026-11-30T06:59:59Z"), None),
            ("other-engine", "cost", 300, replace(rust, value=200), replace(rust, value=100)),
        ]
        rows = []
        for name, direction, value, peer, other in cases:
            arms = {"hirsel": replace(hirsel, value=value), "rust": peer}
            if other is not None:
                arms["extra"] = other
            rows.append(replace(row, name=name, direction=direction, arms=arms, engines=tuple(arms)))
        arms = {"hirsel": replace(hirsel, value=80), "rust": rust,
                "goose": replace(rust, value=120), "spacetimedb": replace(rust, value=160)}
        rows.append(replace(row, name="named-peers", direction="rate", arms=arms, engines=tuple(arms)))
        page = markdown(rows, {}, [], "2026-11-30T09:00:00Z", directory=".", evidence_root="evidence")
        rows = [line.split(" | ") for line in page.splitlines() if line.startswith("| suite / ")]
        self.assertEqual([(line[0][len("| suite / "):], line[7]) for line in rows], [
            ("other-engine", "3.000× extra"),
            ("named-peers", "2.000× SpacetimeDB"),
            ("two", "2.000× Rust"),
            ("tied-cost", "1.250× Rust"),
            ("tied-rate", "1.250× Rust"),
            ("below", "&lt;1.250× Rust"),
            ("lead", "0.800× Rust"),
            ("zero-numerator", "0.000× Rust"),
            ("old-peer", "—"),
            ("other-attempt", "—"),
            ("other-cohort", "—"),
            ("other-contract", "—"),
            ("other-host", "—"),
            ("zero-cost", "—"),
            ("zero-rate", "—"),
        ])
        self.assertEqual([line[8].split("<br>")[1] if "<br>" in line[8] else "" for line in rows], [
            "**≥2×**", "**≥2×**", "**≥2×**", "**≥1.25×**", "**≥1.25×**", "", "", "", "stale peer",
            "unmatched peer", "unmatched peer", "unmatched peer", "unmatched peer",
            "zero denominator", "zero denominator",
        ])
        self.assertTrue(rows[-2][3].startswith("[0](evidence/run/r.json "))
        self.assertTrue(rows[-1][2].startswith("[0](evidence/run/h.json "))



    def test_frozen_delta_and_signed_trend_survive_render_and_rebaseline(self):
        from perf_board.catalog import Catalog
        from perf_board.page import Timing
        from perf_board.render import publish
        from perf_board_fixture import Feed, INSTRUCTIONS, suite

        row = {
            "contract": "1" * 64, "rounds": 1, "engines": {"hirsel": {"toolchain": None}},
            "metrics": {
                "instructions": dict(INSTRUCTIONS, gate={"percent": 2}),
                "tps": dict(INSTRUCTIONS, unit="transactions/s", direction="rate", trend=True),
            },
        }
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            feed = Feed(base / "state", {"s4": suite({"ack": row})})
            path = base / "board.md"
            timings = {("s4", "main", "boat"): Timing.for_cadence("nightly", initial_due=feed.now)}

            def publish_page():
                publish(feed.store, feed.catalog, path, timing=timings, evidence_root=base / "evidence")
                return path.read_text()

            commits = []
            for index in range(7):
                feed.now = f"2026-11-30T08:{index:02d}:00Z"
                commit = f"{index + 1:x}" * 40
                ticket = feed.ticket("s4", commit, index + 1, commits)
                sample = feed.sample(ticket, "ack", "hirsel", feed.now,
                                     instructions=100 if index == 0 else 103, tps=100 - 2 * index)
                feed.finish(ticket, [sample])
                feed.submit(sample)
                commits.append(commit)
                if index == 5:
                    self.assertIn("trend 6/7", publish_page())

            shown = publish_page()
            self.assertIn("+3.00%<br>Previous [100]", shown)
            self.assertIn("trend 7/7 (worse)", shown)

            feed.now = "2026-11-30T08:07:00Z"
            ticket = feed.ticket("s4", "8" * 40, 8, commits)
            sample = feed.sample(ticket, "ack", "hirsel", feed.now, instructions=101)
            feed.finish(ticket, [sample])
            partial = [line for line in publish_page().splitlines() if line.startswith("| s4 / ack |")]
            self.assertIn("88888888 · vm-a · 2026-11-30 08:07:00Z", partial[0])
            self.assertIn("77777777 · vm-a · 2026-11-30 08:06:00Z", partial[1])
            self.assertIn("trend 7/7 (worse)", partial[1])

            rebaselined = dict(row, contract="2" * 64)
            feed.catalog = Catalog({"hosts": {"boat": {}}, "suites": {"s4": suite({"ack": rebaselined})}})
            feed.now = "2026-11-30T08:10:00Z"
            feed.store.reanchor("s4", "main", "boat", 9)
            ticket = feed.ticket("s4", "9" * 40, 9)
            sample = feed.sample(ticket, "ack", "hirsel", feed.now, instructions=150, tps=110)
            feed.finish(ticket, [sample])
            reset = publish_page()
            self.assertIn("trend 1/7", reset)

            # Rebooking the shard on a renamed host class retires the old class's scope; the page
            # follows the installed catalog instead of failing on the retired class's timing.
            moved = suite({"ack": rebaselined})
            moved["shards"]["main"]["hosts"] = ["boat-b"]
            feed.catalog = Catalog({"hosts": {"boat-b": {}}, "suites": {"s4": moved}})
            timings.clear()
            timings[("s4", "main", "boat-b")] = Timing.for_cadence("nightly", initial_due=feed.now)
            self.assertNotIn("99999999", publish_page())
            self.assertNotIn("Previous [100]", reset)
            self.assertIn("epoch 1", reset)
            self.assertIn("99999999 · vm-a · 2026-11-30 08:10:00Z", reset)


if __name__ == "__main__":
    unittest.main()
