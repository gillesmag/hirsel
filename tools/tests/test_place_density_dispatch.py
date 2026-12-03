"""Exercise the local Place density worker with a recorded measurement."""

import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from perf_board.check_jobs import TOOLCHAIN, Worker, main
from perf_board.remaining_jobs import density_rows, place_density
from perf_board_fixture import Feed, suite


class PlaceDensityDispatchTest(unittest.TestCase):
    def test_controller_request_uses_baseline_cpus_and_publishes_the_sample(self):
        rows = density_rows()
        booked = suite(rows)
        host = "controller"
        booked["shards"]["main"]["hosts"] = [host]
        commit = "a" * 40
        measurement = json.loads(place_density.BASELINE.read_text()) | {"source_commit": commit}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            feed = Feed(root / "state", {"place-density": booked})
            (feed.store.base / "catalog.json").write_bytes(feed.catalog.raw)
            ticket = feed.ticket("place-density", commit, 1, host=host)
            kit = root / "toolchain"
            kit.mkdir()
            path = root / "request.json"
            out = root / "evidence"
            path.write_text(json.dumps({
                "sha": commit, "ticket": ticket, "host": host, "reservation": {},
                "rows": rows, "artifacts": {TOOLCHAIN: {"path": str(kit)}},
                "state": str(feed.store.base), "evidence_output": str(out), "evidence_dir": "density",
            }))

            def measure(command, *, affinity):
                self.assertIsNone(affinity)
                self.assertEqual(command[command.index("--cpus") + 1], "16,17,18,19")
                self.assertEqual(command[command.index("--hirsel") + 1], kit / "hirsel")
                self.assertEqual(command[-1], out / "place-density.json")
                command[-1].write_text(json.dumps(measurement))
                return 0

            with (patch.object(Worker, "command", side_effect=measure),
                  patch.object(sys, "argv", ["perf-check-worker", str(path)]),
                  patch.dict(os.environ, {"HIRSEL_PERF_SUBMIT": "", "HIRSEL_PERF_EMIT": ""})):
                self.assertEqual(main(), 0)
            terminal = feed.store.terminal(ticket["attempt_id"])
            self.assertEqual(terminal["disposition"], "ok")
            events = [json.loads(file.read_text()) for file in (out / "events").glob("*.json")]
            sample, = [event for event in events if event["kind"] == "sample"]
            self.assertEqual(sample["host"]["class"], host)
            self.assertEqual(sample["host"]["cpus"], {"measure": [16, 17, 18, 19]})
            self.assertEqual(sample["metrics"]["pss_kib"]["value"], measurement["metrics"]["pss_kib"])


if __name__ == "__main__":
    unittest.main()
