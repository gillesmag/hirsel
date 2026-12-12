#!/usr/bin/env python3
"""Verify 100% coverage partition (zero omissions, zero duplicates) of split Buck2 runner/store/observe gates."""

from collections import Counter
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "core/tools"))
sys.path.insert(0, str(ROOT / "tools/buck2"))

import observe_drive_tests
import observe_model_tests
import runner_gates
import runner_tests
import starlark_emit
import store_crash_tests
import store_disk_tests
import store_journal_tests
import store_tests


class HostWallTimeTest(unittest.TestCase):
    def test_refuses_a_measured_unpartitioned_host_test_over_five_minutes(self):
        attrs = dict(name='slow-host-test', script='tools/tests/example.py', host=True)
        self.assertIn('300s', starlark_emit.call('hirsel_script_test', **attrs,
                                                expected_wall_time=(300, 'fixture')))
        with self.assertRaisesRegex(ValueError, 'unsharded host test.*301s from fixture'):
            starlark_emit.call('hirsel_script_test', **attrs, expected_wall_time=(301, 'fixture'))
        del attrs['host']
        self.assertNotIn('301s', starlark_emit.call('hirsel_script_test', **attrs,
                                                   expected_wall_time=(301, 'fixture')))

    def test_a_partition_annotation_must_select_real_work(self):
        attrs = dict(name='slow-host-leaf', script='tools/tests/example.py', host=True,
                     expected_wall_time=(301, 'fixture'),
                     host_partition=(('--case', 'one'), 'single physical-host case'))
        with self.assertRaisesRegex(ValueError, 'partition annotation must name an argument selector'):
            starlark_emit.call('hirsel_script_test', args=['--case', 'two'], **attrs)
        result = starlark_emit.call('hirsel_script_test', args=['--case', 'one'], **attrs)
        self.assertIn('301s (fixture), single physical-host case', result)
        self.assertNotIn('host_partition =', result)

    def test_store_requires_a_real_shard_even_if_the_monolith_is_renamed(self):
        for backend in ('llvm', 'llvm-release'):
            attrs = dict(name='store-all-' + backend, script='core/tools/store_tests.py', host=True)
            args = ['--backend', backend, '--no-checker']
            for selection in ([], ['--native-shard', '1/1'], ['--native-shard', '3/2']):
                with self.subTest(backend=backend, selection=selection), self.assertRaisesRegex(
                        ValueError, 'unsharded host test.*m1b2/30248/REPORT.md'):
                    starlark_emit.call('hirsel_script_test', args=args + selection, **attrs)
            result = starlark_emit.call('hirsel_script_test', args=args + ['--native-shard', '1/16'], **attrs)
            self.assertIn('Store package shard 1/16', result)


class PlaceFixtureTest(unittest.TestCase):
    def test_std_inventory_keeps_physical_files_in_a_shared_module(self):
        with tempfile.TemporaryDirectory() as temporary:
            work = Path(temporary)
            files = [("one/body.hirsel", "pub fn a() -> u64 { 1 }"),
                     ("two/body.hirsel", "pub fn b() -> u64 { 2 }")]
            sources = []
            for index, (path, body) in enumerate(files):
                source = work / f"source-{index}.hirsel"
                source.write_text(body)
                sources.append(dict(file=str(source), package_path=path, modules=["shared"]))
            std = dict(package=dict(name="std", version="1"), dependencies=[], sources=sources)
            runner = dict(package=dict(name="runner", version="1"), dependencies=[], sources=[])
            _, _, libraries = store_tests.place_fixture(
                work / "fixture", dict(packages=[std, runner]), "runner@1/main/main", exports=[])
            staged = Path(libraries) / "std"
            self.assertEqual(store_tests.hcfg.package(staged)["sources"], {path: "shared" for path, _ in files})
            for path, body in files:
                self.assertEqual((staged / path).read_text(), body)


class RunnerPartitionTest(unittest.TestCase):
    def test_r0_partition_covers_every_law_without_omissions_or_duplicates(self):
        expected = [
            ("evaluator", "shared_view_once"),
            *(("evaluator", law) for law in runner_tests.SESSION_LAWS),
            ("evaluator", "frame_vectors_current"),
            ("evaluator", "frame_vectors"),
            ("evaluator", "l12"),
            ("evaluator", "l12_revision"),
            ("evaluator", "l10_e_only"),
            ("evaluator", "live_byte_grant"),
            *(("evaluator", law) for law in runner_tests.LAWS),
            ("evaluator", "p19_place_twice"),
            *(
                (engine, item)
                for engine in runner_tests.NATIVE_ENGINES
                for item in (
                    "shared_view_once",
                    "l12",
                    "p19",
                    "p19_fresh",
                    "l12_permuted",
                    "l12_permuted_fresh",
                    "l4_peak_retained",
                    "l20_cover_only_retention",
                    "l20_tail_retention",
                    "l1_crash_cross",
                    "l1_crash_order",
                )
            ),
        ]
        flattened = [entry for entries in runner_tests.R0_PARTITION.values() for entry in entries]
        dupes = [item for item, count in Counter(flattened).items() if count > 1]
        self.assertEqual(dupes, [], f"duplicate R0 laws across sub-parts: {dupes}")
        self.assertEqual(set(flattened), set(expected), "R0 partition does not match full R0 law set")

    def test_r0_buck_targets_match_r0_partition_exactly(self):
        covered = []
        for name, part, backends, _host, _comp, _ev, _env, _extra in runner_gates.RUNNER_R0_SPLITS:
            self.assertIn(part, runner_tests.ALL_PARTS, name)
            subparts = ("r0-p19-shared", "r0-p19-fresh") if part == "r0-p19" else (part,)
            for sub in subparts:
                self.assertIn(sub, runner_tests.R0_PARTITION, name)
                if sub.startswith("r0-eval"):
                    self.assertEqual(backends, (), name)
                    covered.extend(runner_tests.R0_PARTITION[sub])
                else:
                    for backend in backends:
                        covered.extend(
                            (eng, item)
                            for eng, item in runner_tests.R0_PARTITION[sub]
                            if eng == backend
                        )
        expected = [entry for entries in runner_tests.R0_PARTITION.values() for entry in entries]
        self.assertEqual(len(covered), len(set(covered)), "duplicate R0 coverage across Buck targets")
        self.assertEqual(set(covered), set(expected), "Buck R0 targets miss or add laws")

    def test_r1_partition_covers_every_law_without_omissions_or_duplicates(self):
        all_admission = (
            *runner_tests.ADMISSION_PART_GROUPS["r1-admission-state"],
            *runner_tests.ADMISSION_PART_GROUPS["r1-admission-durable"],
            *runner_tests.ARGUMENT_LAWS,
            *runner_tests.SETTLEMENT_LAWS,
            *runner_tests.RELEASE_LAWS,
            *runner_tests.REPAIR_LAWS,
        )
        expected = [
            *(("evaluator", law) for law in all_admission),
            ("checker", "mint_waits"),
            *(("evaluator", law) for law in runner_tests.SUBS),
            *(("evaluator", call) for call in runner_tests.CALLS if call not in runner_tests.NATIVE_ONLY_CALLS),
            *(
                (engine, call)
                for engine in runner_tests.NATIVE_ENGINES
                for call in runner_tests.CALLS
                if call in runner_tests.COUNTS or call in runner_tests.PLACEMENT_OBSERVERS
            ),
            *((engine, "idle_stop_core") for engine in runner_tests.NATIVE_ENGINES),
            *((engine, "wake_report") for engine in runner_tests.NATIVE_ENGINES),
            *(
                (engine, law)
                for engine in runner_tests.NATIVE_ENGINES
                for law in runner_tests.R1_CRASH_LAWS.values()
            ),
            *(
                (engine, law)
                for engine in runner_tests.NATIVE_ENGINES
                for law in ("no_secret_at_rest", "no_jwt_at_rest")
            ),
        ]
        flattened = [entry for entries in runner_tests.R1_PARTITION.values() for entry in entries]
        dupes = [item for item, count in Counter(flattened).items() if count > 1]
        self.assertEqual(dupes, [], f"duplicate R1 laws across sub-parts: {dupes}")
        self.assertEqual(set(flattened), set(expected), "R1 partition does not match full R1 law set")

    def test_r1_evaluator_calls_keep_fast_laws_and_singleton_floods(self):
        parts = runner_tests.EVAL_CALL_PARTS
        fast_parts = [f"r1-calls-eval-{i}" for i in range(1, 9)]
        floods = {"r1-calls-eval-charge": ("calls_session_charge",),
                  "r1-calls-eval-refusals": ("calls_refusals",)}
        self.assertEqual(parts.keys(), set(fast_parts) | floods.keys())
        self.assertEqual({name: parts[name] for name in floods}, floods)
        self.assertTrue(all(parts[name] for name in fast_parts))
        specs = {part: (name, backends, host, compiler, evaluator, files, extra)
                 for name, part, backends, host, compiler, evaluator, files, extra in runner_gates.RUNNER_R1_SPLITS
                 if part in parts}
        self.assertEqual(specs, {part: (f"core-runner-{part}", (), False, False, True, {}, ())
                                 for part in parts})

    def test_r1_buck_targets_match_r1_partition_exactly(self):
        covered = []
        for name, part, backends, _host, _comp, _ev, _env, extra in runner_gates.RUNNER_R1_SPLITS:
            self.assertIn(part, runner_tests.ALL_PARTS, name)
            self.assertIn(part, runner_tests.R1_PARTITION, name)
            only_calls = {extra[i + 1] for i in range(len(extra) - 1) if extra[i] == "--case"}
            if part in runner_tests.EVAL_ONLY_PARTS:
                self.assertEqual(backends, (), name)
                covered.extend(runner_tests.R1_PARTITION[part])
            else:
                for backend in backends:
                    covered.extend(
                        (eng, item)
                        for eng, item in runner_tests.R1_PARTITION[part]
                        if eng == backend and (not only_calls or item in only_calls)
                    )
        expected = [entry for entries in runner_tests.R1_PARTITION.values() for entry in entries]
        self.assertEqual(len(covered), len(set(covered)), "duplicate R1 coverage across Buck targets")
        self.assertEqual(set(covered), set(expected), "Buck R1 targets miss or add laws")

    def test_front_buck_targets_run_every_front_law_once_per_engine(self):
        # A new @test in a Front law file joins its file's leaves; no leaf is empty, a
        # FRONT_GROUPS group runs only in its own leaf on its engine, and the evaluator runs
        # exactly the laws whose parameters the evaluator's test grants model.
        from runner_rest import (EVALUATOR_GRANTS, FRONT_ENGINES, FRONT_FILES, FRONT_GROUPS, front_laws,
                                 front_selection)
        model = re.search(r'const MODEL_GRANTS: [^=]*= \[(.*?)\];', (ROOT / 'crates/hirsel-core-driver/src/test_eval.rs').read_text(), re.S)
        self.assertEqual(EVALUATOR_GRANTS, frozenset(re.findall(r'\("core@1/core/\w+", "(\w+)"\)', model[1])))
        self.assertEqual(runner_gates.FRONT_FILES, FRONT_FILES)
        self.assertEqual(set(runner_gates.FRONT_GROUP_LEAVES), set(FRONT_GROUPS))
        covered = []
        for name, part, backends, host, _comp, _ev, _env, extra in runner_gates.RUNNER_FRONT_SPLITS:
            self.assertIn(part, runner_tests.ALL_PARTS, name)
            self.assertTrue(host and not extra and len(backends) == 1 and backends[0] in FRONT_ENGINES, name)
            laws = front_selection(ROOT, part, None, backends[0])
            self.assertTrue(laws, f"{name} runs no law")
            covered.extend((backends[0], law) for _, law in laws)
        self.assertEqual(len(covered), len(set(covered)), "a Front law runs in two leaves")
        self.assertEqual(set(covered), {(eng, law) for eng in FRONT_ENGINES for name in FRONT_FILES
                                        for law, grants in front_laws(ROOT, name).items()
                                        if eng != 'evaluator' or grants <= EVALUATOR_GRANTS})

    def test_observe_drive_children_preserve_every_original_group_and_mix(self):
        groups = starlark_emit.OBSERVE_DRIVE_GROUPS
        self.assertEqual(len(groups), 24)
        self.assertTrue(all(groups))
        mixes = observe_drive_tests.MIXES
        for index in range(12):
            pair = groups[2 * index:2 * index + 2]
            expected = range(index, observe_drive_tests.TOTAL_SEEDS, 12)
            self.assertEqual(sorted(seed for child in pair for seed in child), list(expected), index)
            self.assertEqual({mixes[seed % len(mixes)] for child in pair for seed in child},
                             set(mixes), index)
            for child in pair:
                self.assertEqual(tuple(sorted(child)), child, index)

    def test_store_disk_and_journal_parts_partition_all_laws_and_scenarios(self):
        s1_eval_combined = [
            law
            for index in range(1, store_tests.S1_EVAL_SHARDS + 1)
            for law in store_tests.eval_shard_laws(index, store_tests.S1_EVAL_SHARDS)
        ]
        self.assertEqual(len(s1_eval_combined), len(set(s1_eval_combined)), "duplicate store-s1 eval laws")
        self.assertEqual(set(s1_eval_combined), set(store_tests.BYTE_LAWS))

        disk_combined = (
            list(store_disk_tests.DISK_PART_A)
            + list(store_disk_tests.DISK_PART_B)
            + list(store_disk_tests.DISK_PART_C)
        )
        self.assertEqual(len(disk_combined), len(set(disk_combined)), "duplicate store-s2 crash scenarios")
        self.assertEqual(set(disk_combined), set(store_crash_tests.SCENARIOS))

        s3_eval_covered = [
            (module, law)
            for groups in store_journal_tests.S3_EVAL_PARTS.values()
            for module, laws in groups
            for law in laws
        ]
        s3_eval_expected = [
            (module, law)
            for module, laws in store_journal_tests.LAW_GROUPS.items()
            for law in laws
        ]
        self.assertEqual(len(s3_eval_covered), len(set(s3_eval_covered)), "duplicate store-s3 eval laws")
        self.assertEqual(set(s3_eval_covered), set(s3_eval_expected), "store-s3 eval parts mismatch LAW_GROUPS")

    def test_store_disk_cut_ranges_own_every_cut_and_the_last_boundary(self):
        for last_cut in range(3, 80):
            ranges = [store_crash_tests.cut_range(last_cut + 1, shard)
                      for shard in range(1, store_crash_tests.CUT_SHARDS + 1)]
            self.assertTrue(all(ranges))
            self.assertEqual([cut for cuts in ranges for cut in cuts], list(range(last_cut + 1)))
            self.assertIn(0, ranges[0])
            self.assertIn(last_cut, ranges[-1])

    def test_store_s1_native_targets_partition_the_inventory_for_each_backend(self):
        with patch.object(starlark_emit, "emit") as emit:
            starlark_emit.emit_core_and_tool_script_gates([], "", lambda: None, lambda: None)
        gates = [call.kwargs for call in emit.call_args_list
                 if call.kwargs.get("script") == "core/tools/store_tests.py"]
        for gate in gates:
            self.assertEqual(gate["files_env"]["HIRSEL_CONFIG_EXPORTER"],
                             "//:hirsel-config-export-bin-hirsel-config-export", gate["name"])
        targets = [gate for gate in gates if "--compiler" in gate["args"] and "--checker-only" not in gate["args"]]
        definitions = [f"store@1/store/test_{i:02}" for i in range(34)] + ["store@1/store/follow_schedules"]
        inventory = {"tests": [{"definition": name} for name in reversed(definitions)]}
        by_name = {target["name"]: target for target in targets}
        expected_names = []
        for backend in ("cranelift", "llvm", "llvm-release"):
            prefix = f"core-store-s1-{backend}"
            covered = []
            for shard in range(1, store_tests.S1_NATIVE_SHARDS + 1):
                name = f"{prefix}-{shard}"
                expected_names.append(name)
                args = by_name[name]["args"]
                self.assertEqual(args[2:6], ["--backend", backend, "--no-checker", "--native-shard"])
                index, total = store_tests.parse_eval_shard(args[6])
                self.assertEqual((index, total), (shard, store_tests.S1_NATIVE_SHARDS))
                selected = store_tests.native_shard_definitions(inventory, index, total)
                self.assertTrue(selected, name)
                covered.extend(selected)
            self.assertCountEqual(covered, definitions, backend)
            name = f"{prefix}-schedules"
            expected_names.append(name)
            self.assertEqual(by_name[name]["args"][2:], ["--backend", backend, "--no-checker", "--schedules-only"])
        name = "core-store-s1-llvm-release-smoke"
        expected_names.append(name)
        self.assertEqual(by_name[name]["args"][2:], ["--backend", "llvm-release", "--no-checker", "--smoke"])
        self.assertCountEqual([target["name"] for target in targets], expected_names)
        # Only the full optimized slices leave the sentinel's primary universe; the debug and
        # Cranelift slices, the schedules and the smoke stay in it.
        nightly = {target["name"] for target in targets if "nightly" in target.get("labels", [])}
        self.assertEqual(nightly, {f"core-store-s1-llvm-release-{shard}"
                                   for shard in range(1, store_tests.S1_NATIVE_SHARDS + 1)})

    def test_arm_std_suite_runs_every_contract_in_both_modes_on_the_required_kernel(self):
        import aarch64
        from std_native import Contract
        with patch.object(starlark_emit, "emit") as emit:
            starlark_emit.emit_native_driver_and_llvm_gates([], "")
        targets = {call.kwargs["name"]: call.kwargs for call in emit.call_args_list}
        leaves = targets["core-llvm-aarch64-std"]["tests"]
        contracts = [Contract(Path("test.hirsel"), i, f"law_{i}()", "true", False)
                     for i in range(len(leaves) * 2 + 1)]
        contracts.append(Contract(Path("test.hirsel"), 100, "eval()", "true", False, evaluator_only="evaluator"))
        guest = [Contract(Path("test.hirsel"), 101, "check(compiler)", "true", True),
                 Contract(Path("test.hirsel"), 102, "parity(unix, dir, tasks)", "true", True),
                 Contract(Path("test.hirsel"), 103, "listen(network)", "true", True,
                          net_grants="UnixRoot origin .;UnixListen origin origin.sock")]
        contracts.extend(guest)
        covered = []
        for label in leaves:
            gate = targets[label.removeprefix(":")]
            args = gate["args"]
            self.assertEqual(args[args.index("--phase") + 1], "std")
            self.assertNotIn("--facts", args)  # both modes
            kernel = "--kernel-laws" in args
            if kernel:
                self.assertIn("HIRSEL_ARM_WORKER", gate["files_env"])
                self.assertIn("HIRSEL_ARM_VM", gate["files_env"])
                shard = (1, 1)
            else:
                start = args.index("--shard") + 1
                shard = tuple(map(int, args[start:start + 2]))
            selected = aarch64.std_partition(contracts, kernel, shard)
            self.assertTrue(selected, label)
            if kernel:
                self.assertCountEqual(selected, guest)
            covered.extend(selected)
        self.assertCountEqual(covered, contracts)

    def test_native_llvm_suite_covers_each_native_law_and_ffi_once(self):
        import gate_native_laws
        from std_native import Contract
        with patch.object(starlark_emit, "emit") as emit:
            starlark_emit.emit_core_and_tool_script_gates([], "", lambda: None, lambda: None)
        targets = {call.kwargs["name"]: call.kwargs for call in emit.call_args_list}
        leaves = targets["core-native-laws-llvm"]["tests"]
        native = [Contract(Path("test.hirsel"), i, f"law_{i}()", "true", False)
                  for i in range(len(leaves) * 2 + 1)]
        discovered = [*native, Contract(Path("test.hirsel"), 100, "eval()", "true", False,
                                       evaluator_only="evaluator")]
        covered, sizes = [], []
        for label in leaves:
            args = targets[label.removeprefix(":")]["args"]
            self.assertEqual(args[args.index("--backend") + 1], "llvm")
            shard = gate_native_laws.parse_shard(args[args.index("--shard") + 1])
            selected, ffi = gate_native_laws.select_laws(discovered, shard)
            sizes.append(len(selected))
            covered.extend(selected)
            if ffi:
                covered.append("ffi")
        self.assertCountEqual(covered, [*native, "ffi"])
        self.assertLessEqual(max(sizes) - min(sizes), 1)

    def test_core_evaluator_shards_run_every_discovered_law_once(self):
        # Every law the single core-evaluator leaf ran (the discovered laws without the cgroup
        # leaf's) runs in exactly one shard leaf, whatever the inventory's size.
        import gate_evaluator
        with patch.object(starlark_emit, "emit") as emit:
            starlark_emit.emit_core_and_tool_script_gates([], "", lambda: None, lambda: None)
        gates = [call.kwargs for call in emit.call_args_list
                 if call.kwargs.get("script") == "core/tools/gate_evaluator.py"]
        laws = [f"law_{i:02}" for i in range(gate_evaluator.SHARDS * 4 + 3)]
        covered = []
        for gate in gates:
            argv = gate["args"]
            if "--cgroup" in argv:
                self.assertEqual((gate["name"], "--shard" in argv), ("core-evaluator-cgroup", False))
                continue
            self.assertEqual(argv.count("--shard"), 1, gate["name"])
            index, total = gate_evaluator.parse_shard(argv[argv.index("--shard") + 1])
            self.assertEqual((gate["name"], total), (f"core-evaluator-{index}", gate_evaluator.SHARDS))
            selected = gate_evaluator.shard_laws(laws, index, total)
            self.assertTrue(selected, gate["name"])
            covered.extend(selected)
        self.assertEqual(len(gates), gate_evaluator.SHARDS + 1)
        self.assertCountEqual(covered, laws)

    def test_store_s1_requires_the_declared_config_exporter(self):
        command = [sys.executable, str(ROOT / "core/tools/store_tests.py"), "--checker-only"]
        env = os.environ | {"HIRSEL_CONFIG_EXPORTER": ""}
        outcome = subprocess.run(command, env=env, capture_output=True, text=True)
        self.assertEqual(outcome.returncode, 2, outcome.stderr)
        self.assertIn("Store S1 requires HIRSEL_CONFIG_EXPORTER", outcome.stderr)

    def test_starlark_emit_splits_store_and_observe_targets(self):
        emitted = []
        starlark_emit.emit_core_and_tool_script_gates(
            emitted, "", lambda: None, lambda: runner_gates.runner_gates(emitted),
        )
        text = "\n".join(emitted)
        self.assertIn('name = "core-store-s1-checker"', text)
        for shard in range(1, store_tests.S1_EVAL_SHARDS + 1):
            self.assertIn(f'name = "core-store-s1-eval-{shard}"', text)
        self.assertNotIn('name = "core-store-s1"', text)
        self.assertIn('name = "core-store-s2-eval"', text)
        for backend in ("cranelift", "llvm", "llvm-release"):
            for part in store_disk_tests.DISK_NATIVE_PARTS:
                target = f"core-store-s2-{backend}-{part}"
                artifact = f"//:core-store-disk-crash-{backend}"
                if part == "tiered":
                    artifact += "-tiered"
                split = part == "tiered" or (backend, part) == ("llvm", "c")
                leaves = [f"{target}-{n}" for n in range(1, store_crash_tests.CUT_SHARDS + 1)] if split else [target]
                for shard, leaf in enumerate(leaves, 1):
                    rule, = [rule for rule in emitted if f'name = "{leaf}"' in rule]
                    self.assertIn(f'"HIRSEL_STORE_CRASH_EXECUTABLE": "{artifact}"', rule)
                    self.assertNotIn('HIRSEL_STORE_CRASH_BRIDGE', rule)
                    if split:
                        self.assertIn(f'"HIRSEL_STORE_CRASH_TRACE": "{artifact}[trace]"', rule)
                        self.assertIn(f'"--cut-shard",\n        "{shard}"', rule)
                if split:
                    self.assertNotIn(f'name = "{target}"', text)
            tiered, = [rule for rule in emitted if f'name = "core-store-disk-crash-{backend}-tiered"' in rule]
            scenarios = re.search(r'trace_scenarios = (\[.*?\]),', tiered, re.S)[1]
            self.assertEqual(tuple(json.loads(scenarios)), store_crash_tests.TIERED_SCENARIOS)
        self.assertNotIn('name = "core-store-s2"', text)
        for part in store_journal_tests.S3_EVAL_PARTS:
            self.assertIn(f'name = "core-store-s3-{part}"', text)
        for backend in ("cranelift", "llvm", "llvm-release"):
            for part in store_journal_tests.S3_NATIVE_PARTS:
                self.assertIn(f'name = "core-store-s3-{backend}-{part}"', text)
            prefix = f"core-store-s3-{backend}"
            artifact = f"//:core-store-journal-crash-{backend}"
            self.assertNotIn(f'name = "{prefix}-late"', text)
            journal, = [rule for rule in emitted if f'name = "{artifact.removeprefix("//:")}"' in rule]
            self.assertIn('entry = "store@1/store/journal_crash_main"', journal)
            self.assertIn('corpus = "journal"', journal)
            late_leaves = [rule for rule in emitted if f'name = "{prefix}-late-' in rule]
            selected = []
            for rule in late_leaves:
                scenario = re.search(r'"--late-scenario",\n\s+"([^"]+)"', rule)[1]
                selected.append(scenario)
                self.assertIn(f'name = "{prefix}-{scenario}"', rule)
            self.assertEqual(Counter(selected), Counter(store_crash_tests.LATE_SCENARIOS))
            cuts, = [rule for rule in emitted if f'name = "{prefix}-cuts"' in rule]
            for rule in [cuts, *late_leaves]:
                self.assertIn(f'"HIRSEL_STORE_CRASH_EXECUTABLE": "{artifact}"', rule)
                self.assertNotIn('HIRSEL_STORE_CRASH_BRIDGE', rule)
        self.assertNotIn('name = "core-store-s3"', text)
        for shard in range(1, len(starlark_emit.OBSERVE_DRIVE_GROUPS) + 1):
            self.assertIn(f'name = "core-observe-drive-{shard}"', text)
        self.assertNotIn('name = "core-observe-drive"', text)
        for model, shards in observe_model_tests.MODEL_SHARDS.items():
            for shard in range(1, shards + 1):
                self.assertIn(f'name = "core-observe-model-{model}-{shard}"', text)
            self.assertNotIn(f'name = "core-observe-model-{model}"', text)
        self.assertNotIn('name = "core-runner-r0"', text)
        self.assertNotIn('name = "core-runner-r1"', text)


if __name__ == "__main__":
    unittest.main()
