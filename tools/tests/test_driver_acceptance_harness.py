#!/usr/bin/env python3
"""Synthetic harness self-tests for G-161 Hirsel Drivers acceptance scaffolding.

NOTE — Honest Accounting:
  Every test in this file is a **synthetic harness self-test** validating the
  Case 1 stripped-core input/read inventory helpers, Mandatory Removal Audit
  scanner (17 rules), and DRV-7 alternating paired cost engine in isolation.
  These tests are NEVER counted as product acceptance checks (`0/8` product
  cases run until Compiler's integrated driver candidate exists).
"""

from __future__ import annotations

import os
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/tests"))

import driver_acceptance_harness as harness  # noqa: E402


class StrippedCoreInventoryTests(unittest.TestCase):
    def test_materialize_stripped_core_tree_excludes_forbidden_and_is_deterministic(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            src = base / "repo"
            files = {
                "Cargo.toml": "[workspace]\n",
                "core/core/lib.hirsel": "pub fn id(x: u64) -> u64 { x }\n",
                "core/std/lib.hirsel": "pub fn ok() -> u64 { 1u64 }\n",
                "crates/hirsel-cli/src/main.rs": "fn main() {}\n",
                # Forbidden files that MUST NOT enter the stripped tree:
                "core/programs/runner/runner.hirsel": "// forbidden runner\n",
                "core/programs/store/store.hirsel": "// forbidden store\n",
                "crates/hirsel-sdk/src/lib.rs": "// forbidden sdk\n",
                "crates/hirsel-runner-host/src/lib.rs": "// forbidden runner crate\n",
                "core-packages/store-1.hpkg": "binary-archive",
                "provider-archives/custom-provider-1.hpkg": "binary-archive",
                "object-cache/unit.o": "obj",
                "installed-images/live.img": "img",
                # Non-allowlisted neutral file:
                "unrelated/notes.txt": "ignored\n",
            }
            for rel, body in files.items():
                path = src / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(body, encoding="utf-8")

            dst_a = base / "stripped_a"
            dst_b = base / "stripped_b"
            m_a = harness.materialize_stripped_core_tree(src, dst_a)
            m_b = harness.materialize_stripped_core_tree(src, dst_b)

            self.assertEqual(m_a.tree_digest, m_b.tree_digest)
            copied = [rec.relpath for rec in m_a.files]
            self.assertEqual(
                copied,
                [
                    "Cargo.toml",
                    "core/core/lib.hirsel",
                    "core/std/lib.hirsel",
                    "crates/hirsel-cli/src/main.rs",
                ],
            )
            self.assertGreaterEqual(len(m_a.excluded_forbidden), 6)
            for rel in copied:
                self.assertIsNone(harness.match_forbidden_core_path(rel))

            # Symlink escape outside src_root must fail closed.
            outside = base / "outside.rs"
            outside.write_text("pub fn leak() {}\n", encoding="utf-8")
            os.symlink(outside, src / "crates/hirsel-cli/src/escape.rs")
            with self.assertRaises(ValueError):
                harness.materialize_stripped_core_tree(src, base / "stripped_escape")

    def test_strace_parser_catches_failed_enoent_lookups_and_live_trace(self):
        synthetic_trace = "\n".join(
            [
                '1001 openat(AT_FDCWD, "/tmp/stripped/core/std/lib.hirsel", O_RDONLY) = 3',
                '1001 statx(AT_FDCWD, "/tmp/stripped/core/programs/runner/runner.hirsel", AT_STATX_SYNC_AS_STAT, STATX_ALL, 0x7fff) = -1 ENOENT (No such file or directory)',
                '[pid 1002] openat(AT_FDCWD, "/tmp/stripped/core-packages/store-1.hpkg", O_RDONLY) = -1 ENOENT (No such file or directory)',
                '1001 access("/tmp/stripped/installed-images/host.img", R_OK) = 0',
            ]
        )
        records = harness.parse_strace_file_lookups(synthetic_trace)
        self.assertEqual(len(records), 4)
        report = harness.audit_file_reads(records)
        self.assertFalse(report.ok)
        self.assertEqual(report.total_lookups, 4)
        self.assertEqual(report.failed_lookups, 2)
        rules = {v.rule for v in report.violations}
        self.assertEqual(
            rules,
            {"runner_source_or_crate", "provider_archive", "installed_images"},
        )
        # Specifically verify ENOENT failed lookups were flagged.
        enoent_paths = [v.path for v in report.violations if not v.succeeded and v.errno == "ENOENT"]
        self.assertEqual(len(enoent_paths), 2)

        if shutil.which("strace"):
            with tempfile.TemporaryDirectory() as tmp:
                missing_forbidden = Path(tmp) / "core/programs/store/missing.hirsel"
                proc, live_report = harness.trace_command_file_reads(
                    [
                        sys.executable,
                        "-c",
                        f"import os; os.path.exists({str(missing_forbidden)!r})",
                    ]
                )
                self.assertEqual(proc.returncode, 0)
                self.assertFalse(live_report.ok)
                self.assertTrue(
                    any(
                        v.rule == "store_source_or_crate" and not v.succeeded and v.errno == "ENOENT"
                        for v in live_report.violations
                    ),
                    live_report.violations,
                )

    def test_compare_core_executable_hashes(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            a_bin = base / "stripped/hirsel"
            b_bin = base / "full/hirsel"
            a_bin.parent.mkdir()
            b_bin.parent.mkdir()
            a_bin.write_bytes(b"\x7fELF-core-binary-v1")
            b_bin.write_bytes(b"\x7fELF-core-binary-v1")

            ok_cmp = harness.compare_core_executable_hashes({"hirsel": a_bin}, {"hirsel": b_bin})
            self.assertTrue(ok_cmp.ok)
            self.assertEqual(ok_cmp.matched, ("hirsel",))

            b_bin.write_bytes(b"\x7fELF-core-binary-v2-drift")
            bad_cmp = harness.compare_core_executable_hashes({"hirsel": a_bin}, {"hirsel": b_bin})
            self.assertFalse(bad_cmp.ok)
            self.assertIn("hirsel", bad_cmp.mismatched)


class MandatoryRemovalAuditScannerTests(unittest.TestCase):
    def test_scanner_fires_on_all_17_rules_and_passes_on_clean_tree(self):
        self.assertEqual(len(harness.MANDATORY_REMOVAL_RULES), 17)
        with tempfile.TemporaryDirectory() as tmp:
            dirty = Path(tmp) / "dirty"
            samples = {
                "crates/hirsel-code-admission/src/placement.rs": "pub fn adapter_identity() {}\n",
                "crates/hirsel-core-front/src/body/pack_activation.rs": "pub struct PackActivation;\n",
                "crates/hirsel-core-driver/src/program_exports.rs": "struct PlaceSelection;\n",
                "crates/hirsel-core-front/src/body/pack_witness.rs": "fn pack_outputs_admitted() {}\n",
                "crates/hirsel-core-ir/src/ir/runtime_types/binding.rs": "RtOp::RunnerCompute { }\n",
                "crates/hirsel-core-driver/src/code_admission/operation_tags.rs": "RtOp::RunnerQuery\n",
                "crates/hirsel-core-driver/src/native_entry.rs": "let _ = serving_selection;\n",
                "crates/hirsel-core-driver/src/native_module/activation.rs": "fn collect_activations() {}\n",
                "crates/hirsel-core-driver/src/place_image.rs": "pub fn evaluate_packed_describe() {}\n",
                "crates/hirsel-mod/src/lib.rs": "let _ = ExportRole::Replay;\n",
                "crates/hirsel-config-schema/schemas/pkg_v1.hirsel": (
                    "pub type Place: codec { n_place: Option[u64] }\n"
                    "pub type Role: codec = Replay | Publish\n"
                ),
                "crates/hirsel-core-driver/src/validation.rs": "let _ = n_place;\n",
                "crates/hirsel-core-ids/src/launch.rs": "pub const DESCRIBE_VERSION: u32 = 13;\n",
                "crates/hirsel-core-front/src/constants/event_limits.rs": "fn check_all_event_limits() {}\n",
                "crates/hirsel-core-driver/src/sdk_place.rs": "pub fn check_for_sdk() {}\n",
                "crates/hirsel-cli/src/place_starter/main.hirsel": "runner.launch_factory()\n",
                "crates/hirsel-core-front/src/body/sequence_forms.rs": "fn written_mismatch() -> bool { false }\n",
            }
            for rel, body in samples.items():
                path = dirty / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(body, encoding="utf-8")

            report = harness.scan_driver_removals(dirty)
            self.assertFalse(report["clean"])
            self.assertEqual(report["rule_count"], 17)
            self.assertEqual(report["failed_rule_count"], 17)
            for rule in harness.MANDATORY_REMOVAL_RULES:
                self.assertFalse(report["rules"][rule.rule_id]["clean"], rule.rule_id)

            # Clean post-switch synthetic tree must pass every rule.
            clean = Path(tmp) / "clean"
            clean_files = {
                "crates/hirsel-core-driver/src/program_exports.rs": "pub struct GenericExport;\n",
                "crates/hirsel-config-schema/schemas/pkg_v1.hirsel": (
                    "pub type Export: codec { call: CallKind, function: String }\n"
                ),
                "crates/hirsel-core-front/src/body/sequence_forms.rs": "fn check_fit() -> bool { true }\n",
            }
            for rel, body in clean_files.items():
                path = clean / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(body, encoding="utf-8")

            clean_report = harness.scan_driver_removals(clean)
            self.assertTrue(clean_report["clean"], clean_report)
            self.assertEqual(clean_report["failed_rule_count"], 0)

    def test_scanner_fires_on_current_pre_switch_repository(self):
        report = harness.scan_driver_removals(ROOT)
        self.assertFalse(report["clean"])
        # All baseline legacy files cited in HIRSEL-DRIVER-DELIVERY.md exist pre-switch.
        for expected_rule in (
            "factory_scrape",
            "registry_recognition",
            "same_package_rule",
            "private_module_exceptions",
            "runner_operations",
            "event_scan",
            "sdk_source_synthesis",
            "dedicated_place_linker",
            "manifest_place_sizing_roles",
            "launch_constants_codecs",
        ):
            self.assertFalse(report["rules"][expected_rule]["clean"], expected_rule)
        # Heuristic mismatch guessing (`fn written_mismatch`) is already removed on main.
        self.assertTrue(
            report["rules"]["heuristic_mismatch_guessing"]["clean"],
            "heuristic_mismatch_guessing",
        )


class Drv7PairedCostHarnessTests(unittest.TestCase):
    def test_alternating_schedule_balance_30_cold_and_100_warm(self):
        cold_sched = harness.alternating_pair_schedule(harness.COLD_MIN_PAIRS)
        self.assertEqual(len(cold_sched), 30)
        self.assertEqual(sum(1 for _, a, b in cold_sched if (a, b) == ("A", "B")), 15)
        self.assertEqual(sum(1 for _, a, b in cold_sched if (a, b) == ("B", "A")), 15)
        for i in range(1, len(cold_sched)):
            self.assertNotEqual(cold_sched[i][1], cold_sched[i - 1][1])

        warm_sched = harness.alternating_pair_schedule(harness.WARM_MIN_PAIRS)
        self.assertEqual(len(warm_sched), 100)
        self.assertEqual(sum(1 for _, a, b in warm_sched if (a, b) == ("A", "B")), 50)
        self.assertEqual(sum(1 for _, a, b in warm_sched if (a, b) == ("B", "A")), 50)

        events: list[tuple[int, str]] = []

        def ctrl(idx: int) -> harness.ScenarioMetrics:
            events.append((idx, "A"))
            return harness.ScenarioMetrics(1_000_000.0, 5_000_000.0, 64_000.0)

        def cand(idx: int) -> harness.ScenarioMetrics:
            events.append((idx, "B"))
            return harness.ScenarioMetrics(1_005_000.0, 5_010_000.0, 64_200.0)

        run = harness.run_paired_scenario("processor/cold", "cold", ctrl, cand)
        self.assertEqual(len(run.pairs), 30)
        self.assertEqual(events[:4], [(0, "A"), (0, "B"), (1, "B"), (1, "A")])

    def test_paired_upper_bound_math_pass_regression_noise_and_incomplete(self):
        # 1. Passing cold run (+0.5% tight pairs -> 95% UCB well below 2%).
        cold_pass_run = harness.run_paired_scenario(
            "cli/cold",
            "cold",
            lambda i: harness.ScenarioMetrics(1000.0 + (i % 5), 2000.0 + (i % 5), 100.0),
            lambda i: harness.ScenarioMetrics(1005.0 + (i % 5), 2010.0 + (i % 5), 101.0),
        )
        pass_report = harness.evaluate_paired_run(cold_pass_run, resamples=500)
        self.assertTrue(pass_report.complete)
        self.assertTrue(pass_report.passed, pass_report.reasons)
        self.assertEqual(pass_report.ab_pairs, 15)
        self.assertEqual(pass_report.ba_pairs, 15)
        self.assertLessEqual(pass_report.metrics["elapsed_ns"].upper_confidence_bound_95, 0.02)

        # 2. Tighter project budget overrides DRV-7 default (0.3% < +0.5% -> fails).
        tight_report = harness.evaluate_paired_run(
            cold_pass_run, existing_budgets={"elapsed_ns": 0.003}, resamples=500
        )
        self.assertFalse(tight_report.passed)
        self.assertAlmostEqual(tight_report.metrics["elapsed_ns"].budget_cap, 0.003)

        # 3. Cold regression (+3.5% -> fails 2% cold median UCB gate).
        cold_reg_run = harness.run_paired_scenario(
            "cli/cold-reg",
            "cold",
            lambda i: harness.ScenarioMetrics(1000.0, 2000.0, 100.0),
            lambda i: harness.ScenarioMetrics(1035.0, 2000.0, 100.0),
        )
        reg_report = harness.evaluate_paired_run(cold_reg_run, resamples=500)
        self.assertFalse(reg_report.passed)
        self.assertFalse(reg_report.metrics["elapsed_ns"].passed)
        self.assertGreater(reg_report.metrics["elapsed_ns"].upper_confidence_bound_95, 0.02)

        # 4. Noisy run (0% point median but high variance pushing 95% UCB > 2% -> fails).
        noisy_run = harness.run_paired_scenario(
            "cli/cold-noisy",
            "cold",
            lambda i: harness.ScenarioMetrics(1000.0, 2000.0, 100.0),
            lambda i: harness.ScenarioMetrics(900.0 if i < 15 else 1100.0, 2000.0, 100.0),
        )
        noisy_report = harness.evaluate_paired_run(noisy_run, resamples=800)
        self.assertFalse(noisy_report.passed)
        self.assertGreater(noisy_report.metrics["elapsed_ns"].upper_confidence_bound_95, 0.02)

        # 5. Warm run passes 100 pairs (+2% < 5% warm p95 cap).
        warm_pass_run = harness.run_paired_scenario(
            "dev/warm",
            "warm",
            lambda i: harness.ScenarioMetrics(1000.0 + i, 2000.0 + i, 500.0),
            lambda i: harness.ScenarioMetrics(1020.0 + i, 2040.0 + i, 510.0),
        )
        warm_report = harness.evaluate_paired_run(warm_pass_run, resamples=500)
        self.assertTrue(warm_report.passed, warm_report.reasons)
        self.assertEqual(warm_report.pair_count, 100)

        # 6. Incomplete runs (<30 cold or <100 warm) are rejected outright.
        short_cold = harness.run_paired_scenario(
            "cli/short",
            "cold",
            lambda i: harness.ScenarioMetrics(1000.0, 2000.0, 100.0),
            lambda i: harness.ScenarioMetrics(1000.0, 2000.0, 100.0),
            pair_count=29,
        )
        short_report = harness.evaluate_paired_run(short_cold, resamples=200)
        self.assertFalse(short_report.complete)
        self.assertFalse(short_report.passed)
        self.assertTrue(any("incomplete run" in r for r in short_report.reasons))


if __name__ == "__main__":
    unittest.main()
