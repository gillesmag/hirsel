"""Offline producer and decision tests for the nightly performance board."""

from contextlib import nullcontext, redirect_stderr, redirect_stdout
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

from perf_nightly import C1, E1, HEAD, Night, RATIO, ROW, nightly, perf_pair, produce, sample
from perf_language import catalog
from perf_pair import core_std_bench, pair_frames


class MetricContractTest(unittest.TestCase):
    def test_compute_inventory_reaches_enabled_pmu_and_comparators(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        plans = Path(temporary.name)
        _, cases = perf_pair.inputs(plans, {"commit": HEAD, "kits": produce(plans, HEAD)})
        declared = catalog()
        with (mock.patch.object(perf_pair.receipt, "smt_activity", return_value=nullcontext({})),
              mock.patch.object(perf_pair.awfy_measure.core_measure, "sample", side_effect=self.compute_sample)):
            for index, (row, (_, identity)) in enumerate(cases.items()):
                if row.startswith(("frames/", "cross-place/", "core-std/")):
                    continue
                with self.subTest(row=row):
                    group = "langarena" if row.startswith("arena/") else "awfy"
                    nightly.verify_metric_contract(row, declared[group][row]["metrics"])
                    reading = perf_pair.observe_compute(row, identity | {"marker": "verified\\n"},
                                                        plans / f"raw-{index}", {}, ())
                    self.assertEqual(reading, {"outcome": "ok", "metrics": RATIO})

    @staticmethod
    def compute_sample(argv, location, *, env, cwd, cycles, pmu_times):
        location.mkdir()
        (location / "stdout").write_text("verified\n")
        counters = {"instructions:u": [[100, 100]]}
        sample = {"status": "ok", "seconds": "1", "max_rss_kib": "4", "instructions": 1000}
        if cycles:
            sample["cycles"] = 1000
            counters["cycles:u"] = [[100, 100]]
        return sample | {"pmu_times_ns": counters if pmu_times else {}}

    def test_collected_instructions_without_a_comparator_are_refused(self):
        row_metrics = nightly.row_metrics(ROW)
        del row_metrics["instructions"]
        with (mock.patch.object(nightly, "row_metrics", return_value=row_metrics),
              self.assertRaisesRegex(ValueError, "awfy/Richards: metrics without comparators.*instructions")):
            nightly.verify_metric_contract(ROW, RATIO)

    def test_declared_instructions_without_a_producer_are_refused(self):
        with self.assertRaisesRegex(ValueError, "awfy/Richards: .*without producer output.*instructions"):
            nightly.verify_metric_contract(ROW, {name: value for name, value in RATIO.items() if name != "instructions"})


ARM_SCRIPT = """#!/bin/sh
iters=$2; gate=$3; regions=1; ns=%(ns)d; bytes=64; checksum=7; extra=0; dump=; result=
case "$1" in
%(cases)s
esac
i=0
while [ "$i" -lt "$regions" ]; do
  echo READY; head -c 1 "$gate" >/dev/null
  echo "DONE $ns"; head -c 1 "$gate" >/dev/null
  i=$((i + 1))
done
if [ "$4" = dump ] && [ -n "$dump" ]; then echo "DUMP $dump"; fi
echo "RESULT ${result:-$iters $bytes $checksum $extra}"
"""
# A writer case whose output differs by design: equal JSON documents, different bytes, checksum and length.
WRITER = {"hirsel": 'checksum=11; extra=7; dump=%s' % b'{"a":1}'.hex(),
          "sota": 'checksum=12; extra=8; dump=%s' % b'{"a": 1}'.hex()}


class CoreStdObserverTest(unittest.TestCase):
    """Synthetic arms driven through the real gate FIFO, observer and CLI."""

    def kit(self, hirsel=None, sota=None):
        """A kit whose arms pass every case except the `{case: sh overrides}` given per arm."""
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        kit = Path(temporary.name) / "kit"
        kit.mkdir()
        for arm, ns, extra in (("hirsel", 3000, hirsel or {}), ("sota", 2000, sota or {})):
            overrides = {"json-writer": WRITER[arm]} | extra
            image = kit / core_std_bench.ARMS[arm]
            image.write_text(ARM_SCRIPT % {"ns": ns, "cases": "\n".join(
                f"  {case}) {body};;" for case, body in overrides.items())})
            image.chmod(0o755)
        (kit / core_std_bench.FILL).write_bytes(bytes(64))
        (kit / "text.bin").write_bytes(b"text")  # parity loads the corpus for every non-checksum oracle
        return kit

    def main(self, *argv):
        stdout, stderr = io.StringIO(), io.StringIO()
        with (mock.patch.object(sys, "argv", ["core_std_bench.py", *map(str, argv)]),
              redirect_stdout(stdout), redirect_stderr(stderr)):
            try:
                code = core_std_bench.main()
            except SystemExit as exit_:
                code = exit_.code
        return code, stdout.getvalue(), stderr.getvalue()

    def test_nightly_observation_invalidates_only_the_affected_rows(self):
        # Bug: one bad pair wipes the whole night, an arm that computed a different checksum or timed two
        # regions is scored, or a by-design output difference (checked by its own oracle) fails its row.
        kit = self.kit(hirsel={"crc32": "checksum=8", "xxh3": "regions=2"})
        rows = core_std_bench.observe(kit, kit.parent / "out")
        self.assertEqual(tuple(rows), core_std_bench.ROWS)
        self.assertEqual({row for row, value in rows.items() if value["outcome"] != "ok"},
                         {"core-std/crc32", "core-std/xxh3"})
        self.assertIn("checksums differ", rows["core-std/crc32"]["reason"])
        self.assertIn("timed 2 regions", rows["core-std/xxh3"]["reason"])
        ok = {"outcome": "ok", "metrics": {"wall": 1.5, "hirsel_ns": 3000, "sota_ns": 2000}}
        for row in ("core-std/sha256", "core-std/json-writer"):
            self.assertEqual(rows[row], ok)
            nightly.verify_metric_contract(row, rows[row]["metrics"])

    def test_local_comparison_refuses_each_invalid_pair_and_exits_nonzero(self):
        # Bug: a pair with the wrong iteration count, unequal work, no or duplicate timing regions, an
        # empty region or a short RESULT line gets a ratio, or the local run exits 0 while incomplete.
        bad = {"crc32": ("iters=$((iters + 1))", "ran 57 iterations, configured 56"),
               "crc32c": ("bytes=65", "unequal work: bytes 65 vs 64"),
               "xxh3": ("regions=2", "timed 2 regions, expected exactly one"),
               "sha512": ("regions=0", "timed 0 regions, expected exactly one"),
               "sha3-256": ("ns=0", "timed region is not positive (0 ns)"),
               "hex": ('result="$iters 64 7"', "is not <iters> <bytes> <checksum> <extra>")}
        iters = {case["id"]: case["iters"] for case in core_std_bench.CASES}
        bad["crc32"] = (bad["crc32"][0], f"ran {iters['crc32'] + 1} iterations, configured {iters['crc32']}")
        kit = self.kit(hirsel={case: body for case, (body, _) in bad.items()})
        only = ["sha256", "json-writer", *bad]
        report = kit.parent / "rows.json"
        code, stdout, _ = self.main("measure", kit, "--out", kit.parent / "out", "--samples", 2,
                                    "--json", report, "--only", *only)
        self.assertEqual(code, 1)
        rows = json.loads(report.read_text())
        self.assertEqual(set(rows), {f"core-std/{case}" for case in only})
        self.assertIn(f"Executed {len(only)} of {len(only)} case(s); {len(bad)} incomplete or invalid:", stdout)
        for case, (_, reason) in bad.items():
            self.assertEqual(rows[f"core-std/{case}"]["outcome"], "invalid-oracle")
            self.assertIn(reason, rows[f"core-std/{case}"]["reason"])
            self.assertIn(f"- `core-std/{case}`: ", stdout)
        self.assertEqual(rows["core-std/json-writer"]["metrics"]["wall"], 1.5)

        code, stdout, _ = self.main("measure", kit, "--out", kit.parent / "valid", "--samples", 2,
                                    "--only", "sha256", "json-writer")
        self.assertEqual((code, "Executed 2 of 2 case(s); 0 incomplete or invalid:" in stdout), (0, True))

    def test_parity_check_keeps_its_oracles_and_refuses_a_wrong_count(self):
        # Bug: the check admits an arm that ran the wrong iteration count, or compares a by-design
        # output difference by checksum instead of its independent decoder.
        kit = self.kit(sota={"sha256": "iters=2"})
        code, stdout, _ = self.main("check", kit, "--only", "json-writer", "sha256")
        self.assertEqual(code, 1)
        self.assertIn("ok   json-writer", stdout)
        self.assertIn("DIFF sha256 sha256 sota ran 2 iterations, configured 1", stdout)
        self.assertIn("executed 2 case(s), 1 invalid", stdout)
        self.assertEqual(self.main("check", kit, "--only", "json-writer")[0], 0)

    def test_only_refuses_empty_unknown_and_mixed_lists_before_running(self):
        # Bug: an empty `--only` silently runs every case, or a typo runs a subset and exits 0.
        kit = self.kit()
        for command in (["check", kit], ["measure", kit, "--out", kit.parent / "out"]):
            for only, message in (([], "got none"), ([""], "unknown: ''"), (["bogus"], "unknown: 'bogus'"),
                                  (["sha256", "bogus"], "unknown: 'bogus'")):
                with self.subTest(command=command[0], only=only):
                    code, stdout, stderr = self.main(*command, "--only", *only)
                    self.assertEqual(code, 2)
                    self.assertIn(message, stderr)
                    self.assertEqual(stdout, "")
        self.assertFalse((kit.parent / "out").exists())


class FramesTimingTest(unittest.TestCase):
    @staticmethod
    def trace(hz, *, first_start=0):
        period = 1_000_000_000 // hz
        missed, completion = 0, 0
        lines = []
        for index in range(hz):
            due = index * period
            actual = max(due, completion, first_start)
            completion = actual + 2_000_000
            lines.append(f"frame scheduled_start={due} actual_start={actual} completion={completion}")
            missed += actual >= due + period
        return "\n".join([f"frames hz={hz} frames={hz} calls_settled={hz} pages={hz} missed_arrivals={missed}",
                          *lines])

    def test_late_start_is_a_deadline_overrun_with_unchanged_service_time(self):
        hz = 120
        base = pair_frames.report(self.trace(hz), hz, 1)
        delayed = pair_frames.report(self.trace(hz, first_start=8_000_000), hz, 1)
        self.assertEqual(delayed["max"], {"work_ns": 2_000_000, "arrival_ns": 10_000_000})
        self.assertEqual(delayed["over_budget"], {"over": 1, "missed_arrivals": 0})
        row = "frames/120hz/over_budget"
        night = Night(self, {row: (C1, E1, {"over": 0, "missed_arrivals": 0}, 0)})
        for index in range(nightly.PAIR_COUNT):
            night.window(index, {row: sample(C1, base["over_budget"])}, {row: sample(C1, delayed["over_budget"])})
        self.assertEqual(night.record()["suspects"], {f"{row}/over": 1})

    def test_every_frames_row_has_produced_and_compared_metrics(self):
        with tempfile.TemporaryDirectory() as output:
            results = {hz: ("ok", pair_frames.report(self.trace(hz, first_start=9_000_000), hz, 1))
                       for hz in pair_frames.RATES}
            with mock.patch.object(pair_frames, "session", return_value=results):
                samples = pair_frames.observe(None, Path(output) / "raw", {}, 4, 6, ())
        self.assertEqual(tuple(samples), pair_frames.ROWS)
        self.assertEqual(samples["frames/120hz/over_budget"]["metrics"], {"over": 1, "missed_arrivals": 1})
        for row, value in samples.items():
            with self.subTest(row=row):
                nightly.verify_metric_contract(row, value["metrics"])


if __name__ == "__main__":
    unittest.main()
