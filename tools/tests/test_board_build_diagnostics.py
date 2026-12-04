"""Check build diagnostics against warm, failed and missing action receipts."""
import json
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class BuildDiagnosticsTest(unittest.TestCase):
    def test_build_diagnostics_handles_re_cache_hits_distinct_from_failures(self):
        sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tools/toolchain-dist"),
                        str(ROOT / "bench/awfy"), str(ROOT / "core/tools")]
        from perf_board.remaining_jobs import build_diagnostics, build_rows

        def action_event(target, category, phase, *, cached, failed=False):
            report = {"details": {
                "command_kind": {"command": {"RemoteCommand": {
                    "action_digest": f"{target}/1", "cache_hit": cached,
                    "details": {"platform": {"properties": []}},
                }}},
                "metadata": {"start_time": [1_700_000_000, 0], "execution_time_us": 2_000_000,
                             "input_materialization_duration_us": 100_000, "queue_duration_us": 50_000,
                             "wall_time_us": 2_650_000},
            }}
            action = {"key": {"owner": {"TargetLabel": {"label": {"package": "root//", "name": target}}}},
                      "name": {"category": category, "identifier": phase},
                      "commands": [report], "failed": failed}
            return {"Event": {"data": {"SpanEnd": {"data": {"ActionExecution": action}}}}}

        rows = build_rows()

        class StubWorker:
            def __init__(self, out, log):
                self.out = out
                self.started = "2026-12-02T22:00:00Z"
                self.evidence = "dispatch/test/returned/perf-evidence"
                self.ticket = {"commit": "a" * 40, "cohort": "cohort-1"}
                self.request = {"build_event_log": str(log), "rows": rows, "host": {"class": "ctrl"}}
                self.sent = []

            def send(self, kind, **fields):
                self.sent.append((kind, fields))

        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "execution-platforms.json").write_text(json.dumps({
                f"root//:toolchain-package-{name} (release#fixture)": "pool-fixture"
                for name in ("runner", "store")
            }))
            driver = action_event("hirsel-core-driver", "rustc", "rlib [pic]", cached=True)
            bundle = action_event("hirsel-toolchain", "toolchain_bundle", "", cached=True)
            runner = action_event("toolchain-package-runner", "toolchain_packages", "runner", cached=True)
            store = action_event("toolchain-package-store", "toolchain_packages", "store", cached=True)

            # A complete set of warm receipts emits all six rows.
            warm = root / "warm.jsonl"
            warm.write_text("".join(json.dumps(item) + "\n" for item in (driver, runner, store, bundle)))
            w_warm = StubWorker(root / "out-warm", warm)
            w_warm.out.mkdir()
            res_warm = build_diagnostics(w_warm)
            self.assertEqual((res_warm.outcome, res_warm.checked, res_warm.expected, res_warm.complete),
                             ("ok", 6, 6, True))
            self.assertIn("satisfied from cache", res_warm.reason)
            self.assertEqual(len(w_warm.sent), 6)
            values = {fields["row"]: fields["metrics"]["build_seconds"]["value"] for _, fields in w_warm.sent}
            self.assertEqual((values["packing/execute"], values["packing/upload"]), (4, 1))

            red = root / "red.jsonl"
            refused = action_event("toolchain-package-runner", "toolchain_packages", "runner",
                                   cached=False, failed=True)
            red.write_text("".join(json.dumps(item) + "\n" for item in (
                driver, refused, store, bundle,
            )))
            w_red = StubWorker(root / "out-red", red)
            w_red.out.mkdir()
            res_red = build_diagnostics(w_red)
            self.assertEqual((res_red.outcome, res_red.checked, res_red.complete), ("failed", 4, False))
            self.assertIn("failed build actions: packing", res_red.reason)

            missing = root / "missing.jsonl"
            for label, events in (("bundle", (driver, runner, store)), ("packing", (driver, runner, bundle))):
                with self.subTest(missing=label):
                    missing.write_text("".join(json.dumps(item) + "\n" for item in events))
                    w_miss = StubWorker(root / f"out-miss-{label}", missing)
                    w_miss.out.mkdir()
                    res_miss = build_diagnostics(w_miss)
                    self.assertEqual((res_miss.outcome, res_miss.checked, res_miss.complete), ("partial", 4, False))
                    self.assertIn(f"missing build actions: {label}", res_miss.reason)


if __name__ == "__main__":
    unittest.main()
