from copy import deepcopy
from datetime import datetime, timedelta, timezone
import json
import runpy
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from uuid import uuid4
from unittest.mock import patch

import comparison_units
import receipt
import weekly_jobs
from bench.units.contract import VERSION

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from perf_board import wire
from perf_board.catalog import Catalog
from perf_board.remaining_jobs import weekly_changes
from perf_board.store import Store


class WeeklyBoard(unittest.TestCase):
    def test_weekly_change_point_uses_distinct_compatible_acquisitions(self):
        host = {"class": "weekly-host", "id": "host-1", "cpu_model": "fixture", "core_kind": "P",
                "cpus": {"measurement": [16]}, "kernel": "fixture", "environment": "e" * 64}
        catalog = Catalog({"hosts": {"weekly-host": host}, "suites": {
            "weekly-http": {"owner": "verification", "shards": {"main": {
                "kind": "perf", "hosts": ["weekly-host"], "rows": {"knee": {
                    "contract": "b" * 64, "engines": {"hirsel": {"harness": None}}, "rounds": 1,
                    "metrics": {"value": {"unit": "requests/s", "direction": "rate",
                                          "aggregation": "single", "integer": True, "zero": False}},
                }},
            }}},
        }})
        fixture = [
            (10, "fixture-0", "c"), (10, "fixture-1", "c"), (10, "fixture-2", "c"),
            (10, "fixture-3", "c"), (10, "fixture-4", "c"), (14, "fixture-5", "c"),
            (99, "unmatched", "d"), (15, "fixture-6", "c"), (16, "fixture-7", "c"),
        ]
        with tempfile.TemporaryDirectory() as directory:
            store = Store(directory)
            for generation, (value, cohort, pin) in enumerate(fixture, 1):
                sha = f"{generation:040x}"
                timestamp = f"2026-10-{generation:02d}T00:00:00Z"
                attempt = str(uuid4())
                store.register_ticket(catalog, attempt, "weekly-http", "main", sha, "weekly-host", generation,
                                      f"week-{generation}", cohort=cohort,
                                      ancestors=[f"{index:040x}" for index in range(1, generation)])
                store.claim(catalog, "verification", "weekly-http", "main", sha, attempt_id=attempt)
                common = dict(schema=wire.SCHEMA, attempt_id=attempt, commit=sha, suite="weekly-http",
                              shard="main", catalog_revision=catalog.revision)
                probe = dict(common, kind="sample", event_id=str(uuid4()), row="knee", engine="hirsel",
                             contract="b" * 64, cohort=cohort, host=host, pins={"harness": pin * 64},
                             started_at=timestamp, measured_at=timestamp, rounds=1, failures=0,
                             status="ok", evidence="weekly/knee.json",
                             metrics={"value": {"unit": "requests/s", "value": value}})
                payload = wire.canonical(probe)
                store.submit("verification", payload)
                store.submit("verification", payload)
                store.submit("verification", wire.canonical(dict(
                    common, kind="finish", event_id=str(uuid4()), finished_at=timestamp,
                    disposition="ok", sample_event_ids=[probe["event_id"]])))
            with store.snapshot() as db:
                self.assertEqual(weekly_changes(db, attempt), [
                    dict(row="knee", engine="hirsel", metric="value", direction=1, before=10, after=15),
                ])

    def test_weekly_entries_queue_exact_sources_and_recurring_registration_excludes_all_five(self):
        from perf_board.check_jobs import WEEKLY_SUITES
        from perf_board.deployment import check_plan
        from perf_board.live import timings
        from perf_producer import metric, row
        from perf_schedule import Schedule

        tools = Path(__file__).resolve().parents[2] / "tools"
        runtime = runpy.run_path(str(tools / "perf-schedule"))
        main = runtime["main"]
        now = datetime(2026, 11, 28, 22, tzinfo=timezone.utc).timestamp()
        sha = "a" * 40
        requested = []

        def git(command, **_kwargs):
            requested.append(command)
            return subprocess.CompletedProcess(command, 0, stdout=f"{sha}\n")

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            catalog = root / "catalog.json"
            rows = {"fixture": row(("hirsel",), {"value": metric("ns")}, "fixture")}
            suites = {name: {"owner": "verification", "shards": {
                "main": {"kind": "perf", "hosts": ["controller"], "rows": rows},
            }} for name in WEEKLY_SUITES}
            catalog.write_bytes(wire.canonical({"hosts": {"controller": {}}, "suites": suites}))
            config = root / "deployment.json"
            config.write_text(json.dumps({"checks": {},
                                          "placements": {"controller": {"host": "controller"}},
                                          "peers": str(root / "peers")}))
            registrations = root / "registrations.json"
            registrations.write_text(json.dumps([{"suite": name} for name in WEEKLY_SUITES]))
            receiver = runtime["Receiver"](root, catalog)
            self.assertEqual(runtime["registrations"](registrations, receiver.catalog), [])
            enabled = {"checks": {name: {"enabled": True} for name in WEEKLY_SUITES}}
            manifest = {"catalog": receiver.catalog.document, "jobs": dict.fromkeys(WEEKLY_SUITES, {})}
            self.assertTrue(all(job is None for *_, job in check_plan(enabled, manifest)))
            registrations.write_text("[]")
            windows = dict(timings(root, receiver.catalog, {"activated_at": now}, now))
            self.assertEqual(len(windows), len(WEEKLY_SUITES))
            self.assertTrue(all(window.on_demand and window.next_due is None for window in windows.values()))
            knobs = root / "knees.json"
            reference = {
                f"{engine}/{route}": {"tails": {"50": {"Rate": 1000, "Seconds": 31},
                                               "90": {"Rate": 1800, "Seconds": 32}}}
                for engine in ("hirsel", "axum", "go") for route in ("plaintext", "json", "store")
            }
            knobs.write_text(json.dumps(reference))
            entry = [str(tools / "perf-schedule"), "--root", str(root), "--catalog", str(catalog)]
            with (patch.dict(main.__globals__, {"control": git}), patch("time.time", return_value=now)):
                with patch.object(sys, "argv", [*entry, "weekly-manual", "weekly-units", sha,
                                                "--deployment", str(config)]):
                    main()
                with patch.object(sys, "argv", [*entry, "weekly-release", "weekly-http", "v1.2.3",
                                                "--deployment", str(config), "--http-replay", str(knobs)]):
                    main()
            self.assertIn(f"{sha}^{{commit}}", requested[0])
            self.assertIn("refs/tags/v1.2.3^{commit}", requested[2])
            schedule = Schedule(root)
            try:
                units, http = list(schedule.db.execute("SELECT * FROM dispatch_selection ORDER BY number"))
                self.assertEqual((units["suite"], http["suite"], http["sha"]), ("weekly-units", "weekly-http", sha))
                arguments = json.loads(http["payload"])["arguments"]
                self.assertEqual(arguments["release_tag"], "v1.2.3")
                self.assertEqual(arguments["http_replay"], reference)
            finally:
                schedule.close()

    def test_http_replays_reference_offers_after_a_slower_candidate_knee(self):
        sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "http"))
        from services import ServiceSet

        service = object.__new__(ServiceSet)
        calls = []

        def trial(engine, route, rate, seconds, label):
            calls.append((label, rate, seconds))
            offered = rate * seconds
            on_time = offered if rate <= 2000 else offered - offered // 4
            return dict(Rate=rate, Seconds=seconds, Offered=offered, Completed=offered,
                        Dropped=0, Failed=0, OnTime=on_time, P99NS=100)

        replay = {"50": {"Rate": 1200, "Seconds": 31}, "90": {"Rate": 2160, "Seconds": 32}}
        with patch.object(service, "trial", side_effect=trial):
            measured = service.sweep("hirsel", "store", 1000, 8000, 8, 30, replay)
        self.assertEqual(measured["knee"]["Rate"], 2000)
        self.assertEqual(calls[-2:], [("hirsel-store-50pct", 1200, 31), ("hirsel-store-90pct", 2160, 32)])
        self.assertTrue(measured["tails"][90]["Censored"])

    def test_weekly_deadline_is_the_existing_window_cutoff(self):
        start = datetime(2026, 11, 28, 22, tzinfo=timezone.utc)
        end = datetime(2026, 11, 29, 2, 45, tzinfo=timezone.utc)
        self.assertEqual(weekly_jobs.cutoff(start), end)
        self.assertEqual(weekly_jobs.cutoff(end - timedelta(seconds=1)), end)
        for now in (start - timedelta(seconds=1), end):
            with self.assertRaisesRegex(ValueError, "weekly measurement window"):
                weekly_jobs.cutoff(now)

    def test_weekly_export_requires_distinct_admitted_repeats(self):
        fixture = Path(__file__).with_name("fixtures") / "fair"
        archive = receipt.read(fixture / "fair.json")
        source, = archive["rows"]
        key = "Regimes", source["row"]
        coverage = [{"goal": goal, "row": row, "status": "ok" if (goal, row) == key else "rejected",
                     "issues": {"export": "no evidence"}, "commit": archive["commit"]}
                    for goal, row in comparison_units.expected(weekly=True)]
        config = archive["config"] | {
            "mode": "weekly", "families": ["a1", "regimes"], "repeats": 3,
            "regimes": ["fanin", "pipeline", "checkbox"], "measurement_memory_limit_bytes": 2 << 30,
        }
        original = receipt.read(next(fixture.glob("regime-samples/*/pair.json")))
        row = deepcopy(source)
        for sample in row["samples"].values():
            sample["arms"] = []
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            for repeat in range(3):
                pair = deepcopy(original)
                pair["hold"]["load_start"] = 8
                for field in ("started", "finished"):
                    instant = datetime.fromisoformat(pair["hold"][field]) + timedelta(seconds=4 * repeat)
                    pair["hold"][field] = instant.isoformat()
                for arm, sample in pair["samples"].items():
                    raw = fixture / sample["path"] / "stdout"
                    sample["path"] = f"repeat-{repeat}/{arm}"
                    out = root / sample["path"]
                    out.mkdir(parents=True)
                    (out / "stdout").write_bytes(raw.read_bytes())
                    row["samples"][arm]["arms"].append(sample)
                receipt.write(root / f"repeat-{repeat}/pair.json", pair)
            rows = [row if (item["goal"], item["row"]) == key else item for item in coverage]
            export = archive | {"version": VERSION, "config": config, "expected_rows": coverage, "rows": rows}
            path = root / "fair.json"
            receipt.write(path, export)
            rows = comparison_units.import_rows(path, archive["commit"], weekly=True)
            self.assertEqual(len(rows), 34)
            seen = next(row for row in rows if row["row"] == "checkbox/native/w1")
            self.assertEqual(seen["status"], "ok")
            row["samples"]["hirsel"]["arms"][1] = row["samples"]["hirsel"]["arms"][0]
            receipt.write(path, export)
            rows = comparison_units.import_rows(path, archive["commit"], weekly=True)
            seen = next(row for row in rows if row["row"] == "checkbox/native/w1")
            self.assertEqual(seen["issues"]["export"], "hirsel regime repeat reuses a hold")

    def test_compare_paired_aa_is_trend_only_and_requires_all_pairs(self):
        key = "awfy/Bounce"
        row = {
            "key": key, "suite": "awfy", "mode": "release", "flags": ["--release"],
            "argv": ["./hirsel-harness", "Bounce"], "affinity": [16],
            "marker": "verified\n", "stdout": "verified\n",
            **{field: "a" * 64 for field in receipt.CANDIDATE_HASHES},
            **receipt.data_fixture({"inputs": "b" * 64}),
            "sample": {"status": "ok", "verified": True, "instructions": 100, "cycles": 100,
                       "pmu_times_ns": {event: [[1000, 1000]] for event in ("instructions:u", "cycles:u")}},
        }
        pair = {"order": ["base", "candidate"], "base": row, "candidate": row}
        baseline = {"rows": {key: [pair] * 7}, "comparison": "A/A", "failures": {},
                    "cpu": 16, "pairs": 7, "lock": "/run/user/1000/hirsel-board.lock"}
        candidate = deepcopy(baseline)
        candidate["rows"][key][0]["base"]["sample"]["instructions"] = 300
        with tempfile.TemporaryDirectory() as scratch:
            before, after = (Path(scratch) / name for name in ("before.json", "after.json"))
            receipt.write(before, baseline)
            command = [sys.executable, Path(receipt.__file__), "compare", before, after, "--aa"]
            receipt.write(after, candidate)
            result = subprocess.run(command, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("100.0 -> 300.0 (+200.000%)", result.stdout)
            candidate["rows"][key].pop()
            receipt.write(after, candidate)
            result = subprocess.run(command, capture_output=True, text=True)
            self.assertEqual(result.returncode, 2)
            self.assertIn("incomplete A/A pairs", result.stderr)
