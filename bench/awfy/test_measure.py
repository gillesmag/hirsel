from argparse import Namespace
from contextlib import redirect_stderr, redirect_stdout
from copy import deepcopy
import fcntl
import gzip
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch
from pathlib import Path

import awfy_measure
import receipt
from receipt import measurement_slot
from checkbox_gate import checkbox_value, session_rss_sample
import bench_cpus
import build
import cold_phases


class PassCostAccounting(unittest.TestCase):
    def test_phase_report_keeps_emission_without_per_pass_records(self):
        # Legacy codegen has no pass callbacks. Its measured cost must still
        # appear in a low-overhead phase report, which also skips O3 callbacks.
        with tempfile.TemporaryDirectory() as temp:
            trace = Path(temp) / "phases.jsonl.gz"
            with gzip.open(trace, "wt") as stream:
                for phase, count in (("release", 130), ("object-emission", 70)):
                    stream.write(json.dumps({"phase": phase, "pipeline_instructions": count}) + "\n")
            stdout = io.StringIO()
            with redirect_stdout(stdout):
                cold_phases.print_pass_costs(trace, 10)
            self.assertEqual(
                dict(re.findall(r"^(\S+)\s+(\d+) instructions$", stdout.getvalue(), re.M)),
                {"object-emission": "70", "release": "130"},
            )
            with self.assertRaisesRegex(ValueError, "no LLVM pass costs"):
                cold_phases.pass_costs(trace, require_passes=True)

    def test_rejects_double_counted_nested_passes(self):
        with tempfile.TemporaryDirectory() as temp:
            trace = Path(temp) / "passes.jsonl.gz"
            rows = [
                {"phase": "release", "pass": "child", "ir_unit": "f", "instructions": 70},
                {"phase": "release", "pass": "parent", "ir_unit": "m", "instructions": 20},
                {"phase": "release", "ir_unit": "m", "pipeline_instructions": 100},
                {"phase": "object-emission", "ir_unit": "part", "pipeline_instructions": 40},
            ]

            def write_trace():
                with gzip.open(trace, "wt") as stream:
                    for row in rows:
                        stream.write(json.dumps(row) + "\n")

            write_trace()
            passes, phases = cold_phases.pass_costs(trace)
            self.assertEqual(sum(row["instructions"] for row in passes.values()), 90)
            self.assertEqual(phases["release"]["unattributed_instructions"], 10)
            self.assertEqual(phases["object-emission"]["unattributed_instructions"], 40)
            rows[1]["instructions"] = 90
            write_trace()
            with self.assertRaisesRegex(ValueError, "exceed their pipeline counters"):
                cold_phases.pass_costs(trace)


class WorkloadMatching(unittest.TestCase):
    def test_build_cli_selects_pool_index_images(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            out = root / "out"
            clang = root / "bin/clang"
            clang.parent.mkdir()
            clang.write_bytes(b"toolchain fixture")
            toolchain = root / "toolchain.json"
            toolchain.write_text(json.dumps({"compiler": str(clang), "runtime": str(clang)}))
            rap = root / "benchmarks/JavaScript/json.js"
            rap.parent.mkdir(parents=True)
            rap.write_text('const RAP_BENCHMARK_MINIFIED = "{}";\n')

            real_run = subprocess.run

            def compile_image(command, **kwargs):
                exporter = os.environ.get("HIRSEL_CONFIG_EXPORTER")
                if exporter and command[0] == Path(exporter).resolve():
                    return real_run(command, **kwargs)
                Path(command[command.index("-o") + 1]).write_bytes(b"image")
                return subprocess.CompletedProcess(command, 0, stdout=json.dumps({"result": {"accepted": True}}).encode())

            argv = ["build.py", str(out), "--upstream", str(root),
                    "--artifacts", str(toolchain), "--hirsel-entries", "pool_index",
                    "--goose", "goose", "--goose-entries", "pool_index"]
            with (patch.object(sys, "argv", argv), patch.object(build, "llvm_path", return_value=root),
                  patch.object(build.subprocess, "run", side_effect=compile_image)):
                build.main()
            build_report = json.loads((out / "hirsel-pool_index-build.json").read_text())
            self.assertIn("awfy@1/pool_index/main", build_report["measurement"]["flags"])
            sources = json.loads((out / "hirsel-inputs.json").read_text())["packages"][-1]["sources"]
            self.assertIn(["pool_index"], [source["modules"] for source in sources])
            self.assertIn("havlak_pool.benchmark(inner)", (out / "pool_index.hirsel").read_text())
            self.assertIn("import havlak_pool;", (out / "goose-src/pool_index.goose").read_text())
            self.assertEqual((out / "goose-pool_index").read_bytes(), b"image")

    def test_document_pools_do_not_use_original_rust_rows(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "rebench.conf").write_text(
                "            - Json:\n                extra_args: 100\n"
                "            - Storage:\n                extra_args: 25\n")
            js = root / "benchmarks/JavaScript"
            js.mkdir(parents=True)
            (js / "json.js").write_text('const RAP_BENCHMARK_MINIFIED = "{}";\n')
            originals = dict(awfy_measure.rows(root, False, root))
            pools = dict(awfy_measure.matched_pool_rows(root, root))
        for name, inner, checksum, workload in (("Json", "100", 156, "{}"), ("Storage", "25", 5461, "7,7")):
            pool = name + "Pool"
            self.assertEqual(originals[name]["rust"][0][1:], [name, "1", inner, workload])
            command, marker = pools[pool]["rust"]
            self.assertNotEqual(command[0], originals[name]["rust"][0][0])
            self.assertEqual(command[1:], [pool, "1", inner, workload])
            self.assertIsNone(re.fullmatch(marker, f"{name}: iterations=1 runtime: 1us\n".encode()))
            for side in ("hirsel", "goose"):
                command, marker = pools[pool][side]
                self.assertEqual(command[1:], [pool, "1", inner, workload])
                self.assertIsNotNone(re.fullmatch(marker, f"verified checksum={checksum}\n".encode()))

class MeasurementBoundaries(unittest.TestCase):
    def test_checkbox_rss_subtracts_startup_idle_before_session_division(self):
        idle, loaded = 8 * 1024**2, 12 * 1024**2
        sample = session_rss_sample({"status": "ok", "server_rss_bytes": loaded, "connections": 64}, idle)
        self.assertEqual(sample["server_idle_rss_bytes"], idle)
        self.assertEqual(sample["server_loaded_rss_bytes"], loaded)
        self.assertEqual(int(checkbox_value(sample, "server_rss_bytes")), (loaded - idle) // 64)


    def test_second_descriptor_cannot_take_measurement_lock(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "board.lock"
            with path.open("a") as other:
                fcntl.flock(other, fcntl.LOCK_EX | fcntl.LOCK_NB)
                fcntl.flock(other, fcntl.LOCK_UN)
                with measurement_slot(path):
                    with self.assertRaises(BlockingIOError):
                        fcntl.flock(other, fcntl.LOCK_EX | fcntl.LOCK_NB)
                fcntl.flock(other, fcntl.LOCK_EX | fcntl.LOCK_NB)



class ComparisonReceipts(unittest.TestCase):
    commit = "f" * 40

    def arm(self, mode, rss):
        return {"commit": self.commit, "mode": mode, "status": "ok", "verified": True,
                "max_rss_kib": rss, "instructions": 1, "cycles": 1, "seconds": 1,
                "pmu_times_ns": {"instructions:u": [[10, 10]], "cycles:u": [[10, 10]]}}

    def cases(self):
        from comparison import RUNTIME_SUITES

        return sum(len(awfy_measure.EXPECTED[suite]) for suite in RUNTIME_SUITES)

    def runtime_evidence(self):
        from comparison import RUNTIME_SUITES, VERSION

        evidence = {"version": VERSION, "commit": self.commit, "families": ["runtime-memory"],
                    "failures": {}, "samples": {}, "runtime": {}}
        for suite in RUNTIME_SUITES:
            for name in awfy_measure.EXPECTED[suite]:
                evidence["runtime"][f"{suite}/{name}"] = {
                    side: self.arm("runtime", 128) for side in awfy_measure.SIDES}
        cases = evidence["runtime"]
        cases["AWFY original/Bounce"]["hirsel"]["max_rss_kib"] = 256
        cases["AWFY original/List"]["hirsel"]["max_rss_kib"] = 64
        return evidence

    def test_opposite_ratios_cancel_and_full_coverage_is_required(self):
        from comparison import summary

        report = summary(self.runtime_evidence(), [])
        self.assertTrue(report["selection_complete"])
        self.assertFalse(report["complete"])
        self.assertEqual(report["rows"][0]["coverage"]["rust"], (14, 14))
        aggregate = report["rows"][-1]
        n = self.cases()
        self.assertEqual(aggregate["coverage"], {"rust": (n, n), "goose": (n, n)})
        self.assertEqual(aggregate["ratios"], {"rust": {"geomean_peak_rss": 1},
                                                "goose": {"geomean_peak_rss": 1}})

    def test_invalid_rss_arm_refuses_only_aggregates_depending_on_it(self):
        from comparison import summary

        for change, reason in (
            (None, "missing arm"),
            ({"commit": "e" * 40}, "stale revision"),
            ({"mode": "startup"}, "mismatched mode"),
            ({"max_rss_kib": 0}, "missing or invalid metric"),
            ({"status": "memory-censored"}, "memory-censored"),
        ):
            with self.subTest(reason=reason):
                evidence = self.runtime_evidence()
                samples = evidence["runtime"]["AWFY original/Bounce"]
                if change is None:
                    del samples["rust"]
                else:
                    samples["rust"].update(change)
                report = summary(evidence, [])
                original, pools, arena, aggregate = report["rows"]
                self.assertEqual(original["issues"]["AWFY original/Bounce/rust"], reason)
                self.assertEqual(pools["status"], "ok")
                self.assertEqual(arena["status"], "ok")
                n = self.cases()
                self.assertEqual(aggregate["coverage"], {"rust": (n - 1, n), "goose": (n, n)})
                self.assertEqual(aggregate["ratios"], {"rust": {}, "goose": {"geomean_peak_rss": 1}})
                self.assertFalse(report["selection_complete"])

    def test_old_checksum_cannot_qualify_edit(self):
        from comparison import SPECTRALNORM, compare_row, compile_oracle, COMPILE_FIELDS

        mode = "arena-release/edit"
        samples = {side: self.arm(mode, 128) | {"rebuilt": True} for side in awfy_measure.SIDES}
        for side, sample in samples.items():
            marker = ("CLBG::Spectralnorm checksum=1051192944 expected=1051192944 status=OK"
                      if side == "hirsel" else "CLBG::Spectralnorm: OK in 0.01s")
            sample["verification"] = {
                SPECTRALNORM: {"returncode": 0, "stdout": marker + "\n", "expected_checksum": 1051192945}}
        def compare():
            return compare_row("Release compile", "LangArena one-body edit", samples, self.commit, mode,
                               COMPILE_FIELDS, oracle=lambda side, sample:
                               compile_oracle(sample, side, "arena-release", "edit"))
        row = compare()
        self.assertEqual(row["status"], "incomplete")
        self.assertEqual(row["issues"], {"hirsel": "workload or rebuild oracle failed"})
        self.assertEqual(row["ratios"], {"rust": {}, "goose": {}})
        samples["hirsel"]["verification"][SPECTRALNORM]["stdout"] = (
            "CLBG::Spectralnorm checksum=1051192945 expected=1051192945 status=OK\n")
        self.assertEqual(compare()["status"], "ok")

class FairReceipts(unittest.TestCase):
    fixtures = Path(__file__).with_name("fixtures") / "fair"

    def test_producer_receipt_round_trip(self):
        from comparison_units import import_rows
        with patch.object(sys, "path", [str(build.ROOT / "bench/units"), *sys.path]):
            from bench.units import fair

        # The archived quiet-1720-checkbox export contains one measured row.
        # Replay it through the current writer at full coverage without running anything.
        archive = receipt.read(self.fixtures / "fair.json")
        commit = archive["commit"]
        source, = archive["rows"]
        observed = source["samples"]
        cpu_sets = {role: archive["config"][f"{role}_cpus"]
                    for role in ("server", "load", "helper", "controller")}
        config = fair.run_config(full=True, suites=["a1", "regimes"], cases=fair.CASES,
                                 repeats=1, reverse=False, cpu_sets=cpu_sets)
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp)
            shutil.copytree(self.fixtures / "regime-samples", out / "regime-samples")
            path = out / "fair.json"
            report = fair.Report(out, commit, config, fair.expected_rows(config["families"], fair.CASES, True))
            report.data.update(started=archive["started"], binary_sha256=archive["binary_sha256"])
            report.row("Regimes", source["row"], observed, source["metrics"],
                       case="checkbox", grain_ns=0, width=1, kind="work_rate")
            report.data["failures"]["run"] = "Deadline"
            report.save()
            export = receipt.read(path)
            self.assertEqual(export["config"]["build_memory_limit_bytes"], 4 << 30)
            self.assertEqual(export["config"]["measurement_memory_limit_bytes"], 2 << 30)
            self.assertEqual(export["config"]["helper_cpus"], [26, 27])
            self.assertEqual(export["config"]["controller_cpus"], [26, 27])
            self.assertEqual(len(export["rows"]), 257)

            def read_board():
                rows = import_rows(path, commit)
                self.assertEqual(len(rows), 257)
                tmpfs = [row for row in rows if row["row"].startswith("tmpfs/")
                         and row["row"].endswith(" / matched offer")]
                self.assertEqual([row["row"].split("/")[1] for row in tmpfs], ["256", "2048", "8192"])
                self.assertTrue(all(row["status"] == "rejected" and row["issues"]["export"] == "Deadline"
                                    for row in tmpfs))
                return next(row for row in rows if row["row"] == "checkbox/native/w1")

            refused = read_board()
            self.assertEqual(refused["status"], "rejected")
            self.assertEqual(refused["issues"]["export"], "regime pair receipt or hold is unqualified")

            # The recorded opening load was 8.0347. Set only that input to the
            # accepted bound to exercise the successful qualification path.
            pair_path = out / Path(observed["hirsel"]["arms"][0]["path"]).parent / "pair.json"
            pair = receipt.read(pair_path)
            self.assertGreater(pair["hold"]["load_start"], 8)
            pair["hold"]["load_start"] = 8
            receipt.write(pair_path, pair)
            qualified = read_board()
            self.assertEqual(qualified["status"], "ok")
            self.assertEqual(qualified["samples"]["hirsel"]["work_per_s"],
                             12800 / observed["hirsel"]["arms"][0]["service_seconds"])

            for field, value, refusal in (
                ("measurement_memory_limit_bytes", 3 << 30, "required build, measurement cap"),
                ("build_memory_limit_bytes", 8 << 30, "required build, measurement cap"),
                ("load_cpus", [16], "invalid units CPU topology"),
            ):
                with self.subTest(field=field):
                    receipt.write(path, export | {"config": export["config"] | {field: value}})
                    with self.assertRaisesRegex(ValueError, refusal):
                        import_rows(path, commit)
            receipt.write(path, export | {"rows": export["rows"][:-1]})
            with self.assertRaisesRegex(ValueError, "incomplete units label set"):
                import_rows(path, commit)

    def test_switches_charge_the_outgoing_thread_group(self):
        from bench.units import measurement

        # CPU 16 runs the unrelated worker for 3 ms, the owned worker for
        # 996 ms, and the unidentified tail for 2 ms. CPU 17 runs the
        # owned load process for 900 ms and is otherwise idle.
        start, end = 11_000_000_000, 12_001_000_000
        windows = [{"side": "hirsel", "pids": [700, 800], "start_ns": start, "end_ns": end}]
        with ((self.fixtures / "switches.txt").open() as trace,
              patch.object(measurement.subprocess, "Popen") as popen):
            reader = popen.return_value.__enter__.return_value
            reader.stdout = trace
            reader.wait.return_value = 0
            result = measurement.classify_tasks(
                Path("schedule.perf.data"), {"server": [16], "load": [17]}, windows,
                10_990_000_000, 12_003_000_000, {16: 1_001_000_000, 17: 900_000_000},
            )
        self.assertIn("trace:pid,tid,cpu,time,event,trace", popen.call_args.args[0])
        arm = result["arm_cpu"]["hirsel"]
        self.assertEqual(arm["owned_cpu_ns"], {16: 996_000_000, 17: 900_000_000})
        self.assertEqual(arm["foreign_cpu_ns"], {16: 5_000_000, 17: 0})
        self.assertTrue(arm["admitted"])


class SiblingActivity(unittest.TestCase):
    def test_cold_phases_reuses_the_lane_cpu_set(self):
        original = os.sched_getaffinity(0)
        cpus = sorted(original)[:2]
        self.addCleanup(os.sched_setaffinity, 0, original)

        def collect(args, scratch):
            self.assertEqual(os.sched_getaffinity(0), set(cpus))
            self.assertEqual(args.measure_cpus, (cpus[0],))
            return 0

        with tempfile.TemporaryDirectory() as temp:
            argv = ["cold_phases.py", str(Path(temp) / "out"), "--artifacts", "toolchain.json",
                    "--fixture", "fixture.json", "--cpus", ",".join(map(str, cpus))]
            with patch.object(sys, "argv", argv), patch.object(cold_phases, "collect", side_effect=collect):
                self.assertEqual(cold_phases.main(), 0)

    def test_records_busy_sibling_from_linux_ticks(self):
        # CPU 18 sees four active ticks out of twenty. Linux already
        # includes guest time in user time. CPU 19 only sees I/O wait.
        with tempfile.TemporaryDirectory() as temp:
            stat = Path(temp) / "stat"
            stat.write_text("cpu18 100 0 50 300 80 0 0 0 20 0\ncpu19 100 0 50 300 80 0 0 0 20 0\n")
            with patch.object(bench_cpus, "Path", return_value=stat):
                with bench_cpus.smt_activity([18, 19]) as busy:
                    stat.write_text("cpu18 104 0 50 316 80 0 0 0 24 0\ncpu19 100 0 50 300 100 0 0 0 20 0\n")
        self.assertEqual(busy, {18: 20.0, 19: 0.0})

    def test_refuses_threads_sharing_a_core_in_one_run(self):
        with tempfile.TemporaryDirectory() as temp:
            topology = Path(temp) / "thread_siblings_list"
            topology.write_text("2,18\n")
            with patch.object(bench_cpus, "Path", return_value=topology):
                self.assertEqual(bench_cpus.sibling_cpus([2], [1]), [18])
                with self.assertRaisesRegex(ValueError, "build set"):
                    bench_cpus.sibling_cpus([2], [18])
                with self.assertRaisesRegex(ValueError, "measurement set"):
                    bench_cpus.sibling_cpus([2, 18], [1])


class PairedSampling(unittest.TestCase):
    def test_cycle_noise_does_not_override_instruction_regression(self):
        key = "awfy/List"
        base = {
            "key": key, "suite": "awfy", "mode": "release",
            "flags": ["--release"], "argv": ["./sample", "List"], "marker": "verified\n",
            "compiler_sha256": "a" * 64, "runtime_archive_sha256": "b" * 64,
            "clang_sha256": "2" * 64,
            "fixture_sha256": "c" * 64, "image_sha256": "d" * 64, "std_sha256": "e" * 64,
            "fixture_files": {"rebench.conf": "c" * 64}, "workload_sources_sha256": "f" * 64,
            "manifest_sha256": "1" * 64,
        }
        base["build_record"] = base | {"accepted": True, "linked": True}
        rebuilt = {"image_sha256": "e" * 64, "compiler_sha256": "9" * 64}
        candidate = base | rebuilt | {"build_record": base["build_record"] | rebuilt}
        cpu = min(os.sched_getaffinity(0))
        events = ("instructions:u", "cycles:u")
        counts = iter((100, 96, 101, 100, 100, 104) + (100, 103, 103, 100, 100, 103) * 2)
        activity = iter((5, 5, 10, 10, 25, 25, 10, 30, 49, 29, 25, 25, 10, 30, 50, 29, 25, 25))
        images = []

        def observe(row, directory, env, siblings, *, cycles):
            images.append(row["image_sha256"])
            row["affinity"] = [cpu]
            row["stdout"] = "verified\n"
            row["sample"] = {
                "status": "ok", "verified": True, "cycles": next(counts),
                "smt_busy_percent": {18: next(activity)},
                "instructions": 100 if row["image_sha256"] == base["image_sha256"] else 101,
                "pmu_times_ns": {event: [[100, 100]] for event in events},
            }

        with (tempfile.TemporaryDirectory() as temp, redirect_stdout(io.StringIO()),
              patch.object(receipt, "runtime_rows", return_value=[(key, ())]),
              patch.object(receipt, "prepare_pair_rows", side_effect=[{key: base}] + [{key: base}, {key: candidate}] * 2),
              patch.object(receipt, "sibling_cpus", return_value=[18]),
              patch.object(receipt.os, "sched_setaffinity"), patch.object(receipt, "observe", side_effect=observe)):
            root = Path(temp)
            args = Namespace(upstream=None, candidate_awfy_build=None, candidate_pool_build=None,
                             candidate_arena_build=None, candidate_artifacts=None, aa=None, artifacts=None,
                             rows="List", pairs=3, cpu=cpu, lock=root / "lock", threshold=None, out=root / "aa")
            self.assertEqual(receipt.pair_samples(args), 0)
            args.aa = args.out / "pairs.json"
            args.candidate_artifacts = root / "candidate-toolchain.json"
            for verdict in ("within noise", "sibling busy"):
                args.out = root / verdict.replace(" ", "-")
                self.assertEqual(receipt.pair_samples(args), 1)
                result = receipt.read(args.out / "pairs.json")["summary"][key]
                self.assertEqual(result["cycles"]["median_percent"], "3")
                self.assertEqual(result["cycles"]["verdict"], verdict)
        a, b = base["image_sha256"], candidate["image_sha256"]
        self.assertEqual(images[6:], [a, b, b, a, a, b] * 2)


class StoreRunnerPerfContract(unittest.TestCase):
    def test_only_the_affected_measurement_or_pair_is_refused(self):
        from sr_perf_fixture import contract_matrix

        contract_matrix(self)


class PerfProducerLaw(unittest.TestCase):
    def test_frame_budget_is_absolute_and_keeps_all_latencies(self):
        from perf_frames import frame_rows, publish_frames
        from perf_board.catalog import Catalog
        from perf_board.store import Store
        from perf_producer import Producer

        commit = "a" * 40
        host = {"class": "fixture", "id": "vm", "cpu_model": "EPYC fixture", "core_kind": "virtual",
                "kernel": "fixture", "cpus": {"measure": [2]}, "environment": "c" * 64}
        rows = frame_rows()
        catalog = Catalog({"hosts": {"fixture": {}}, "suites": {"frames": {"owner": "fixture", "shards": {
            "main": {"kind": "perf", "hosts": ["fixture"], "rows": rows}}}}})
        reports = {
            60: (16666, 130, 205),
            120: (8333, 110, 211),
            240: (4166, 90, 129),
        }
        at = "2026-11-30T08:00:00Z"
        for missed in reports:
            with self.subTest(missed=missed), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                store = Store(root / "receiver")
                store.schedule(catalog, "frames", "main", commit, "fixture", 1, "slot")
                ticket = store.claim(catalog, "fixture", "frames", "main", commit)
                producer = Producer(ticket, rows, root / "producer", host, "attempts/fixture",
                                    submit=lambda payload: store.submit("fixture", payload))
                # The driver reports whole microseconds, so a frame above the
                # nanosecond deadline can have the same displayed max as the budget.
                report = "\n".join(
                    f"frames hz={hz} frames={hz} calls_settled={hz} pages={hz * 2} frame_work_us "
                    f"p50={p50} p99={p99} max={budget} budget_us={budget} over_budget={int(hz == missed)}"
                    for hz, (budget, p50, p99) in reports.items())
                pins = {"engine": commit}
                incomplete = report.replace("calls_settled=120", "calls_settled=119")
                with self.assertRaisesRegex(ValueError, "120 Hz"):
                    publish_frames(producer, pins, at, at, incomplete)
                reason = publish_frames(producer, pins, at, at, report)
                self.assertEqual(reason, f"{missed} Hz: 1 frame(s) over budget")
                producer.finish(at, reason=reason)
                scope, = store.board_snapshot(catalog)["scopes"]
                for hz, (budget, p50, p99) in reports.items():
                    arm = scope["rows"][f"frames/{hz}hz"]["arms"]["hirsel"]
                    expected = {"p50": p50, "p99": p99, "max": budget, "over_budget": int(hz == missed)}
                    for metric, value in expected.items():
                        current = arm["metrics"][metric]["current"]
                        self.assertEqual(current["sample"]["metrics"][metric]["value"], value)
                        verdict = "regression" if hz == missed and metric == "over_budget" else "seed"
                        self.assertEqual(current["comparisons"][metric]["verdict"], verdict)

    def test_partial_runtime_keeps_valid_arms_and_rejects_multiplexing_and_wrong_work(self):
        from perf_language import runtime_metrics

        counters = {"instructions:u": [[2_000, 2_000]], "cycles:u": [[2_000, 2_000]]}
        good = {"status": "ok", "verified": True, "instructions": 171, "cycles": 83,
                "seconds": "0.000000231", "max_rss_kib": "8", "pmu_times_ns": counters}
        self.assertEqual(runtime_metrics(good), {
            "instructions": 171, "cycles": 83, "wall": 0.000000231, "peak_rss": 8192})
        for bad, error in [
            ({"pmu_times_ns": counters | {"instructions:u": [[2_000, 1_999]]}}, "inactive"),
            ({"verified": False}, "oracle"),
            ({"seconds": "0"}, "duration"),
        ]:
            with self.subTest(error=error), self.assertRaisesRegex(ValueError, error):
                runtime_metrics(good | bad)

    def test_partial_feed_lists_locally_committed_events_after_lost_delivery(self):
        from perf_suites import registration
        from perf_board.catalog import Catalog
        from perf_board.store import Store
        from perf_producer import Producer

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            commit = "a" * 40
            host = {"class": "fixture", "id": "vm", "cpu_model": "EPYC fixture", "core_kind": "virtual",
                    "kernel": "fixture", "cpus": {"measure": [2]}, "environment": "c" * 64}
            assignments = {suite: {"owner": "fixture", "shards": {"main": ["fixture"]}}
                           for suite in ("awfy", "langarena", "structures", "compile", "canary")}
            catalog_path = root / "catalog.json"
            catalog_path.write_text(json.dumps(registration({"fixture": {}}, assignments)))
            catalog = Catalog.load(catalog_path)
            store = Store(root / "receiver")
            store.schedule(catalog, "awfy", "main", commit, "fixture", 1, "slot", host_id="vm")
            ticket = store.claim(catalog, "fixture", "awfy", "main", commit)
            lost = []
            acknowledgements = []

            def lost_first_delivery(payload):
                if not lost:
                    lost.append(payload)
                    raise BrokenPipeError("guest-controller stream died after first row")
                acknowledgements.append(store.submit("fixture", payload))

            producer = Producer(ticket, catalog.shard("awfy", "main")["rows"], root / "producer",
                                host, "attempts/fixture", notify=lost_first_delivery)
            start, end = "2026-11-30T08:00:00Z", "2026-11-30T08:00:01Z"
            identity = dict.fromkeys((*receipt.CANDIDATE_HASHES, "fixture_sha256"), "d" * 64)
            identity.update(suite="awfy", mode="release", argv=["fixture", "Bounce"],
                            flags=[], affinity=[2], marker="verified", stdout="verified")
            producer.sample("awfy/Bounce", "hirsel", {"engine": commit}, start, end, "bounce",
                            {"instructions": 101, "cycles": 17, "wall": 0.05, "peak_rss": 4096}, identity=identity)
            producer.sample("awfy/List", "hirsel", {"engine": commit}, start, end, "list",
                            reason="work oracle failed")
            with self.assertRaisesRegex(RuntimeError, "saved for replay"):
                producer.finish(end)
            missing = json.loads(lost[0])["event_id"]
            self.assertEqual(acknowledgements[-1]["missing_delivery"], [missing])
            self.assertEqual(store.submit("fixture", lost[0])["missing_delivery"], [])
            self.assertEqual(store.submit("fixture", lost[0])["missing_delivery"], [])
            with store.snapshot() as db:
                values = {(record["row"], record["metric"]): json.loads(record["value"])
                          for record in db.execute("SELECT row, metric, value FROM observation")}
            self.assertEqual(values, {("awfy/Bounce", "instructions"): 101, ("awfy/Bounce", "cycles"): 17,
                                      ("awfy/Bounce", "wall"): 0.05, ("awfy/Bounce", "peak_rss"): 4096})

    def test_size_rejects_an_image_outside_the_selected_build(self):
        from perf_suites import require_dispatched_size

        with tempfile.TemporaryDirectory() as temp:
            kit = Path(temp)
            (kit / "awfy").mkdir()
            checkout = "/fixture/build-checkout"
            path = "awfy/hirsel-harness"
            files = {}
            for arm in ("hirsel", "rust", "goose"):
                name = f"awfy/{arm}-harness"
                (kit / name).write_text(arm)
                files[name] = build.sha256(kit / name)
            dispatched = {name: (digest, checkout) for name, digest in files.items()}
            locked = {"files": files, "checkout": checkout}
            require_dispatched_size(kit, dispatched, locked)
            for foreign in ((files[path], "/fixture/foreign-checkout"), ("a" * 64, checkout), None):
                with self.subTest(foreign=foreign), self.assertRaisesRegex(ValueError, "selected scheduler build"):
                    require_dispatched_size(kit, dispatched | {path: foreign}, locked)

    def test_size_uses_the_canonical_strip_identity_or_emits_nothing(self):
        from unittest.mock import Mock

        from perf_language import size_suite

        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp)
            for version, want in (("GNU strip (GNU Binutils) 2.46", [514080, 400204, 80116]),
                                  ("GNU strip (GNU Binutils) 2.46.0", [514080, 400204, 80116]),
                                  ("GNU strip (GNU Binutils) 2.46.0.20260210", []),
                                  ("GNU strip (GNU Binutils) 2.45", [])):
                with self.subTest(version=version):
                    producer = Mock()
                    producer.failed = []
                    names = ("hirsel", "rust", "goose")
                    values = [514080, 400204, 80116]
                    fake = {"strip_version": version, "strip_flags": ["--strip-all", "-R", ".comment"],
                            "verified_workloads": list(awfy_measure.EXPECTED["AWFY original"]),
                            "images": {arm: {"bytes": size} for arm, size in zip(names, values, strict=True)}}
                    with (patch.object(awfy_measure, "size_board", return_value=fake),
                          patch("perf_language.sibling_cpus", return_value=[])):
                        strip = out / "strip"
                        strip.write_bytes(b"pinned strip fixture")
                        size_suite(producer, out, out, lambda *args: {}, out, strip)
                    self.assertEqual([call.args[-1]["stripped_bytes"] for call in producer.sample.call_args_list],
                                     want)
                    if not want:
                        self.assertIn(version, producer.failed[0])

    def test_compile_ticket_runs_only_its_registered_actions(self):
        from unittest.mock import patch

        from perf_producer import utc
        from perf_suites import acquire, check_affinity

        class Producer:
            failed = []

        with tempfile.TemporaryDirectory() as temp:
            kit = Path(temp)
            clang = kit / "probes/clang/bin/clang"
            clang.parent.mkdir(parents=True)
            clang.write_bytes(b"fixture")
            (kit / "raw").mkdir()
            locked = {"suite": "compile", "commit": "a" * 40, "peers": {}, "files": {},
                      "clang": build.sha256(clang), "tools": {}, "release": {}}
            for shard, cpus, owner, order in (
                ("main", {2}, "boat-vm", ["langarena", "sdk", "dev"]),
                ("registry", {2, 4, 6, 8}, "kiln-registry-fixture", ["registry"]),
            ):
                with self.subTest(shard=shard):
                    observed = []
                    ticket = {"suite": "compile", "shard": shard, "host_id": owner if shard == "registry" else None}
                    reservation = {"hostname": owner, "slice": "hirsel_perf.slice", "physical": True}
                    producer = Producer()
                    producer.ticket = ticket
                    host = {"id": owner}
                    request = {"ticket": ticket, "host": host, "reservation": reservation,
                               "measurement_cpu": 2, "affinity": sorted(cpus),
                               "reserved_cpus": sorted(cpus), "calibration": utc()}
                    with (patch("perf_suites.os.sched_getaffinity", return_value=cpus),
                          patch("perf_suites.sibling_cpus", return_value=[]),
                          patch("perf_suites.board_host.facts", return_value={}),
                          patch("perf_suites.measure_compile", side_effect=lambda *_: observed.append("langarena")),
                          patch("perf_suites.sdk_suite", side_effect=lambda *_: observed.append("sdk")),
                          patch("perf_suites.dev_suite", side_effect=lambda *_: observed.append("dev")),
                          patch("perf_suites.registry_suite", side_effect=lambda *_: observed.append("registry"))):
                        cpu = check_affinity(request, kit / "raw")
                        acquire(Namespace(kit=kit, out=kit, pmu="instructions:u"), producer, cpu, locked, {})
                        self.assertEqual(observed, order)
                        with self.assertRaisesRegex(ValueError, "measurement CPUs"):
                            other = {"suite": "compile", "shard": "registry" if shard == "main" else "main"}
                            check_affinity(request | {"ticket": other}, kit / "raw")
                        if shard == "registry":
                            with self.assertRaisesRegex(ValueError, "Kiln reservation"):
                                check_affinity(request | {"host": {"id": "boat-vm"}}, kit / "raw")

    def test_registry_refuses_a_build_without_a_result_with_the_cli_error(self):
        # Dispatch 0c5b6279 (i9 #1622): `build --json` printed a v1 document with
        # a null `result` (docs/spec/cli.md, "Building packages") and the harness
        # died on report["accepted"]. A missing report is a refused row carrying
        # the CLI's error and stderr, never a crash or a pass.
        import perf_registry

        document = {"v": 1, "command": "build", "contract": "execute", "exit": 2, "result": None,
                    "error": {"code": "InvalidInput", "detail": "entry grant Net is not admitted"}}

        def run(command, target, **_):
            target.mkdir(parents=True)
            (target / "stdout").write_text(json.dumps(document) + "\n")
            (target / "stderr").write_text("hirsel: grant refused before building\n")
            return {"status": "exit:2"}

        class Producer:
            def __init__(self):
                self.rows = []

            def sample(self, key, engine, pins, start, end, path, values, reason=None):
                self.rows.append((key, path, values, reason))

        with tempfile.TemporaryDirectory() as temp:
            toolchain = Path(temp) / "toolchain"
            toolchain.mkdir()
            (toolchain / "hirsel").write_bytes(b"fixture")
            (toolchain / "hirsel-core-toolchain.json").write_text(
                json.dumps({"products": {"std": "core-packages/std"}})
            )
            raw = Path(temp) / "raw"
            raw.mkdir()
            producer = Producer()
            with (patch("perf_registry.os.sched_getaffinity", return_value={4, 6, 12, 14}),
                  patch("perf_registry.sibling_cpus", return_value=[]),
                  patch("perf_registry.sample", side_effect=run)):
                perf_registry.registry_suite(producer, raw, lambda engine: {}, toolchain)
            self.assertEqual([row[0] for row in producer.rows],
                             ["compile/registry/dev/cold", "compile/registry/release/cold"])
            for key, path, values, reason in producer.rows:
                self.assertIsNone(values)
                self.assertIn("InvalidInput: entry grant Net is not admitted", reason)
                self.assertIn("grant refused before building", reason)
                self.assertTrue(path.endswith("/cold/refusal.txt"))
                self.assertEqual((raw / path.removeprefix("raw/")).read_text(), reason + "\n")

    def test_registry_passes_toolchain_provenance_and_installed_std_image(self):
        # Perf board #1804: core/programs/registry reaches runner@1 through path
        # dependencies (mcp -> jwtbind -> runner), so every compile/registry/*
        # phase must pass --libraries <source>/core for PACK-17 provenance while
        # pinning --image to the installed toolchain's prebuilt std product so
        # release builds keep release_std_lowered == 0.
        import perf_registry

        commands = []

        def run(command, target, **_):
            commands.append(list(command))
            target.mkdir(parents=True)
            image = Path(command[command.index("-o") + 1])
            image.write_bytes(b"registry-image")
            metrics = Path(command[command.index("--metrics") + 1])
            metrics.write_text(json.dumps({"counters": {"check": 1}}))
            document = {
                "v": 1, "command": "build", "contract": "execute", "exit": 0,
                "result": {
                    "accepted": True, "stopped": None, "diagnostics": [],
                    "incomplete": [], "resources": [],
                    "native": {"linked": True, "compiled": 3, "executable": str(image),
                               "reach": {"std_lowered": 0}},
                },
            }
            (target / "stdout").write_text(json.dumps(document) + "\n")
            return {"status": "ok", "instructions": 1000, "seconds": 1.0, "max_rss_kib": 1024,
                    "pmu_times_ns": {"instructions:u": [[100, 100]]}}

        class Producer:
            def __init__(self):
                self.rows = []

            def sample(self, key, engine, pins, start, end, path, values, reason=None):
                self.rows.append((key, path, values, reason))

        with tempfile.TemporaryDirectory() as temp:
            toolchain = Path(temp) / "toolchain"
            std_product = toolchain / "core-packages/std-img"
            std_product.mkdir(parents=True)
            (toolchain / "hirsel").write_bytes(b"fixture")
            (toolchain / "hirsel-core-toolchain.json").write_text(
                json.dumps({"products": {"std": "core-packages/std-img"}})
            )
            raw = Path(temp) / "raw"
            raw.mkdir()
            producer = Producer()
            with (patch("perf_registry.os.sched_getaffinity", return_value={4, 6, 12, 14}),
                  patch("perf_registry.sibling_cpus", return_value=[]),
                  patch("perf_registry.sample", side_effect=run)):
                perf_registry.registry_suite(producer, raw, lambda engine: {}, toolchain)
            self.assertEqual([row[0] for row in producer.rows],
                             ["compile/registry/dev/cold", "compile/registry/release/cold",
                              "compile/registry/release/edit"])
            for key, _path, values, reason in producer.rows:
                self.assertIsNone(reason, f"{key} failed: {reason}")
                self.assertIsNotNone(values)
            self.assertEqual(len(commands), 3)
            for (key, *_), command in zip(producer.rows, commands, strict=True):
                self.assertIn("--libraries", command, key)
                self.assertIn("--image", command, key)
                self.assertIn("Stderr", command, key)
                libraries = Path(command[command.index("--libraries") + 1])
                package = Path(command[command.index("build") + 1])
                image_arg = Path(command[command.index("--image") + 1])
                self.assertEqual(image_arg, std_product, key)
                self.assertEqual(package, libraries / "programs/registry", key)
                self.assertTrue((libraries / "core").is_dir(), key)
                self.assertTrue((libraries / "std").is_dir(), key)
                self.assertTrue((package / "registry_auth/hirsel.hcfg").is_file(), key)
                self.assertTrue((package / "tlog/hirsel.hcfg").is_file(), key)
                if key.endswith("/cold"):
                    self.assertEqual(libraries, perf_registry.ROOT / "core", key)
                else:
                    self.assertNotEqual(libraries, perf_registry.ROOT / "core", key)
                    self.assertEqual((libraries / "core").resolve(), (perf_registry.ROOT / "core/core").resolve())
                    self.assertEqual((libraries / "std").resolve(), (perf_registry.ROOT / "core/std").resolve())
                    self.assertIn('cache_control: "no-cache"',
                                  (libraries / "programs/registry/main.hirsel").read_text())

    def test_compile_registry_linker_pin_passes_wire_validation(self):
        # Perf board #1861: compile/registry kits use the shipping toolchain's
        # bundled ld.lld and record clang=None in kit.json. arm_provenance must
        # still emit a valid 64-hex linker digest accepted by perf_board.wire.
        from perf_suites import arm_provenance, shard_rows
        from perf_board import wire
        from perf_producer import Producer

        commit = "a" * 40
        host = {"class": "i9-13900-p-core-registry", "id": "kiln-registry-fixture",
                "cpu_model": "13th Gen Intel(R) Core(TM) i9-13900", "core_kind": "p-core",
                "kernel": "7.0.0-22-generic", "cpus": {"measure": [4, 6, 12, 14]}, "environment": "c" * 64}
        ticket = {
            "attempt_id": "e3e1579b-6413-42c2-928a-420efc3bbffc",
            "cohort": "e3e1579b-6413-42c2-928a-420efc3bbffc",
            "catalog_revision": "d" * 64, "suite": "compile", "shard": "registry", "commit": commit,
        }
        release = {"compiler_sha256": "1" * 64, "runtime_archive_sha256": "2" * 64}
        staged_ld, tool_ld, clang_digest = "3" * 64, "4" * 64, "5" * 64
        at = "2026-12-02T18:55:04.123764Z"
        values = {"instructions": 1000, "wall": 1.25, "peak_rss": 4096, "compiled_parts": 12}

        for label, files, tools, expected_linker in (
            ("staged toolchain ld.lld", {"toolchain/bin/ld.lld": staged_ld}, {"ld": tool_ld}, staged_ld),
            ("tools ld fallback", {}, {"ld": tool_ld}, tool_ld),
        ):
            with self.subTest(case=label), tempfile.TemporaryDirectory() as temp:
                kit = Path(temp)
                locked = {"suite": "compile", "shard": "registry", "commit": commit, "peers": {},
                          "files": files, "release": release, "tools": tools, "clang": None}
                pins = arm_provenance(kit, locked)("hirsel")
                self.assertEqual(pins["linker"], expected_linker)
                emitted = []
                producer = Producer(ticket, shard_rows("compile", "registry"), kit / "events", host,
                                    "dispatch/fixture/returned/perf-evidence", submit=emitted.append)
                producer.sample("compile/registry/release/cold", "hirsel", pins | {"image": "6" * 64},
                                at, at, "raw/registry-release/cold/qualification.json", values)
                self.assertEqual(len(emitted), 1)
                parsed = wire.event(emitted[0])
                self.assertEqual(parsed["pins"]["linker"], expected_linker)

        with tempfile.TemporaryDirectory() as temp:
            kit = Path(temp)
            base = {"commit": commit, "peers": {}, "files": {}, "release": release, "clang": None}
            for locked in (
                base | {"suite": "compile", "shard": "registry", "tools": {}},
                base | {"suite": "compile", "shard": "main", "tools": {"ld": tool_ld}},
                base | {"suite": "awfy", "shard": None, "tools": {"ld": tool_ld}},
            ):
                with self.assertRaisesRegex(ValueError, "linker digest"):
                    arm_provenance(kit, locked)("hirsel")
            main_locked = base | {"suite": "compile", "shard": "main", "tools": {"ld": tool_ld}, "clang": clang_digest}
            self.assertEqual(arm_provenance(kit, main_locked)("hirsel")["linker"], clang_digest)

    def test_structures_rejects_repeat_checksum_and_preserves_the_metric_boundary(self):
        from perf_language import structures_metrics

        results = [[17, 991, 1]] * 5
        row = {"row": "structures/hashmap/get_hit/full", "metric": "op_wall_ns", "n": 2_000_000,
               "samples": {"hirsel": [101, 39, 79, 31, 50], "rust": [11, 33, 22, 44, 55]},
               "results": {"hirsel": results, "rust": results}, "regions": {"hirsel": [1] * 5, "rust": [1] * 5}}
        self.assertEqual(structures_metrics(row, "hirsel"), {"wall": 50})
        row["results"]["hirsel"] = [[17, 990, 1], *results[1:]]
        with self.assertRaisesRegex(ValueError, "oracle"):
            structures_metrics(row, "rust")

    def test_structures_accepts_each_case_s_own_region_count_and_refuses_any_other(self):
        # S24-F1: hashmap/insert times 2 rounds and unionfind/kruskal_small 20 passes
        # (bench/structures/{hirsel,rust} sources), so a valid run reports that many
        # READY/DONE regions; one region per run refused 14 legitimate rows.
        from perf_language import structures_metrics

        results = [[17, 991, 1]] * 5
        full = {"row": "structures/hashmap/insert/full", "metric": "op_wall_ns", "n": 2_000_000,
                "samples": {"hirsel": [101, 39, 79, 31, 50], "rust": [11, 33, 22, 44, 55]},
                "results": {"hirsel": results, "rust": results}, "regions": {"hirsel": [2] * 5, "rust": [2] * 5}}
        self.assertEqual(structures_metrics(full, "hirsel"), {"wall": 50})
        gated = {"row": "structures/unionfind/kruskal_small/100k", "metric": "instructions:u", "n": 100_000,
                 "hirsel": 700, "rust": 600, "results": {"hirsel": [[17, 991, 1]], "rust": [[17, 991, 1]]},
                 "counters": {arm: {"counter_runtime_ns": 9, "counter_active_percent": 100} for arm in ("hirsel", "rust")},
                 "pmu_times_ns": {arm: [[9, 9]] for arm in ("hirsel", "rust")},
                 "regions": {"hirsel": [20], "rust": [20]}}
        self.assertEqual(structures_metrics(gated, "rust"), {"instructions": 600})
        for row, regions in ((full, [2, 2, 1, 2, 2]), (full, [2] * 4), (gated, [0]), (gated, [21])):
            row["regions"]["hirsel"] = regions
            with self.assertRaisesRegex(ValueError, "READY/DONE"):
                structures_metrics(row, "rust")

    def test_structures_gated_counter_reports_the_pmu_times_the_board_requires(self):
        # A perf stat stand-in with perf's output contract: -o receives the CSV row, and only
        # -v adds the raw "event: value enabled running" line that pmu_times_ns is read from.
        from perf_language import structures

        with tempfile.TemporaryDirectory() as scratch:
            out = Path(scratch)
            perf = out / "perf"
            perf.write_text(r'''#!/usr/bin/env python3
import os, subprocess, sys, threading
args = sys.argv[2:]
command = args[args.index("--") + 1:]
output = args[args.index("-o") + 1]
control, ack = next(a for a in args if a.startswith("--control=fifo:"))[15:].split(",")
def acknowledge():
    with open(control) as requests, open(ack, "w") as replies:
        for _ in requests:
            replies.write("ack\n")
            replies.flush()
threading.Thread(target=acknowledge, daemon=True).start()
code = subprocess.run(command).returncode
with open(output, "w") as csv:
    if "-v" in args[:args.index("--")]:
        csv.write("instructions:u: 9000 700 700\n")
    csv.write("9000,,instructions:u,700,100.00,,\n")
sys.exit(code)
''')
            perf.chmod(0o755)
            child = out / "child.py"
            child.write_text("import os, sys\ngate = os.open(sys.argv[1], os.O_RDONLY)\n"
                             "print('READY', flush=True); os.read(gate, 1)\n"
                             "print('DONE 5', flush=True); os.read(gate, 1)\nprint('RESULT 1 2 3')\n")
            sample = structures.gated(out, [sys.executable, child, out / "gate"], str(perf), out / "work",
                                      counter_times=True)
        self.assertEqual(sample["pmu_times_ns"], [[700, 700]])
        self.assertTrue(receipt.counter_ready({"pmu_times_ns": {"instructions:u": sample["pmu_times_ns"]}},
                                              "instructions:u"))


if __name__ == "__main__":
    unittest.main()
