"""Dispatcher acceptance test. Run with python3 tools/test_boat_dispatch.py."""
from contextlib import redirect_stdout
from concurrent.futures import ThreadPoolExecutor
import fcntl
import io
import json
import os
from pathlib import Path
import runpy
import sqlite3
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).with_name("boat-dispatch")
dispatcher = runpy.run_path(str(SCRIPT))
dispatch = dispatcher["dispatch"]
batches = dispatcher["batches"]
manifest_jobs = dispatcher["manifest_jobs"]
stage = dispatcher["stage"]


class FakeBoat:
    def __init__(self, day_limit=200):
        self.day_limit = day_limit
        self.started = []
        self.deleted = []

    def __call__(self, *args, **_kwargs):
        match args[:2]:
            case ("--json", "limits"):
                windows = {"day": {"used": len(self.started),
                                    "remaining": max(self.day_limit - len(self.started), 0),
                                    "limit": self.day_limit},
                           "hour": {"used": 0, "remaining": 60, "limit": 60},
                           "minute": {"used": 0, "remaining": 12, "limit": 12}}
                data = {"activeSandboxes": 0, "maxActiveSandboxes": 100, "starts": windows}
            case ("--json", "new"):
                self.started.append(args)
                data = {"event": "created", "id": f"fake-{len(self.started)}"}
            case ("--json", "delete"):
                self.deleted.append(args[2])
                data = {}
            case _:
                raise AssertionError(f"dry run contacted a VM: {args}")
        return subprocess.CompletedProcess(args, 0, json.dumps(data).encode(), b"")


class BoatDispatchTest(unittest.TestCase):
    def test_clean_image_uses_stock_snapshot_without_inheriting_environment(self):
        with tempfile.TemporaryDirectory() as work, redirect_stdout(io.StringIO()):
            root = Path(work)
            job = dispatcher["Job"]("day-one", dispatcher["Input"](root, False), "true", 0, ())
            backend = FakeBoat()
            self.assertEqual(dispatch([[job]], 2700, None, backend, dry_run=True,
                                      snapshot="stock-noble-test"), 0)
            started, = backend.started
            self.assertIn("--no-env", started)
            self.assertEqual(started[started.index("--from") + 1], "stock-noble-test")
            self.assertEqual(started[started.index("--ttl") + 1], "2700")
            self.assertEqual(backend.deleted, ["fake-1"])

    def test_kiln_lease_rejects_overlapping_host_work(self):
        from perf_core_lease import KILN_EXECUTOR, check_slice

        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            mask = {"hirsel_perf.slice": "0-7", KILN_EXECUTOR: "8-15", "user.slice": "8-15"}
            for unit, cpus in mask.items():
                group = root / unit
                group.mkdir(parents=True, exist_ok=True)
                (group / "cpuset.cpus.effective").write_text(cpus)
            (root / "hirsel_perf.slice/memory.max").write_text(str(8 * 1024**3))
            (root / "hirsel_perf.slice/memory.swap.max").write_text("0")
            arguments = ({*range(8)}, "hirsel_perf.slice", {*range(16)})
            check_slice(*arguments, cgroup=root)
            for unit, mask, reason in (("user.slice", "7-15", "can run on measurement CPUs"),
                                       (KILN_EXECUTOR, "7-15", "executor mask changed")):
                with self.subTest(unit=unit), self.assertRaisesRegex(ValueError, reason):
                    (root / unit / "cpuset.cpus.effective").write_text(mask)
                    try:
                        check_slice(*arguments, cgroup=root)
                    finally:
                        (root / unit / "cpuset.cpus.effective").write_text("8-15")

    def test_perf_booking_passes_the_requested_vm_size_under_the_same_budget(self):
        with tempfile.TemporaryDirectory() as scratch, redirect_stdout(io.StringIO()):
            root = Path(scratch)
            job = dispatcher["Job"]("perf-compile", dispatcher["Input"](root, False), "true", 60, ())
            backend = FakeBoat(day_limit=25)
            self.assertEqual(dispatch([[job]], 120, root, backend, dry_run=True, job_class="perf",
                                      perf_machine_type="large"), 0)
            started, = backend.started
            self.assertEqual(started[started.index("--type") + 1], "large")
            with self.assertRaises(dispatcher["StartUnavailable"]):
                dispatch([[job]], 120, root, backend, dry_run=True, job_class="perf", perf_machine_type="large")
            with self.assertRaisesRegex(ValueError, "only available to the perf class"):
                dispatch([[job]], 120, root, backend, dry_run=True, perf_machine_type="large")

    def test_guest_rejects_a_sibling_or_unattested_physical_reservation(self):
        sys.path.insert(0, str(SCRIPT.resolve().parents[1] / "core/tools"))
        from perf_board_guest import calibrate

        reserve = {"cpus": {"measure": [0, 1, 2, 3]}, "no_smt": True, "physical": True}
        with (patch("perf_board_guest.os.sched_getaffinity", return_value={0, 1, 2, 3, 4}),
              patch.dict(os.environ, {"HIRSEL_BOAT_VM_ID": "fake-vm"})):
            for siblings, reason in (([4], "visible SMT"), ([], "distinct physical cores")):
                with (self.subTest(siblings=siblings), patch("perf_board_guest.sibling_cpus", return_value=siblings),
                      self.assertRaisesRegex(ValueError, reason)):
                    calibrate(reserve)

    def test_guest_identity_tells_a_9700x_from_another_zen5_behind_the_same_vm_model(self):
        sys.path.insert(0, str(SCRIPT.resolve().parents[1] / "core/tools"))
        from perf_board_guest import cpu_identity

        # Two Boat default-type guests from lane 5120 (2026-11-30): both say "AMD EPYC" 26/68.
        # The 9700X has a 32 MiB L3 and a 3.8 GHz base clock; the other node has 96 MiB at 4.3 GHz.
        booked = {"model_name": "AMD EPYC", "vendor_id": "AuthenticAMD", "family": 26, "model": 68,
                  "l3": "32768K", "tsc_mhz": 3800}
        for l3, bogomips, accepted in (("32768K", "7585.74", True), ("98304K", "8583.86", False)):
            cpuinfo = "".join(f"processor\t: {cpu}\nvendor_id\t: AuthenticAMD\ncpu family\t: 26\nmodel\t\t: 68\n"
                              f"model name\t: AMD EPYC\nbogomips\t: {bogomips}\n\n" for cpu in range(4))
            with self.subTest(l3=l3), tempfile.TemporaryDirectory() as sysfs:
                (Path(sysfs) / "cpu2/cache/index3").mkdir(parents=True)
                (Path(sysfs) / "cpu2/cache/index3/size").write_text(l3 + "\n")
                self.assertEqual(cpu_identity(cpuinfo, 2, Path(sysfs)) == booked, accepted)

    def test_guest_calibration_refuses_unavailable_or_multiplexed_counters(self):
        sys.path.insert(0, str(SCRIPT.resolve().parents[1] / "core/tools"))
        from perf_board_guest import counter_calibration

        for count, running, pct, accepted in ((101, 83, 100, True), (101, 83, 99.99, False),
                                              (0, 83, 100, False), ("<not counted>", 0, 0, False)):
            with self.subTest(count=count, running=running, pct=pct):
                stderr = f"{count};;instructions:u;{running};{pct}\n202;;cycles:u;98;100.00\n"
                with patch("perf_board_guest.subprocess.run", return_value=subprocess.CompletedProcess([], 0, "", stderr)):
                    if accepted:
                        actual = counter_calibration()
                        self.assertEqual(actual["instructions:u"], {"value": 101, "running_ns": 83, "active_percent": 100})
                        self.assertEqual(actual["cycles:u"]["value"], 202)
                    else:
                        with self.assertRaises(ValueError):
                            counter_calibration()

    def test_perf_spend_and_reservations_share_boat_admission(self):
        Budget = dispatcher["LocalBudget"]
        Unavailable = dispatcher["StartUnavailable"]
        now = 1_796_000_000

        def limits(*args, **kwargs):
            data = {"activeSandboxes": active, "maxActiveSandboxes": 11, "starts": {
                name: {"used": ceiling - left, "remaining": left, "limit": ceiling}
                for name, ceiling, left in zip(("day", "hour", "minute"), (200, 60, 12), remaining)}}
            return subprocess.CompletedProcess(args, 0, json.dumps(data).encode(), b"")

        with tempfile.TemporaryDirectory() as scratch, patch("time.time", side_effect=lambda: now):
            root = Path(scratch)
            budget = Budget(root)
            self.addCleanup(budget.db.close)
            remaining, active = (200, 60, 12), 0
            for remaining, active in (((24, 60, 12), 0), ((200, 1, 12), 0),
                                      ((200, 60, 1), 0), ((200, 60, 12), 10)):
                with self.subTest(remaining=remaining, active=active), self.assertRaises(Unavailable):
                    with budget.admission("perf", "suite", limits, ttl=120):
                        self.fail("perf spent protected capacity")

            remaining, active = (200, 60, 12), 0
            barrier = threading.Barrier(8)

            def claim(index):
                worker = Budget(root)
                try:
                    barrier.wait()
                    with worker.admission("perf", f"suite-{index}", limits, ttl=120) as start:
                        if index % 2:
                            worker.perf_created(start, 120)
                        # Even indices model a lost create acknowledgement.
                    return start
                except Unavailable:
                    return None
                finally:
                    worker.db.close()

            with ThreadPoolExecutor(max_workers=8) as workers:
                admitted = [start for start in workers.map(claim, range(8)) if start is not None]
            self.assertEqual(len(admitted), 4)
            with self.assertRaises(Unavailable):
                with budget.admission("perf", "fifth", limits, ttl=120):
                    self.fail("a fifth VM reserved capacity")
            now += 600
            for _ in range(68):
                with budget.admission("perf", "serial", limits, ttl=120) as start:
                    budget.perf_created(start, 120)
                budget.perf_deleted(start)
            with self.assertRaisesRegex(Unavailable, "rolling 24"):
                with budget.admission("perf", "seventy-third", limits, ttl=120):
                    self.fail("perf exceeded 72 starts including ambiguous creates")
            now += 24 * 3600
            remaining = 25, 60, 12
            with budget.admission("perf", "after-expiry", limits, ttl=120):
                pass
            for left in range(24, 4, -1):
                remaining = left + 1, 60, 12
                with budget.admission("law", "law", limits):
                    pass
            for index in range(4):
                remaining = 5 - index, 60, 12
                with budget.admission("vopr", f"vopr-nightly-2026-12-01T000000Z-abc123-{index:03}", limits):
                    pass

    def test_campaign_batch_reports_seed_verdicts_and_keeps_ranges_disjoint(self):
        script = SCRIPT.resolve().with_name("sim-campaign")
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            ledger = root / "seeds.sqlite"
            backend = root / "dispatcher"
            backend.write_text('''#!/usr/bin/env python3
import json, sys, subprocess
from pathlib import Path
manifest = Path(sys.argv[-1])
job, = json.loads(manifest.read_text())
raise SystemExit(subprocess.call(job["command"], shell=True, cwd=manifest.parent / job["bundle"]))
''')
            backend.chmod(0o700)
            manifest = root / "manifest.json"
            entries = []
            for name in ("startup", "socket"):
                executable = root / name
                executable.write_text("#!/bin/sh\nexit 0\n")
                executable.chmod(0o700)
                entries.append({"law": name, "executable": name, "seeds": 2})
            manifest.write_text(json.dumps(entries))

            for campaign, expected in (("green", 0), ("red", 1)):
                if expected:
                    (root / "socket").write_text('#!/bin/sh\ntest "$HIRSEL_TEST_SIM_SEED" != 8\n')
                results = root / f"{campaign}.jsonl"
                ran = subprocess.run([script, "batch", campaign, manifest, "--ledger", ledger,
                                      "--results", results, "--dispatcher", backend],
                                     cwd=root, capture_output=True, text=True)
                self.assertEqual(ran.returncode, expected, ran.stderr)
                rows = [json.loads(line) for line in results.read_text().splitlines()]
                offset = 4 * expected
                self.assertEqual([(row["law"], row["seed"], row["status"]) for row in rows],
                                 [("startup", offset + 1, 0), ("startup", offset + 2, 0),
                                  ("socket", offset + 3, 0), ("socket", offset + 4, expected)])
                self.assertIn(str(root / "socket"), rows[-1]["replay"])
            with sqlite3.connect(ledger) as db:
                self.assertEqual(db.execute("""SELECT law, first_seed, stop_seed, executed, failed
                    FROM shards JOIN shard_laws USING (campaign, shard) ORDER BY first_seed""").fetchall(),
                    [("startup", 1, 3, 2, 0), ("socket", 3, 5, 2, 0),
                     ("startup", 5, 7, 2, 0), ("socket", 7, 9, 2, 1)])

    def test_nightly_vopr_entitlement_survives_laws_that_drain_the_day(self):
        # `boat --json limits --all` at 15:37Z on 11-29, when the re-run
        # 2026-11-29T121949Z-JQvW15 deferred every batch.
        drained = {"activeSandboxes": 1, "maxActiveSandboxes": 100,
                   "starts": {"day": {"limit": 200, "remaining": 1, "used": 199},
                              "hour": {"limit": 60, "remaining": 45, "used": 15},
                              "minute": {"limit": 12, "remaining": 11, "used": 1}}}

        def answering(limits):
            def invoke(*args, **_kwargs):
                return subprocess.CompletedProcess(args, 0, json.dumps(limits).encode(), b"")
            return invoke

        night = "vopr-nightly-2026-11-29T121949Z-JQvW15-{:03}"
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            budget = dispatcher["LocalBudget"](root)
            try:
                # Law shards still hold their turn; the night's batches are not spare starts.
                with (root / "laws.lock").open("a") as law:
                    fcntl.flock(law, fcntl.LOCK_SH)
                    for index in range(1, 5):
                        with budget.admission("vopr", night.format(index), answering(drained)):
                            pass
                    with self.assertRaisesRegex(ValueError, "law shards are pending"):
                        with budget.admission("vopr", night.format(5), answering(drained)):
                            pass
                # The same day, seen by a law: the last starts belong to the night.
                with self.assertRaisesRegex(ValueError, "nightly VOPR's; run locally"):
                    with budget.admission("law", "store-5057", answering(drained)):
                        pass
            finally:
                budget.db.close()

    def test_spare_vopr_leaves_the_law_reserve_and_the_night(self):
        with tempfile.TemporaryDirectory() as scratch, redirect_stdout(io.StringIO()):
            root = Path(scratch)
            job = dispatcher["Job"]("vopr", dispatcher["Input"](root, False), "true", 1, ())
            backend = FakeBoat()
            with (root / "laws.lock").open("a") as law:
                fcntl.flock(law, fcntl.LOCK_SH)
                with self.assertRaisesRegex(ValueError, "law shards are pending"):
                    dispatch([[job]], 60, root, backend, dry_run=True, job_class="vopr")
            # 200 - 175 = 25 left: one spare start leaves 20 for laws and 4 for the night.
            self.assertEqual(dispatch([[job]] * 175, 60, root, backend, dry_run=True), 0)
            self.assertEqual(dispatch([[job]], 60, root, backend, dry_run=True, job_class="vopr"), 0)
            with self.assertRaisesRegex(ValueError, "preserve start capacity for laws"):
                dispatch([[job]], 60, root, backend, dry_run=True, job_class="chaos")
            self.assertEqual(len(backend.started), 176)
            self.assertEqual(dispatch([[job]] * 20, 60, root, backend, dry_run=True), 0)
            with self.assertRaisesRegex(ValueError, "nightly VOPR's"):
                dispatch([[job]], 60, root, backend, dry_run=True)
            self.assertEqual(len(backend.started), 196)

    def test_campaign_seed_ranges_stay_disjoint(self):
        with tempfile.TemporaryDirectory() as scratch, redirect_stdout(io.StringIO()):
            root = Path(scratch)
            script = SCRIPT.with_name("sim-campaign")
            campaign = runpy.run_path(str(script))
            fixture = root / "test-law"
            fixture.write_text('#!/bin/sh\ntest "$HIRSEL_TEST_SIM_SEED" != 2\n')
            fixture.chmod(0o700)
            db = sqlite3.connect(":memory:")
            try:
                ranges = campaign["allocate"](db, "first", 2, 2)
                self.assertEqual(ranges, [(1, 3), (3, 5)])
                first = subprocess.check_output([script, "run", fixture, "1", "3"], text=True)
                second = subprocess.check_output([script, "run", fixture, "3", "5"], text=True)
                results = io.StringIO()
                self.assertEqual(campaign["record"](db, "first", ranges,
                                                   (second + first).splitlines(), results, fixture),
                                 (True, 1))
                rows = [json.loads(line) for line in results.getvalue().splitlines()]
                self.assertEqual({row["seed"]: row["status"] for row in rows}, {1: 0, 2: 1, 3: 0, 4: 0})
                self.assertEqual(db.execute("SELECT executed, failed FROM shards ORDER BY shard").fetchall(),
                                 [(2, 1), (2, 0)])
                with self.assertRaises(sqlite3.IntegrityError):
                    campaign["allocate"](db, "first", 2, 2)
                self.assertEqual(campaign["allocate"](db, "second", 1, 3), [(5, 8)])
            finally:
                db.close()

    def test_three_lanes_share_minimum_starts_and_stop_at_the_service_ceiling(self):
        with tempfile.TemporaryDirectory() as scratch, redirect_stdout(io.StringIO()) as output:
            root = Path(scratch)
            cache = root / "cache"
            cache.mkdir()
            manifest = root / "shards.json"
            entries = []
            # Five repetitions of (6,5,3,2,2,2) total 100s.
            # (6+2+2) and (5+3+2) per repetition give ten full 10s batches.
            times = iter([6, 5, 3, 2, 2, 2] * 5)
            for lane in range(3):
                bundle = root / f"worktree-{lane}" / "staged"
                bundle.mkdir(parents=True)
                program = bundle / "law"
                program.write_text("test input\n")
                os.utime(program, (lane, lane))
                for _ in range(10):
                    entries.append({"lane": f"lane-{lane}", "bundle": str(bundle),
                                    "command": "true", "seconds": next(times)})
            manifest.write_text(json.dumps(entries))
            jobs = manifest_jobs(manifest)
            groups = batches(jobs, 10)
            self.assertEqual(len(groups), 10)
            self.assertCountEqual([job for group in groups for job in group], jobs)
            self.assertTrue(all(sum(job.seconds for job in group) == 10 for group in groups))

            archives = {stage(cache, job.inputs) for job in jobs[::10]}
            self.assertEqual(len(archives), 1)
            self.assertEqual(len(list(cache.glob("*.tar.gz"))), 1)

            credentials = root / ".ssh"
            credentials.mkdir()
            (credentials / "id_ed25519").write_text("fake credential\n")
            with self.assertRaisesRegex(ValueError, "local-only input in bundle"):
                stage(cache, dispatcher["Input"](credentials, False))
            # Dispatch a3817d9a (#1621): the compile kit's pinned windows-sys
            # archive has a Win32 `Credentials` module directory. Secret names
            # are the exact Unix conventions; extensions match in any case.
            kit = root / "kit"
            module = kit / "vendor/windows-sys-0.61.2/src/Windows/Win32/Security/Credentials"
            module.mkdir(parents=True)
            (module / "mod.rs").write_text("pub mod Credentials {}\n")
            stage(cache, dispatcher["Input"](kit, False))
            for secret in ("secrets/token", "credentials", "tls/SERVER.PEM", "state/Board.SQLite3"):
                with self.subTest(secret=secret), tempfile.TemporaryDirectory() as tree:
                    path = Path(tree) / "kit" / secret
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text("fake credential\n")
                    with self.assertRaisesRegex(ValueError, "local-only input in bundle"):
                        stage(cache, dispatcher["Input"](Path(tree) / "kit", False))

            backend = FakeBoat(201)
            self.assertEqual(dispatch([[jobs[0]]] * 187, 60, root, backend, dry_run=True), 0)
            output.seek(0)
            output.truncate()
            self.assertEqual(dispatch(groups, 60, root, backend, dry_run=True), 0)
            self.assertEqual(len(output.getvalue().splitlines()), 10)
            with self.assertRaisesRegex(ValueError, "nightly VOPR's"):
                dispatch([[jobs[0]]], 60, root, backend, dry_run=True)
            night = dispatcher["Job"]("vopr-nightly-2026-11-30T011500Z-aB3dE6-001", jobs[0].inputs, "true", 1, ())
            self.assertEqual(dispatch([[night]] * 4, 60, root, backend, dry_run=True, job_class="vopr"), 0)
            with self.assertRaisesRegex(ValueError, r"daily start limit reached \(201\)"):
                dispatch([[jobs[0]]], 60, root, backend, dry_run=True)
            self.assertEqual(len(backend.started), 201)
            self.assertEqual(backend.deleted, [f"fake-{n}" for n in range(1, 202)])
            self.assertTrue(all(args[args.index("--from") + 1] == "hirsel-runner-base"
                                and "--no-env" in args for args in backend.started))

    def test_start_accounting_tracks_ad_hoc_starts_and_replaces_misleading_perf_refusal(self):
        Budget = dispatcher["LocalBudget"]
        DayStartsExhausted = dispatcher["DayStartsExhausted"]
        now = 1_796_100_000

        def limits_resp(used, limit=200):
            data = {
                "activeSandboxes": 1,
                "maxActiveSandboxes": 100,
                "starts": {
                    "day": {"used": used, "remaining": limit - used, "limit": limit},
                    "hour": {"used": 0, "remaining": 60, "limit": 60},
                    "minute": {"used": 0, "remaining": 12, "limit": 12},
                },
            }
            return subprocess.CompletedProcess([], 0, json.dumps(data).encode(), b"")

        with tempfile.TemporaryDirectory() as scratch, patch("time.time", side_effect=lambda: now):
            root = Path(scratch)
            budget = Budget(root)
            self.addCleanup(budget.db.close)
            for idx in range(5):
                with budget.admission("law", f"law-batch-{idx}", lambda *_a, **_k: limits_resp(10)):
                    pass
            for idx in range(3):
                with budget.admission("perf", f"perf-{idx}", lambda *_a, **_k: limits_resp(20), ttl=120) as tok:
                    budget.perf_created(tok, 120)
                budget.perf_deleted(tok)
            # Simulate 176 total starts used on the account: 5 law + 3 perf accounted, 168 ad-hoc (`boat new`).
            report = budget.spend(now, json.loads(limits_resp(176).stdout))
            self.assertEqual(report["by_class"], {"law": 5, "perf": 3})
            self.assertEqual(report["accounted"], 8)
            self.assertEqual(report["ad_hoc"], 168)
            self.assertEqual(report["remaining"], 24)
            with self.assertRaises(DayStartsExhausted) as exc:
                with budget.admission("perf", "awfy", lambda *_a, **_k: limits_resp(176), ttl=120):
                    self.fail("perf should defer at 24 remaining")
            message = str(exc.exception)
            self.assertNotIn("are the laws' and the nightly VOPR's", message)
            self.assertIn("law=5", message)
            self.assertIn("perf=3", message)
            self.assertIn("ad-hoc=168", message)
            self.assertIn("24/200 left", message)

        # CLI --spend --dry-run prints the 24h summary without contacting Boat.
        cli = subprocess.run([sys.executable, str(SCRIPT), "--spend", "--dry-run"], capture_output=True, text=True)
        self.assertEqual(cli.returncode, 0, cli.stderr)
        self.assertIn("24h Boat spend:", cli.stdout)

    def test_sixty_one_law_shards_pack_into_five_vms_with_manifest_controller(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            kit = root / "kit"
            kit.mkdir()
            controller = root / "transport.py"
            controller.write_text("#!/bin/sh\nexit 0\n")
            entries = [
                {
                    "lane": f"law-pkg-{i:02d}",
                    "bundle": str(kit),
                    "command": "true",
                    "seconds": 600 if i == 60 else 120,
                    "controller": str(controller),
                }
                for i in range(61)
            ]
            manifest = root / "laws.json"
            manifest.write_text(json.dumps(entries))
            jobs = manifest_jobs(manifest)
            self.assertEqual(len(jobs), 61)
            self.assertTrue(all(job.controller == controller.resolve() for job in jobs))
            groups = batches(jobs, 1800)
            self.assertEqual(len(groups), 5)
            self.assertEqual(sum(len(g) for g in groups), 61)
            self.assertTrue(all(sum(job.seconds for job in g) <= 1800 for g in groups))


if __name__ == "__main__":
    unittest.main()
