"""The board history should ignore flat counters and short wall-time series."""
import importlib.util
from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
from uuid import uuid4

SCRIPT = Path(__file__).resolve().parents[1] / "board-history.py"
sys.path.insert(0, str(SCRIPT.parent))
PYTHON = sys.executable or "python3"
# Cut from the board's 2026-11-29T02:29Z toolchain build log: the header, an unrelated
# write action and the toolchain_packages action, verbatim.
TOOLCHAIN_EVENTS = Path(__file__).resolve().parent / "fixtures/board-toolchain-events.json-lines"


def board_history():
    spec = importlib.util.spec_from_file_location("board_history", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class BoardHistoryTest(unittest.TestCase):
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
                    "hosts": ["boat"], "rows": {"store/r1/dev": {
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
            cli = [PYTHON, SCRIPT.with_name("perf-board"), "--state", base, "--owner", "store"]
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
            store.fence(late_id, "worker lost")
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

    def test_flat_series_and_seven_sample_wall_time_trend(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)

            def record(day, seconds):
                run = base / "runs" / f"202611{day:02d}T031500Z-fixture" / "board"
                run.mkdir(parents=True)
                data = {"complete": True, "exit_status": 0, "rows": [
                    {"goal": "LangArena", "row": name, "metrics": ["instructions", "seconds"],
                     "samples": {"hirsel": {"status": "ok", "instructions": 1000, "seconds": duration}}}
                    for name, duration in (("flat", 2), ("trend", seconds))
                ]}
                (run / "board.json").write_text(json.dumps(data))
                return run.parent

            module = board_history()

            def history(command, *args):
                output = StringIO()
                with patch.object(Path, "home", return_value=base), patch.object(
                    sys, "argv", [str(SCRIPT), command, "--base", str(base), *map(str, args)]
                ), redirect_stdout(output):
                    self.assertEqual(module.main(), 0)
                return output.getvalue()

            for day in range(19, 25):
                record(day, day - 18)
            history("append")
            self.assertEqual(history("detect"), "")
            last = record(25, 7)
            history("append", last)
            history("append", last)
            changes = [json.loads(line) for line in history("detect").splitlines()]
            self.assertEqual([(c["row"], c["kind"], c["before"], c["after"]) for c in changes],
                             [("trend", "trend", 1, 7)])

    def test_packing_duration_from_a_recorded_toolchain_event_log(self):
        history = board_history()
        rows = {row: seconds for _, row, _, _, _, seconds, _ in history.build_samples(TOOLCHAIN_EVENTS)}
        # 5041 measured packing at 903.689 s; upload is wall 1336.539317 s less execution
        # 903.689909 s, input materialization 0.213833 s and queue 0.005860 s.
        self.assertEqual(rows, {"packing execute": 903.689909, "packing upload": 432.629715})
        # 5045 then saw 1448 s; the history detector's step test must flag it.
        self.assertTrue(history.step(history.BUILD_METRIC, rows["packing execute"], 1448))


if __name__ == "__main__":
    unittest.main()
