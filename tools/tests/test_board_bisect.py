"""Check the lifetime of historical build files and Boat receipts."""
import argparse
from decimal import Decimal
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "bench/awfy"), str(ROOT / "core/tools")]

import board_bisect


class BoardBisectTest(unittest.TestCase):
    def test_removes_each_build_and_retains_only_valid_boat_receipts(self):
        base, midpoint, tip = ("a" * 40, "b" * 40, "c" * 40)
        rows = [("arena", "Json::ParseMapping")]
        for malformed in (False, True):
            with self.subTest(malformed=malformed), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                scratch = root / "evidence"
                args = argparse.Namespace(out=scratch, awfy=root, langarena=root,
                                          limit=Decimal(2), job_class="perf")
                images = []
                checkouts = []

                def git(command, action, option, path, commit=None):
                    self.assertEqual(command, "worktree")
                    self.assertTrue(path.is_relative_to(scratch))
                    if action == "add":
                        self.assertTrue(all(not checkout.exists() for checkout in checkouts))
                        if commit == midpoint:
                            self.assertFalse(images[-1].exists())
                        path.mkdir()
                        checkouts.append(path)
                    else:
                        self.assertEqual(action, "remove")
                        shutil.rmtree(path)

                def stage(base, candidate, upstream, bundle, selected, *, instructions_only):
                    self.assertEqual(selected, rows)
                    self.assertTrue(instructions_only)
                    self.assertTrue(all(not checkout.exists() for checkout in checkouts))
                    for arm in (base, candidate):
                        self.assertTrue(arm.is_relative_to(scratch))
                        self.assertTrue((arm / "image").is_file())
                        self.assertFalse((arm / "cache").exists())
                    (bundle / "candidate").write_text(candidate.parent.name.split("-")[0])
                    self.assertEqual(upstream, root)

                def invoke(command, **kwargs):
                    if kwargs.get("cwd"):
                        out = command[5]
                        cache = out / "cache" / "hirsel"
                        cache.mkdir(parents=True)
                        (out / "image").write_text("linked")
                        (cache / "product").write_text("compiled")
                        cache.chmod(0o500)
                        images.append(out)
                        return
                    fetch = Path(command[command.index("--fetch") + 1].split(":", 1)[1])
                    self.assertEqual(command[command.index("--job-class") + 1], "perf")
                    cache = command[command.index("--bundle-cache") + 1]
                    self.assertTrue(fetch.is_relative_to(scratch))
                    self.assertTrue(cache.is_relative_to(fetch))
                    cache.mkdir()
                    (cache / "bundle.tar.gz").write_text("archive")
                    short = (command[-2] / "candidate").read_text()
                    commit = tip if short == tip[:12] else midpoint
                    count = 1030 if commit == tip else 1000
                    contents = ["workload\tarm\tcommit\tinstructions",
                                f"arena/Json::ParseMapping\tbase\t{base}\t1000"]
                    if commit == tip or not malformed:
                        contents.append(f"arena/Json::ParseMapping\tcandidate\t{commit}\t{count}")
                    (fetch / "instructions.tsv").write_text("\n".join(contents) + "\n")

                with (patch.object(board_bisect, "revisions", return_value=[base, midpoint, tip]),
                      patch.object(board_bisect, "git", side_effect=git),
                      patch.object(board_bisect.screen, "stage_pair", side_effect=stage),
                      patch.object(board_bisect.subprocess, "run", side_effect=invoke)):
                    run = board_bisect.run(args, base, tip, rows)
                    if malformed:
                        with self.assertRaisesRegex(ValueError, "incomplete Boat screen"):
                            list(run)
                    else:
                        self.assertEqual(list(run), [
                            (True, f"Culprit {tip} arena/Json::ParseMapping "
                                   "(first-parent +2% instruction crossing)"),
                        ])

                retained = sorted(str(path.relative_to(args.out))
                                  for path in args.out.rglob("*") if path.is_file())
                expected = [f"probe-001-{tip[:12]}/instructions.tsv"]
                if not malformed:
                    expected.append(f"probe-002-{midpoint[:12]}/instructions.tsv")
                self.assertEqual(retained, expected)

    def test_build_diagnostics_handles_re_cache_hits_distinct_from_failures(self):
        import json

        sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tools/toolchain-dist")]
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
