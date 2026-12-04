"""Exercise the local Place density worker with a recorded measurement."""

from contextlib import nullcontext
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from perf_board.check_jobs import TOOLCHAIN, Worker, main
from perf_board.deployment import check_plan
from perf_board_guest import run
from perf_board.remaining_jobs import density_rows, place_density
from perf_board_fixture import Feed, suite


class PlaceDensityDispatchTest(unittest.TestCase):
    def test_guest_binding_reaches_the_density_worker_and_sample(self):
        rows = density_rows()
        booked = suite(rows)
        host = "controller"
        booked["shards"]["main"]["hosts"] = [host]
        commit = "a" * 40
        measurement = json.loads(place_density.BASELINE.read_text()) | {"source_commit": commit}
        cpus = measurement["cpus"]
        cpu = {"model_name": measurement["cpu_model"], "family": 25, "model": 33}
        reservation = {"cpu": cpu, "cpus": {"measure": cpus}, "core_kind": "zen3"}
        calibration = {"cpu_model": measurement["cpu_model"], "cpu": cpu, "core_kind": "zen3",
                       "kernel": "test", "cpus": reservation["cpus"], "reserved_cpus": cpus,
                       "governors": {}, "visible_smt_siblings": []}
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
                "sha": commit, "ticket": ticket, "host": host, "reservation": reservation,
                "suite": "place-density", "pool": "controller",
                "command": ["tools/perf-check-worker"], "seconds": 3600,
                "rows": rows, "artifacts": {TOOLCHAIN: {"path": str(kit)}},
                "state": str(feed.store.base), "evidence_output": str(out), "evidence_dir": "density",
            }))

            def measure(command, *, affinity):
                self.assertIsNone(affinity)
                self.assertEqual(command[command.index("--cpus") + 1], "16,17,18,19")
                self.assertEqual(command[command.index("--hirsel") + 1], kit / "hirsel")
                self.assertEqual(command[command.index("--source-commit") + 1], commit)
                self.assertEqual(command[-1], out / "place-density.json")
                command[-1].write_text(json.dumps(measurement))
                return 0

            def calibrate(booking):
                self.assertEqual(booking, reservation)
                return calibration

            def execute(program, args):
                self.assertEqual(program, "timeout")
                self.assertEqual(args[-2:], ["tools/perf-check-worker", str(path)])
                return main()

            with (patch.object(Worker, "command", side_effect=measure),
                  patch("timing_shield.local_host", return_value=True),
                  patch("timing_shield.hold", return_value=nullcontext()) as shield,
                  patch("perf_board_guest.calibrate", side_effect=calibrate),
                  patch("perf_board_guest.os.sched_getaffinity", return_value=set(cpus)),
                  patch("perf_board_guest.os.sched_setaffinity") as bind,
                  patch("perf_board_guest.os.execvp", side_effect=execute),
                  patch.object(sys, "argv", ["perf-check-worker", str(path)]),
                  patch.dict(os.environ, {"HIRSEL_PERF_SUBMIT": "", "HIRSEL_PERF_EMIT": ""})):
                run(path)
                bind.assert_called_once_with(0, cpus)
                self.assertFalse(shield.call_args.kwargs["blocking"])
            terminal = feed.store.terminal(ticket["attempt_id"])
            self.assertEqual(terminal["disposition"], "ok")
            events = [json.loads(file.read_text()) for file in (out / "events").glob("*.json")]
            sample, = [event for event in events if event["kind"] == "sample"]
            self.assertEqual(sample["host"]["class"], host)
            self.assertEqual(sample["host"]["cpus"], {"measure": [16, 17, 18, 19]})
            self.assertEqual(sample["metrics"]["pss_kib"]["value"], measurement["metrics"]["pss_kib"])

    def test_deployment_requires_the_baseline_booking_and_stages_remote_inputs(self):
        suite_name = "place-density"
        rows = density_rows()
        baseline = json.loads(place_density.BASELINE.read_text())
        controller = {"host": "controller", "resource": "controller"}
        kiln = {"host": "kiln-density", "resource": "kiln-fixture", "reservation": {
            "hostname": "kiln-fixture", "slice": "hirsel_perf.slice",
            "cpu": {"model_name": baseline["cpu_model"]}, "cpus": {"measure": baseline["cpus"]}}}
        settings = {"checks": {}, "placements": {"controller": controller, "density-kiln": kiln}}
        manifest = {"jobs": {suite_name: {"placement": "controller", "cadence": "nightly",
                                         "seconds": 3600, "targets": [TOOLCHAIN],
                                         "worker": "tools/perf-check-worker"}},
                    "catalog": {"suites": {suite_name: suite(rows)}}}
        self.assertIsNone(next(check_plan(settings, manifest))[-1])
        settings["checks"][suite_name] = {"placement": "density-kiln"}
        job = next(check_plan(settings, manifest))[-1]
        self.assertEqual(job["reservation"], kiln["reservation"])
        self.assertEqual(job["command"], ["source/tools/perf-check-worker"])
        self.assertEqual(job["kit"][-1], {"target": TOOLCHAIN, "destination": "toolchain"})
        kiln["reservation"]["cpu"] = {"model_name": "AMD EPYC"}
        with self.assertRaisesRegex(ValueError, "baseline CPU model and affinity"):
            list(check_plan(settings, manifest))


if __name__ == "__main__":
    unittest.main()
