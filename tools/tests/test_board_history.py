"""The board history should ignore flat counters and short wall-time series."""
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "board-history.py"
# Cut from the board's 2026-11-29T02:29Z toolchain build log: the header, an unrelated
# write action and the toolchain_packages action, verbatim.
TOOLCHAIN_EVENTS = Path(__file__).resolve().parent / "fixtures/board-toolchain-events.json-lines"


def board_history():
    spec = importlib.util.spec_from_file_location("board_history", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class BoardHistoryTest(unittest.TestCase):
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

            def history(command, *args):
                return subprocess.check_output([sys.executable, SCRIPT, command, "--base", base, *args],
                                               text=True)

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
