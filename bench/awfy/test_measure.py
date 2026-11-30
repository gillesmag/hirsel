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
import board_baseline
from board import (EXPECTED, Board, board_counters, board_rows, board_structures, measurement_slot, place_density,
                   rebaseline, receipt)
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

            def compile_image(command, **kwargs):
                Path(command[command.index("-o") + 1]).write_bytes(b"image")
                return subprocess.CompletedProcess(command, 0, stdout=b"{}")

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

class BoardCompletion(unittest.TestCase):
    def test_receipt_requires_every_row_and_side(self):
        with tempfile.TemporaryDirectory() as temp, redirect_stdout(io.StringIO()):
            out = Path(temp)
            for omit_edit, sample_status, missing_s4, exit_code in (
                (True, "ok", None, 1),
                (False, "missing-counter", None, 1),
                (False, "ok", "durable/retry", 1),
                (False, "ok", None, 0),
            ):
                with self.subTest(omit_edit=omit_edit, sample_status=sample_status, missing_s4=missing_s4):
                    board = self.board_fixture(out, omit_edit, sample_status, missing_s4)
                    self.assertEqual(board.finish(), exit_code)
                    report = json.loads((out / "board.json").read_text())
                    self.assertEqual(report["complete"], exit_code == 0)
                    edit = next(row for row in report["expected_rows"]
                                if (row["goal"], row["row"]) == ("Compile", "LangArena edit"))
                    status = "missing" if omit_edit else "failed" if sample_status != "ok" else "ok"
                    self.assertEqual(edit["status"], status)

    def test_incomplete_board_still_compares_present_rows(self):
        with tempfile.TemporaryDirectory() as temp, redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
            previous = Path(temp) / "previous"
            previous.mkdir()
            self.assertEqual(self.board_fixture(previous).finish(), 0)
            current = Path(temp) / "current"
            current.mkdir()
            board = self.board_fixture(current, omit_edit=True)
            rows = {row["key"]: row for row in board.report["instruction_receipt"]["rows"]}
            rows["awfy/Bounce"]["sample"]["instructions"] = 200
            for row in rows.values():  # A nightly measures a new, verified compiler build.
                row.update(compiler_sha256="9" * 64, manifest_sha256="8" * 64)
                row["build_record"] = {"accepted": True, "linked": True, "flags": row["flags"], **{
                    field: row[field] for field in (*receipt.CANDIDATE_HASHES, "manifest_sha256")}}
            baseline = json.loads((previous / "board.json").read_text())
            for row in baseline["instruction_receipt"]["rows"]:
                row["manifest_sha256"] = "8" * 64
                row["build_record"] = {"accepted": True, "linked": True, "flags": row["flags"], **{
                    field: row[field] for field in (*receipt.CANDIDATE_HASHES, "manifest_sha256")}}
            (previous / "board.json").write_text(json.dumps(baseline))
            self.assertEqual(board.finish(previous / "board.json"), 3)
            self.assertFalse(board.report["complete"])
            details = board.report["instruction_comparison"]["details"]
            self.assertIn("compile/LangArena edit MISSING (not measured on this board)", details)
            self.assertTrue(any(line.startswith("awfy/Bounce") and line.endswith(" FAIL") for line in details))

    def test_stage_over_budget_is_a_missing_row_with_its_reason(self):
        with tempfile.TemporaryDirectory() as temp, redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
            out = Path(temp)
            board = self.board_fixture(out)
            board.report["rows"] = [row for row in board.report["rows"] if row["goal"] != board_counters.TMPFS_STORE]
            pid_file = out / "grandchild.pid"
            hung = ["sh", "-c", f"sleep 300 & echo $! > {pid_file}; wait"]
            started = time.monotonic()
            board.attempt("Store VM counters", subprocess.run, hung, budget=1, goals=(board_counters.TMPFS_STORE,))
            self.assertLess(time.monotonic() - started, 30)
            self.assertFalse(Path(f"/proc/{pid_file.read_text().strip()}").exists())
            self.assertNotEqual(board.finish(), 0)
            report = json.loads((out / "board.json").read_text())
            self.assertIn("over its 1 s budget", report["failures"]["Store VM counters"])
            self.assertTrue(all(row["status"] == "missing" for row in report["expected_rows"]
                                if row["goal"] == board_counters.TMPFS_STORE))
            self.assertIn("Store phases (tmpfs)/dev/R4/i0: missing (Store VM counters: over its 1 s budget)",
                          (out / "board.md").read_text())

    def test_store_tiers_run_without_the_toolchain_and_it_is_not_rebuilt(self):
        with tempfile.TemporaryDirectory() as temp, redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
            board = Board(Path(temp), "abcd1234" * 5)
            stages = ("rtp_row", "media_rows", "store_rows", "store_vm_rows", "multicore_rows", "registry_rows",
                      "churn_row")
            ran = []
            with patch.multiple(board_counters, **{name: (lambda name: lambda *_: ran.append(name))(name)
                                                   for name in stages}), \
                    patch.object(subprocess, "run", side_effect=AssertionError("rebuilt the toolchain")):
                board_counters.collect(board, Path(temp) / "toolchain.json", {}, None)
            self.assertIn("store_rows", ran)
            self.assertIn("store_vm_rows", ran)
            self.assertNotIn("registry_rows", ran)
            for goal in ("Registry release", "Registry dev"):
                self.assertIn("its build failed", board.report["missing_reasons"][goal])

    def test_refused_row_does_not_hide_a_regression(self):
        with tempfile.TemporaryDirectory() as temp, redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
            previous = Path(temp) / "previous"
            previous.mkdir()
            self.assertEqual(self.board_fixture(previous).finish(), 0)
            current = Path(temp) / "current"
            current.mkdir()
            board = self.board_fixture(current)
            rows = {row["key"]: row for row in board.report["instruction_receipt"]["rows"]}
            rows["awfy/Bounce"]["sample"]["instructions"] = 200
            rows["awfy/CD"]["argv"] = ["./other"]
            self.assertEqual(board.finish(previous / "board.json"), 3)
            comparison = board.report["instruction_comparison"]
            self.assertTrue(any(line.startswith("awfy/Bounce") and line.endswith(" FAIL")
                                for line in comparison["details"]))
            self.assertTrue(any(line.startswith("awfy/CD REFUSED") for line in comparison["details"]))

    def test_flag_only_change_with_the_same_artifact_is_gated(self):
        with tempfile.TemporaryDirectory() as temp, redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
            previous = Path(temp) / "previous"
            previous.mkdir()
            self.assertEqual(self.board_fixture(previous).finish(), 0)
            baseline = json.loads((previous / "board.json").read_text())
            current = Path(temp) / "current"
            current.mkdir()
            board = self.board_fixture(current)
            for side in (baseline, board.report):  # The other rows measure a new, verified compiler build.
                for row in side["instruction_receipt"]["rows"]:
                    if side is board.report and row["key"] != "awfy/Bounce":
                        row["compiler_sha256"] = "9" * 64
                    row["manifest_sha256"] = "8" * 64
                    row["build_record"] = {"accepted": True, "linked": True, "flags": row["flags"], **{
                        field: row[field] for field in (*receipt.CANDIDATE_HASHES, "manifest_sha256")}}
            (previous / "board.json").write_text(json.dumps(baseline))
            bounce = next(row for row in board.report["instruction_receipt"]["rows"] if row["key"] == "awfy/Bounce")
            bounce["flags"] = [*bounce["flags"], "--set", "build.root_limit=67108864"]
            bounce["build_record"]["flags"] = bounce["flags"]
            bounce["sample"]["instructions"] = 136  # +10.6% over the fixture's 123.
            self.assertEqual(board.finish(previous / "board.json"), 3)
            details = board.report["instruction_comparison"]["details"]
            self.assertIn("awfy/Bounce 123 -> 136 (+10.569%) FAIL", details)
            self.assertFalse(any("REFUSED" in line for line in details), details)

    def test_rebaseline_accepts_identity_only_refusals(self):
        with tempfile.TemporaryDirectory() as temp, redirect_stdout(io.StringIO()) as output:
            run = Path(temp) / "runs/candidate"
            path = run / "board/board.json"
            path.parent.mkdir(parents=True)
            base = Path(temp) / ".local/share/hirsel-board"
            base.mkdir(parents=True)
            previous = base / "last-complete.json"
            previous.symlink_to(base / "previous.json")
            report = self.board_fixture(path.parent).report | {
                "complete": True,
                "exit_status": 2,
                "instruction_comparison": {"status": "Refused", "details": [
                    "awfy/Bounce REFUSED (identity differs: awfy/Bounce: image_sha256, affinity)",
                    "awfy/CD REFUSED (identity differs: awfy/CD: image_sha256, argv, affinity)",
                    "awfy/Json 1,000 -> 1,002 (+0.200%)",
                ]},
                "size_comparison": ["hirsel 2,048 -> 2,048 B (+0 B)"],
                "checkbox_comparison": ["memory-subscribed, 64 clients/hirsel 64.00 -> 64.00 B/session (+0.000%)"],
            }

            with patch.object(Path, "home", return_value=Path(temp)):
                for defect in ("incomplete", "failed measurement", "other instruction refusal",
                               "instruction regression", "size regression", "size refusal", "checkbox refusal"):
                    with self.subTest(defect=defect):
                        bad = deepcopy(report)
                        if defect == "incomplete":
                            bad["complete"] = False
                        elif defect == "failed measurement":
                            bad["rows"][0]["status"] = "failed"
                        elif defect == "other instruction refusal":
                            bad["instruction_comparison"]["details"].append("awfy/Json REFUSED (inactive-counter)")
                        elif defect == "instruction regression":
                            bad["instruction_comparison"]["details"][-1] = "awfy/Json 1,000 -> 1,030 (+3.000%) FAIL"
                        elif defect == "size regression":
                            bad["size_comparison"] = ["hirsel 2,048 -> 4,096 B (+2,048 B) FAIL"]
                        elif defect == "size refusal":
                            bad["size_comparison"] = ["REFUSED (hirsel lacks a verified size sample)"]
                        elif defect == "checkbox refusal":
                            bad["checkbox_comparison"].append("REFUSED (incomplete checkbox sample)")
                        path.write_text(json.dumps(bad))
                        with self.assertRaises(ValueError):
                            rebaseline(run)
                        self.assertEqual(previous.readlink(), base / "previous.json")

                path.write_text(json.dumps(report))
                self.assertEqual(rebaseline(run), 0)
                snapshot = base / "baselines" / f"{report['commit']}.json"
                self.assertEqual(previous.resolve(), snapshot)
                self.assertFalse(snapshot.is_symlink())
                self.assertEqual(snapshot.read_bytes(), path.read_bytes())
                self.assertIn("measurement identity changed: affinity, argv, image_sha256", output.getvalue())

                report["instruction_comparison"] = {"status": board_baseline.COMPARISON_PASSED, "details": [
                    "awfy/Json 1,000 -> 1,002 (+0.200%)",
                ]}
                report["size_comparison"] = ["REFUSED (size identity differs: strip_flags)"]
                before = snapshot.read_bytes()
                stat = snapshot.stat()
                path.write_text(json.dumps(report))
                self.assertEqual(snapshot.read_bytes(), before)
                self.assertEqual(rebaseline(run), 0)
                self.assertIn("measurement identity changed: strip_flags", output.getvalue())
                with self.assertRaisesRegex(ValueError, "baseline changed"):
                    rebaseline(run, base, snapshot, f"{stat.st_dev}:{stat.st_ino}")

    def board_fixture(self, out, omit_edit=False, sample_status="ok", missing_s4=None):
        board = Board(out, "abcd1234" * 5)
        evidence = out / "s4.json"
        evidence.write_text(json.dumps({name: {"status": "ok", "counts": counts}
                                        for name, counts in board_rows.S4_COUNTS.items() if name != missing_s4}))
        board.ingest_s4(evidence)
        structures = out / "structures.json"
        structures.write_text(json.dumps(self.structures_evidence()))
        board_structures.ingest(board, structures)
        board.report["counter_identity"] = {"cpu_model": "fixture"}
        board.report["size_measurement"] = {
            "strip_version": "GNU strip 2.42", "strip_flags": ["--strip-all"],
            "verified_workloads": sorted(awfy_measure.EXPECTED["AWFY original"]),
            "pins": board.report["pins"],
        }
        suites = {goal: suite for suite, goal in awfy_measure.SUITES.items()}
        for goal, names in EXPECTED.items():
            if goal in ("S4", board_structures.GOAL):
                continue
            for name in names:
                if name == "LangArena edit" and omit_edit:
                    continue
                if goal in board_counters.EXPECTED:
                    starting = dict.fromkeys(board_counters.RESOURCES, 4)
                    values = {"allocations_per_packet": 0, "instructions_per_packet": 100,
                              "instructions": 100, "peak_rss_kib": 100, "seconds": 1,
                              board_counters.PER_COMMIT: 100, "wall_seconds": 1, "kernel_instructions": 100,
                              "work/compiled_parts": 1, "starting": starting, **starting}
                    board_counters.add(board, goal, name, values)
                    continue
                sides = ("hirsel", "rust") if goal in ("Compile", "Checkbox") else awfy_measure.SIDES
                fields, values = self.sample(goal, name)
                samples = {side: {"status": "ok", **values} for side in sides}
                if name == "LangArena edit":
                    samples["rust"]["status"] = sample_status
                if goal in suites:
                    suite = suites[goal]
                    mode = name.split()[-1] if suite == "compile" else "release"
                    board.report["instruction_receipt"]["rows"].append({
                        "key": f"{suite}/{name}", "suite": suite, "mode": mode,
                        "flags": ["--release"], "argv": ["./sample"],
                        "affinity": [10], "compiler_sha256": "a" * 64,
                        "runtime_archive_sha256": "b" * 64, "fixture_sha256": "c" * 64,
                        "clang_sha256": "2" * 64,
                        "std_sha256": "d" * 64, "workload_sources_sha256": "e" * 64,
                        "image_sha256": "f" * 64,
                        "fixture_files": {"fixture.json": "c" * 64},
                        "marker": "verified\n", "stdout": "verified\n",
                        "sample": samples["hirsel"],
                    })
                board.row(goal, name, samples, fields)
        return board

    @staticmethod
    def structures_evidence(changes=None):
        """bench/structures measure output with every row present: Hirsel 1,000 per gated value."""
        rows = []
        for name in board_structures.ROWS:
            hirsel, rust = (changes or {}).get(name, 1000), 900
            row = {"row": f"structures/{name}", "hirsel": hirsel, "rust": rust, "checksum_equal": True}
            if name.endswith("/100k"):
                row |= {"metric": "instructions:u", "counters": {
                    arm: {"counter_runtime_ns": 5000, "counter_active_percent": 100.0} for arm in ("hirsel", "rust")}}
            elif name.endswith("/full"):
                row |= {"metric": "op_wall_ns", "n": 2_000_000, "samples": {"hirsel": [hirsel], "rust": [rust]}}
            else:
                row |= {"metric": "bytes_per_entry", "n": 2_000_000, "detail": {
                    arm: {"bytes": 1, "entries": 1} for arm in ("hirsel", "rust")}}
            rows.append(row)
        return {"environment": {"cpu": "fixture"}, "rows": rows}

    def test_structures_gate_instructions_and_layout_but_never_full_wall_rows(self):
        with tempfile.TemporaryDirectory() as directory, redirect_stdout(io.StringIO()):
            root = Path(directory)
            (root / "base").mkdir()
            base = self.board_fixture(root / "base")
            base.report["complete"] = True
            (root / "base/board.json").write_text(json.dumps(base.report))
            for changes, failed in (
                # The full wall rows doubling is a trend for the history detector, never a gate.
                ({"hashmap/get_hit/full": 2000, "heap/merge/full": 2000}, set()),
                ({"hashmap/get_hit/100k": 1020, "btree/layout": 1000}, set()),
                ({"hashmap/get_hit/100k": 1021, "btree/layout": 1000.5, "unionfind/kruskal_small/full": 9000},
                 {("hashmap/get_hit/100k", "instructions"), ("btree/layout", "bytes_per_entry")}),
            ):
                with self.subTest(changes=changes):
                    out = root / str(len(list(root.iterdir())))
                    out.mkdir()
                    board = self.board_fixture(out)
                    board.report["rows"] = [row for row in board.report["rows"] if row["goal"] != board_structures.GOAL]
                    (out / "changed.json").write_text(json.dumps(self.structures_evidence(changes)))
                    board_structures.ingest(board, out / "changed.json")
                    self.assertEqual(board_structures.finish(board.report, root / "base/board.json", None), 3 if failed else 0)
                    gates = board.report["structures_comparison"]
                    self.assertEqual({(gate["row"], gate["metric"]) for gate in gates if gate["status"] == "fail"}, failed)
                    self.assertFalse(any(gate["row"].endswith("/full") for gate in gates))

    def test_lookup_instruction_ceiling_uses_the_measured_rust_peer(self):
        for name in ("hashmap/get_hit/100k", "hashmap/get_miss/100k"):
            for value, previous, status in ((1150, None, "pass"), (1151, None, "fail"),
                                            (1151, 1200, "fail"), (1100, 1000, "fail")):
                with self.subTest(name=name, value=value, previous=previous):
                    report = {"rows": [{"goal": "Structures", "row": name, "status": "ok",
                                        "metrics": ["instructions"], "samples": {
                                            "hirsel": {"instructions": value}, "rust": {"instructions": 1000}}}]}
                    history = {(name, "instructions"): previous}
                    gate, = board_structures.compare(report, history=history)
                    self.assertEqual(gate["status"], status)

    @staticmethod
    def sample(goal, name):
        if goal == "Size":
            return ("bytes",), {"bytes": 2048, "image_sha256": "d" * 64, "binary_sha256": "e" * 64}
        if goal == "Checkbox":
            if name.startswith("converge"):
                return ("toggles_per_second",), {"toggles_per_second": 450}
            return ("server_rss_bytes",), {"server_rss_bytes": 4096, "connections": 64}
        return ("instructions", "cycles"), {
            "instructions": 123, "cycles": 99, "verified": True, "max_rss_kib": "1000",
            "pmu_times_ns": {event: [[100, 100]] for event in ("instructions:u", "cycles:u")},
        }

    def test_checkbox_rss_subtracts_startup_idle_before_session_division(self):
        idle, loaded = 8 * 1024**2, 12 * 1024**2
        sample = session_rss_sample({"status": "ok", "server_rss_bytes": loaded, "connections": 64}, idle)
        self.assertEqual(sample["server_idle_rss_bytes"], idle)
        self.assertEqual(sample["server_loaded_rss_bytes"], loaded)
        self.assertEqual(int(checkbox_value(sample, "server_rss_bytes")), (loaded - idle) // 64)

    def test_counter_limits_and_zero_idle_baseline(self):
        with tempfile.TemporaryDirectory() as directory:
            baseline = self.board_fixture(Path(directory)).report
            current = deepcopy(baseline)
            candidates = {(row["goal"], row["row"]): row["samples"]["hirsel"] for row in current["rows"]}
            candidates["RTP", "parse/rewrite"].update(allocations_per_packet=0.000001, instructions_per_packet=102)
            candidates["Registry dev", "cold"].update(peak_rss_kib=2 * 1024 * 1024 + 1)
            candidates["Registry release", "cold"].update(instructions=103, peak_rss_kib=105, seconds=99)
            candidates["Registry release", "edit"].update(peak_rss_kib=106, **{"work/compiled_parts": 99})
            candidates[board_counters.CHURN, board_counters.CHURN_ROW]["launcher_fds"] += 1
            gates = {(gate["goal"], gate["row"], gate["metric"]): gate["status"]
                     for gate in board_counters.compare(current, baseline)}
            self.assertEqual(gates["RTP", "parse/rewrite", "instructions_per_packet"], "pass")
            self.assertEqual(gates["Registry release", "cold", "peak_rss_kib"], "pass")
            self.assertEqual({key for key, state in gates.items() if state == "fail"}, {
                ("RTP", "parse/rewrite", "allocations_per_packet"),
                ("Registry release", "cold", "instructions"), ("Registry release", "edit", "peak_rss_kib"),
                ("Registry dev", "cold", "peak_rss_kib"),
                (board_counters.CHURN, board_counters.CHURN_ROW, "launcher_fds"),
            })
            self.assertFalse(any(metric.startswith("work/") for _, _, metric in gates))
            baseline["rows"] = [row for row in baseline["rows"] if row["goal"] != "Registry dev"]
            with self.assertRaisesRegex(ValueError, "different workload"):
                board_counters.compare(current, baseline)
            baseline["expected_rows"] = [row for row in baseline["expected_rows"] if row["goal"] != "Registry dev"]
            dev = [gate for gate in board_counters.compare(current, baseline) if gate["goal"] == "Registry dev"]
            self.assertEqual(next(gate["status"] for gate in dev if gate["metric"] == "peak_rss_kib"), "fail")
            for key in ("rows", "expected_rows"):
                baseline[key] = [row for row in baseline[key] if row["goal"] != "Registry release"]
            with self.assertRaisesRegex(ValueError, "different workload"):
                board_counters.compare(current, baseline)
        density = json.loads(place_density.BASELINE.read_text())
        current = deepcopy(density)
        for rate, failed in ((0.1, False), (0.1001, True)):
            current["metrics"]["idle_instructions_per_second"] = rate
            self.assertEqual(list(place_density.compare(current, density))[-1][0], failed)

    def test_fixed_time_r5_is_gated_per_commit_from_its_done_count(self):
        # R5 commits for 10 s, so a faster store does more commits and more instructions in total.
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            reports = {}
            for name, instructions, commits in (("base", 6_400_000, 640), ("faster", 12_800_000, 1280),
                                                ("costlier", 13_107_200, 1280)):
                (root / name).mkdir()
                board = self.board_fixture(root / name)
                board.report["rows"] = [row for row in board.report["rows"]
                                        if (row["goal"], row["row"]) != (board_counters.TMPFS_STORE, "dev/R5/i0")]
                board_counters.store_samples(board, root / name / "store", board_counters.TMPFS_STORE, [{
                    "profile": "dev", "workload": "R5", "indexes": 0, "complete": True, "censored": None,
                    "instruction_active_percent": 100, "instructions": instructions,
                    "done_result": commits, "wall_ns": 10_000_000_000, "counts": {}, "active": {}}])
                reports[name] = board.report
            for name, value, status in (("faster", 10_000, "pass"), ("costlier", 10_240, "fail")):
                gate, = (gate for gate in board_counters.compare(reports[name], reports["base"])
                         if (gate["goal"], gate["row"]) == (board_counters.TMPFS_STORE, "dev/R5/i0"))
                self.assertEqual((gate["metric"], gate["value"], gate["status"]),
                                 (board_counters.PER_COMMIT, value, status))

    def test_counter_row_with_history_but_no_baseline_is_gated(self):
        with tempfile.TemporaryDirectory() as directory, redirect_stdout(io.StringIO()):
            base = Path(directory)
            run = base / "runs/20261128T031502Z-earlier"
            (run / "board").mkdir(parents=True)
            earlier = self.board_fixture(run / "board")
            earlier.report["commit"] = "1234abcd" * 5
            earlier.finish()
            subprocess.run([sys.executable, build.ROOT / "tools/board-history.py", "append", "--base", base, run],
                           check=True)
            (base / "current").mkdir()
            board = self.board_fixture(base / "current")
            rows = {(row["goal"], row["row"]): row["samples"]["hirsel"] for row in board.report["rows"]}
            rows["Memory Store", "dev/R1"]["instructions"] = 1000
            self.assertEqual(board.finish(history=base / "history.sqlite"), 3)
            failed = {(gate["goal"], gate["row"], gate["metric"])
                      for gate in board.report["counter_comparison"] if gate["status"] == "fail"}
            self.assertEqual(failed, {("Memory Store", "dev/R1", "instructions")})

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
        self.assertEqual(aggregate["coverage"], {"rust": (72, 72), "goose": (72, 72)})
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
                self.assertEqual(aggregate["coverage"], {"rust": (71, 72), "goose": (72, 72)})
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
                                  ("GNU strip (GNU Binutils) 2.45", [])):
                with self.subTest(version=version):
                    producer = Mock()
                    producer.failed = []
                    names = ("hirsel", "rust", "goose")
                    values = [514080, 400204, 80116]
                    fake = {"strip_version": version, "strip_flags": ["--strip-all", "-R", ".comment"],
                            "verified_workloads": list(EXPECTED["AWFY original"]),
                            "images": {arm: {"bytes": size} for arm, size in zip(names, values, strict=True)}}
                    with (patch.object(awfy_measure, "size_board", return_value=fake),
                          patch("perf_language.sibling_cpus", return_value=[])):
                        size_suite(producer, out, out, lambda *args: {}, out, "a" * 64)
                    self.assertEqual([call.args[-1]["stripped_bytes"] for call in producer.sample.call_args_list],
                                     want)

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
                ("registry", {2, 4, 6, 8}, "bazelbox-03", ["registry"]),
            ):
                with self.subTest(shard=shard):
                    observed = []
                    ticket = {"suite": "compile", "shard": shard}
                    producer = Producer()
                    producer.ticket = ticket
                    host = {"id": owner}
                    request = {"ticket": ticket, "host": host, "measurement_cpu": 2, "affinity": sorted(cpus),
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


if __name__ == "__main__":
    unittest.main()
