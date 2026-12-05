#!/usr/bin/env python3
"""Exercise scheduling, restart and publication against a temporary store."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import runpy

TOOLS = Path(__file__).resolve().parents[1]


class PerfScheduleLaw(unittest.TestCase):
    def test_isolated_worker_kits_ship_the_shared_python_helpers(self):
        sys.path.insert(0, str(TOOLS))
        import shutil
        import time
        from perf_board.deployment import LANGUAGE_SOURCE
        from perf_build import Deadline
        from perf_schedule_worker import (CHECK_SOURCE, COMPILER, LLVM_FILES, LLVM_TOOLS, PROJECTIONS,
                                          SDK_CLIENT_TREES, TOOLCHAIN, prepare_kit)

        if git := os.environ.get("HIRSEL_PERF_TEST_GIT"):
            path = os.pathsep.join((str(Path(git).resolve() / "bin"), os.environ.get("PATH", os.defpath)))
            self.enterContext(patch.dict(os.environ, {"PATH": path}))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            repository = root / "repository"
            repository.mkdir()
            # Keep the archive fixture small. Its Python imports are the real kit sources.
            modules = ("perf_board/wire.py", "lib/__init__.py", "lib/atomic.py", "lib/hcfg.py")
            for entry in dict.fromkeys((*LANGUAGE_SOURCE, *CHECK_SOURCE)):
                path = repository / entry
                file = path if path.suffix or path.name in ("capped", "perf-check-worker") else path / "fixture"
                file.parent.mkdir(parents=True, exist_ok=True)
                file.touch()
            for module in modules:
                file = repository / "tools" / module
                file.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(TOOLS / module, file)
            subprocess.run(["git", "init", "--quiet", "--template="], cwd=repository, check=True)
            subprocess.run(["git", "add", "."], cwd=repository, check=True)
            tree = subprocess.check_output(["git", "write-tree"], cwd=repository, text=True).strip()
            sdk, old_sdk = SDK_CLIENT_TREES
            (repository / old_sdk).parent.mkdir()
            (repository / sdk).rename(repository / old_sdk)
            subprocess.run(["git", "add", "-A"], cwd=repository, check=True)
            old_tree = subprocess.check_output(["git", "write-tree"], cwd=repository, text=True).strip()
            toolchain = root / "toolchain"
            toolchain.mkdir()
            (toolchain / "hirsel").touch()
            artifacts = {TOOLCHAIN: {"path": str(toolchain), "sha256": "fixture", "checkout": ""}}
            # A compiler pinned in a build snapshot, as build() leaves it with its LLVM files.
            snapshot = root / "build/artifacts"
            binary = "buck-out/v2/art/root/0/__hirsel-cli-bin-hirsel__/hirsel"
            for entry in (binary, f"{LLVM_FILES}/engine/libLLVM.so.23.1", f"{LLVM_FILES}/lib/clang/fixture",
                          f"{LLVM_FILES}/lib/libLLVM.so.23.1", *(f"{LLVM_FILES}/{tool}" for tool in LLVM_TOOLS),
                          PROJECTIONS):
                (snapshot / entry).parent.mkdir(parents=True, exist_ok=True)
                (snapshot / entry).touch()
            artifacts[COMPILER] = {"path": str(snapshot / binary), "sha256": "fixture", "checkout": "/checkout",
                                   "source": f"/checkout/{binary}"}
            screen = runpy.run_path(str(TOOLS / "boat-dispatch"), run_name="boat")["check_input"]
            for pool, source, pin, paths, sdk_path in (
                ("boat-law", "check-source", tree, LANGUAGE_SOURCE, None),
                ("kiln-new.example", "source", tree, LANGUAGE_SOURCE, sdk),
                ("kiln-old.example", "source", old_tree, LANGUAGE_SOURCE, old_sdk),
                ("kiln-fixture.example", "source", tree,
                 [old_sdk if entry == sdk else entry for entry in LANGUAGE_SOURCE], sdk),
            ):
                with self.subTest(pool=pool, pin=pin):
                    work = root / f"{pool}-{pin}"
                    work.mkdir()
                    request = {"pool": pool, "sha": pin, "id": pool, "artifacts": artifacts,
                               "targets": [TOOLCHAIN, COMPILER], "kit": [{"tree": paths, "destination": "source"}]}
                    kit = prepare_kit(request, repository, work, Deadline(time.monotonic, time.monotonic() + 10))
                    if pool == "boat-law":
                        for path in kit.rglob("*"):
                            screen(path.relative_to(kit))
                        compiler, = kit.rglob("__hirsel-cli-bin-hirsel__/hirsel")
                        # The compiler's RPATH is $ORIGIN/../../../../../../ the LLVM files.
                        self.assertTrue((compiler.parents[6] / LLVM_FILES / "engine/libLLVM.so.23.1").is_file())
                    if sdk_path:
                        self.assertTrue((kit / source / sdk_path / "fixture").is_file())
                    subprocess.run(
                        ["python3", "-I", "-c",
                         "import sys; sys.path.insert(0, sys.argv[1]); "
                         "from perf_board import wire; from lib import hcfg; "
                         "assert wire.canonical({'z': 1, 'a': 2}) == b'{\"a\":2,\"z\":1}'",
                         str(kit / source / "tools")], cwd=kit, check=True)

    def test_tick_retires_removed_suites_and_shards_before_claiming_the_pool(self):
        sys.path.insert(0, str(TOOLS))
        from perf_schedule import Job, Schedule

        runtime = runpy.run_path(str(TOOLS / "perf-schedule"))
        sha = "1" * 40
        jobs = [Job(suite, shard, "controller", 3600, 0, 60, owner="fixture", arguments={"external": True})
                for suite, shard in (("laws-lock", "old"), ("laws", "old"), ("laws", "current"))]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            schedule = Schedule(root)
            self.addCleanup(schedule.close)
            schedule.select(sha, jobs, 3600, {sha: 0}, canonical=())
            catalog = root / "catalog.json"
            catalog.write_text(json.dumps({"hosts": {"controller": {}}, "suites": {"laws": {
                "owner": "fixture", "shards": {"current": {"kind": "check", "hosts": ["controller"],
                                                          "subjects": ["package/current"]}}}}}))
            receiver = runtime["Receiver"](root, catalog)
            controller = runtime["Controller"](schedule, root, receiver, clock=lambda: 3601)
            with schedule.transaction():
                schedule.enqueue("laws", "current", "controller", "measure", "boat", sha, 0, 3600, {})
            controller.tick(None, jobs[-1:], {sha: 0})
            active, = schedule.active()
            self.assertEqual((active["suite"], active["shard"], active["started"]), ("laws", "current", 3601))
            retired = list(schedule.db.execute("""
                SELECT suite, shard, state, outcome, evidence FROM dispatch_selection WHERE shard = 'old' OR pool = 'boat'
                ORDER BY number
            """))
            self.assertEqual([(row["state"], row["outcome"], json.loads(row["evidence"])["reason"])
                              for row in retired],
                             [("terminal", "superseded", f"{job.suite}/{job.shard} removed from the active catalog")
                              for job in jobs])
            self.assertEqual([row[0] for row in schedule.db.execute("SELECT selection FROM dispatch_attempt")],
                             [active["selection"]])

    def test_board_refuses_performance_boat_before_preparing_a_kit(self):
        sys.path.insert(0, str(TOOLS))
        from perf_schedule import Job
        from perf_schedule_worker import work_attempt

        with self.assertRaisesRegex(ValueError, "only nightly check shards"):
            Job("awfy", "main", "zen5", 86400, 0, 60, resource="boat")
        for pool in ("boat", "boat-law"):
            with self.subTest(pool=pool):
                request = {"phase": "measure", "pool": pool, "suite": "awfy", "ticket": {}}
                with (patch("perf_schedule_worker.prepare_kit") as prepare,
                      self.assertRaisesRegex(ValueError, "nightly check shard")):
                    work_attempt(request, None, None, None, None)
                prepare.assert_not_called()

    def test_a_boat_check_failure_reaches_the_board_as_the_same_red_as_a_local_one(self):
        sys.path.insert(0, str(TOOLS))
        from perf_board import check_jobs
        from perf_schedule import Job, Schedule

        runtime = runpy.run_path(str(TOOLS / "perf-schedule"))
        Controller, Receiver = runtime["Controller"], runtime["Receiver"]
        suite, sha = "store-disk-bench", "5" * 40

        class Killed(BaseException):
            pass

        def contents_mismatch(w):
            return check_jobs.verdict(1)

        def killed_after_start(w):
            raise Killed

        def guest(argv, env):
            """The check worker as the Boat guest or the controller lane runs it, or 124 when killed."""
            if check is None:
                return 1
            with (patch.dict(os.environ, env), patch.object(sys, "argv", argv),
                  patch.dict(check_jobs.CHECKS, {suite: check})):
                try:
                    return check_jobs.main()
                except Killed:
                    return 124

        def boat_dispatch(argv, work, deadline, *, cwd=None, env=None, stdin=None):
            kit = Path(argv[-2])
            os.chdir(kit)
            try:
                status = guest(["perf-check-worker", "perf-request.json"],
                               {"HIRSEL_PERF_EMIT": str(kit / "perf-board-emit"), "HIRSEL_PERF_SUBMIT": ""})
            finally:
                os.chdir(TOOLS)
            if (kit / "perf-events").is_dir():
                shutil.copytree(kit / "perf-events", work / "returned/perf-events")
            return status

        def controller_lane(argv, work, deadline, *, cwd=None, env=None, stdin=None):
            return guest(["perf-check-worker", str(argv[-1])],
                         {"HIRSEL_PERF_EMIT": "", "HIRSEL_PERF_SUBMIT": env["HIRSEL_PERF_SUBMIT"]})

        def unit_gone(argv, **kwargs):
            return subprocess.CompletedProcess(argv, 0, "LoadState=not-found\n", "")

        cwd = os.getcwd()
        self.addCleanup(os.chdir, cwd)
        self.enterContext(patch.dict(os.environ, {"PATH": os.environ.get("PATH", os.defpath)}))
        for check, expected in ((contents_mismatch, "failed"), (killed_after_start, "timed-out"),
                                (None, "startup-failed")):
            outcomes = {}
            for pool, lane in (("boat-law", boat_dispatch), ("controller", controller_lane)):
                with self.subTest(expected=expected, pool=pool), tempfile.TemporaryDirectory() as directory:
                    root = Path(directory)
                    now = int(time.time())
                    job = Job(suite, "main", pool, 86400, now % 86400, 600, owner="verification",
                              command=("tools/perf-check-worker",))
                    schedule = Schedule(root)
                    self.addCleanup(schedule.close)
                    schedule.select(sha, [job], now, {sha: 0}, canonical=())
                    request, = schedule.claim(now)
                    catalog = root / "catalog.json"
                    catalog.write_text(json.dumps({"hosts": {pool: {}}, "suites": {suite: {
                        "owner": "verification", "shards": {"main": {
                            "kind": "check", "hosts": [pool], "subjects": ["main"]}}}}}))
                    receiver = Receiver(root, catalog)
                    controller = Controller(schedule, root, receiver)
                    with (patch.dict(Controller.launch.__globals__, {"control": unit_gone}),
                          patch("perf_schedule_worker.stage_check_source"),
                          patch("perf_schedule_worker.select_checkout"),
                          patch("perf_schedule_worker.run_logged", side_effect=lane)):
                        controller.launch(request, [])
                        runtime["worker"](SimpleNamespace(attempt=request["id"], repository=root), schedule,
                                          receiver)
                        controller.reconcile(now + 1)
                    status, = receiver.store.check_status(job=suite)
                    outcomes[pool] = status["outcome"]
            self.assertEqual(outcomes, {"boat-law": expected, "controller": expected})

    def test_controller_refuses_toolchain_recipes(self):
        sys.path.insert(0, str(TOOLS))
        from perf_schedule_worker import work_attempt

        for producer, suite in (("language", "awfy"), ("sr", "checkbox")):
            with self.subTest(suite=suite), patch("perf_schedule_worker.command",
                                                side_effect=AssertionError("controller recipe executed")):
                request = {"phase": "kit-prepare", "checkout": "/unused", "sha": "1" * 40,
                           "recipe": {"producer": producer, "suite": suite}}
                with self.assertRaisesRegex(ValueError, "unsupported dispatch phase"):
                    work_attempt(request, None, None, None, None)

    def test_launcher_prepares_the_pinned_checkout_before_the_worker(self):
        sys.path.insert(0, str(TOOLS))
        from perf_schedule_worker import work_attempt

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            work = root / "state" / "dispatch" / "attempt"
            work.mkdir(parents=True)
            repository = root / "controller"
            checkout = root / "state" / "check-checkout"
            sha = "1" * 40
            deadline = object()
            request = {"pool": "controller", "phase": "measure", "suite": "launcher-cgroup",
                       "command": ["tools/perf-check-worker"], "reservation": {}, "sha": sha}
            steps = []

            def select(path, origin, revision, limit):
                self.assertEqual((path, origin, revision, limit), (checkout, repository, sha, deadline))
                steps.append("checkout")

            def prepare(argv, limit, *, cwd):
                self.assertEqual((argv, limit, cwd),
                                 ([sys.executable, checkout / "tools/buck2/prepare.py"], deadline, checkout))
                steps.append("prepare")

            def run(argv, attempt, limit, *, cwd, env):
                self.assertEqual((argv, attempt, limit, cwd),
                                 (["tools/perf-check-worker", work / "request.json"], work, deadline, checkout))
                self.assertEqual(json.loads(argv[-1].read_text())["sha"], sha)
                steps.append("worker")
                return 0

            with (patch("perf_schedule_worker.select_checkout", side_effect=select),
                  patch("perf_schedule_worker.command", side_effect=prepare),
                  patch("perf_schedule_worker.run_logged", side_effect=run)):
                outcome, _ = work_attempt(request, repository, work, deadline, [])
            self.assertEqual((outcome, steps), ("ok", ["checkout", "prepare", "worker"]))

    def test_jobs_share_the_green_build_and_recover_independently(self):
        sys.path.insert(0, str(TOOLS))
        from perf_schedule import Job, Schedule

        now = 1_796_000_400
        sha, next_sha, red = "1" * 40, "2" * 40, "3" * 40
        common, awfy, arena = "//:common", "//:awfy", "//:arena"
        jobs = (
            Job("awfy", "main", "kiln-awfy", 3600, 0, 10, targets=(common, awfy), freshness=21600),
            Job("langarena", "main", "kiln-arena", 3600, 0, 20, targets=(common, arena), freshness=21600),
            Job("r1", "main", "03", 21600, 0, 10),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            schedule = Schedule(root)
            self.addCleanup(schedule.close)
            now = now // 21600 * 21600
            schedule.select(None, jobs, now, {sha: 0}, canonical=())
            self.assertEqual(schedule.claim(now), [], "nothing is green or built yet")
            schedule.select(sha, jobs, now, {sha: 0}, canonical=())
            with ThreadPoolExecutor(max_workers=2) as workers:
                def claim(_):
                    contender = Schedule(root)
                    try:
                        return contender.claim(now)
                    finally:
                        contender.close()

                claims = [run for claims in workers.map(claim, range(2)) for run in claims]
            build = next(run for run in claims if run["phase"] == "build")
            probe = next(run for run in claims if run["suite"] == "r1")
            self.assertEqual(sorted(run["phase"] for run in claims), ["build", "measure"])
            self.assertEqual(build["targets"], sorted((common, arena, awfy)))
            self.assertTrue(schedule.start(build["id"], now + 1))
            self.assertTrue(schedule.start(probe["id"], now + 2))
            self.assertTrue(schedule.finish(probe["id"], "ok", now + 3, {"value": 17}))
            self.assertEqual(schedule.claim(now + 3), [])
            artifacts = {name: {"sha256": str(index)} for index, name in enumerate((common, awfy, arena))}
            self.assertTrue(schedule.finish(build["id"], "ok", now + 4, {"artifacts": artifacts}))
            selected = {run["suite"]: run for run in schedule.claim(now + 5)}
            self.assertEqual(set(selected), {"awfy", "langarena"})
            for run in selected.values():
                self.assertTrue(schedule.start(run["id"], now + 6))
                self.assertEqual(run["sha"], sha)
                self.assertEqual(run["artifacts"][common], artifacts[common])

            arena_id = selected["langarena"]["id"]
            awfy_id = selected["awfy"]["id"]
            self.assertTrue(schedule.finish(arena_id, "ok", now + 618, {"value": 43}))
            stale, = schedule.expired(now + 618)
            self.assertEqual(stale["id"], awfy_id)
            self.assertTrue(schedule.finish(awfy_id, "timeout", now + 618, {"phase": "measure"}))
            self.assertFalse(schedule.finish(awfy_id, "ok", now + 619, {"value": 99}))
            self.assertEqual(schedule.attempt(arena_id)["result"], {"value": 43})

            # Main moves on to a head the sentinel has red: the green build keeps serving.
            moved = {red: 0, sha: 1}
            for hours in range(1, 6):
                tick = now + 3600 * hours
                schedule.select(sha, jobs, tick, moved, canonical=())
                self.assertEqual(schedule.claim(tick), [])
            tick = now + 21606
            schedule.select(sha, jobs, tick, moved, canonical=())
            fresh = schedule.claim(tick)
            self.assertEqual({(run["suite"], run["phase"], run["sha"]) for run in fresh},
                             {(suite, "measure", sha) for suite in ("awfy", "langarena", "r1")})
            schedule.select(next_sha, jobs, tick + 3600, {next_sha: 0, red: 1, sha: 2}, canonical=())
            rebuild, = schedule.claim(tick + 3600)
            self.assertEqual((rebuild["phase"], rebuild["sha"]), ("build", next_sha))
            self.assertEqual(rebuild["checkout"], build["checkout"])

    def test_shared_build_cleans_checkout_outputs_but_keeps_snapshot_and_log(self):
        sys.path.insert(0, str(TOOLS))
        import shutil
        import time
        from perf_build import Deadline, command
        from perf_schedule_worker import build

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            checkout, work = root / "build-checkout", root / "attempt"
            work.mkdir()
            buck = checkout / ".buck2/bin/buck2"
            buck.parent.mkdir(parents=True)
            buck.touch()
            pins = checkout / "buck-out/measurement"
            pins.mkdir(parents=True)
            (pins / "interrupted").write_text("interrupted build")
            output = checkout / "buck-out/v2/art/example"
            log = work / "build.pb.zst"
            cleans = []

            def execute(argv, deadline, *, cwd=None, **options):
                if argv[0] == buck:
                    self.assertEqual((argv[1:], cwd), (["clean"], checkout))
                    cleans.append(sorted(path.name for path in pins.iterdir()))
                    if output.parent.exists():
                        shutil.rmtree(output.parent)
                elif argv[0] != "git":
                    return command(argv, deadline, cwd=cwd, **options)

            def submit(*_args, **_kwargs):
                self.assertFalse(pins.exists(), "an interrupted build's pins survived the pre-build clean")
                output.parent.mkdir(parents=True)
                output.write_text("fresh artifact")
                pins.mkdir()
                (pins / "fresh").write_text("fresh pin")
                log.write_text("Buck event log")
                return {"outputs": {"root//:example": str(output)}, "returncode": 0}

            request = {"checkout": str(checkout), "phase": "build", "sha": "1" * 40,
                       "targets": ["//:example"], "platform": "//tools/buck2:release"}
            deadline = Deadline(time.monotonic, time.monotonic() + 10)
            with (patch("perf_schedule_worker.command", side_effect=execute),
                  patch("perf_schedule_worker.submit_inputs", side_effect=submit)):
                outcome, receipt = build(request, root, work, deadline)
            self.assertEqual(outcome, "ok")
            self.assertEqual(cleans, [["interrupted"], ["fresh"]])
            self.assertFalse(output.exists())
            self.assertFalse(pins.exists())
            self.assertEqual(Path(receipt["artifacts"]["//:example"]["path"]).read_text(), "fresh artifact")
            self.assertEqual(log.read_text(), "Buck event log")

    def test_tick_reclaims_shared_snapshot_after_last_consumer_expires(self):
        sys.path.insert(0, str(TOOLS))
        from perf_schedule import CANONICAL_TARGETS, Job, Schedule

        runtime = runpy.run_path(str(TOOLS / "perf-schedule"))
        sha, target, now = "1" * 40, CANONICAL_TARGETS[0], 3600
        jobs = tuple(Job(suite, "main", "controller", 3600, 0, 10, targets=(needed,),
                         owner="fixture", command=("external",), arguments={"external": True})
                     for suite, needed in (("first", target), ("second", target), ("broken", "//:missing")))
        suites = {job.suite: {"owner": job.owner, "shards": {"main": {
            "kind": "check", "hosts": ["controller"], "subjects": ["main"],
        }}} for job in jobs}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            schedule = Schedule(root)
            self.addCleanup(schedule.close)
            schedule.select(sha, jobs, now, {sha: 0})
            build, = schedule.claim(now)
            self.assertTrue(schedule.start(build["id"], now))
            work = root / "dispatch" / build["id"]
            snapshot = work / "artifacts"
            snapshot.mkdir(parents=True)
            executable = snapshot / "shared"
            executable.write_text("shared build output")
            for name in ("request.json", "result.json", "build.log"):
                (work / name).write_text(name)
            self.assertTrue(schedule.finish(build["id"], "build-error", now,
                                            {"artifacts": {label: {"path": str(executable)}
                                                           for label in CANONICAL_TARGETS}}))
            catalog = root / "catalog.json"
            catalog.write_text(json.dumps({"hosts": {"controller": {}}, "suites": suites}))
            receiver = runtime["Receiver"](root, catalog)
            receiver.store.clock = lambda: runtime["utc"](now)
            controller = runtime["Controller"](schedule, root, receiver, clock=lambda: now)

            now += 1
            controller.tick(sha, jobs, {sha: 0})
            first, = schedule.active()
            first_work = root / "dispatch" / first["id"]
            self.assertEqual(Path(json.loads((first_work / "request.json").read_text())["artifacts"][target]["path"]),
                             executable)
            (first_work / "result.json").write_text(json.dumps({"outcome": "failed-oracle", "ended": now, "detail": {}}))
            now += 1
            controller.tick(sha, jobs, {sha: 0})
            second, = schedule.active()
            self.assertEqual(second["suite"], "second")
            self.assertEqual(executable.read_text(), "shared build output")

            now = second["deadline"]
            controller.tick(sha, jobs, {sha: 0})
            self.assertEqual(receiver.terminal(second["id"])["state"], "fenced")
            self.assertEqual(schedule.active(), [])
            self.assertFalse(snapshot.exists(), "the last consumer expired but its snapshot stayed on disk")
            for name in ("request.json", "result.json", "build.log"):
                self.assertEqual((work / name).read_text(), name)
            self.assertTrue((first_work / "result.json").is_file())

            schedule.select(sha, jobs, 7200, {sha: 0}, canonical=(target,))
            replacement, = schedule.claim(7200)
            self.assertEqual((replacement["phase"], replacement["sha"], replacement["targets"]),
                             ("prepare", sha, [target]))

    def test_suites_selected_across_a_moving_main_share_one_green_build(self):
        """A head lands every five minutes, the sentinel passes every third one fifteen minutes
        late, and one release build takes forty (11-30: 65 red builds, six suites on six SHAs).

        Every waiting suite follows the build SHA until that build starts, so one build serves
        all of them, and only heads the sentinel built green are ever built."""
        sys.path.insert(0, str(TOOLS))
        from perf_schedule import Job, Schedule

        suites = ("awfy", "langarena", "structures", "compile")
        jobs = tuple(Job(suite, "main", "kiln", 3600, 600 * index, 600, targets=(f"//:{suite}",))
                     for index, suite in enumerate(suites))
        start = 1_796_000_400 // 3600 * 3600
        heads = [f"{step + 1:040x}" for step in range(6 * 12)]
        building, built, measured = {}, [], []
        with tempfile.TemporaryDirectory() as directory:
            schedule = Schedule(Path(directory))
            self.addCleanup(schedule.close)
            for step in range(len(heads)):
                now = start + 300 * step
                for attempt, (done, targets) in list(building.items()):
                    if done <= now:
                        artifacts = {target: {"sha256": target} for target in targets}
                        self.assertTrue(schedule.finish(attempt, "ok", now, {"artifacts": artifacts}))
                        del building[attempt]
                checked = step - 3
                green = heads[checked - checked % 3] if checked >= 0 else None
                distance = {sha: age for age, sha in enumerate(reversed(heads[:step + 1]))}
                schedule.select(green, jobs, now, distance, canonical=("//:common",))
                for run in schedule.claim(now):
                    self.assertTrue(schedule.start(run["id"], now))
                    if run["phase"] == "measure":
                        measured.append((run["suite"], run["sha"]))
                        self.assertTrue(schedule.finish(run["id"], "ok", now, {"value": 1}))
                    else:
                        self.assertEqual(run["sha"], green, "built a head the sentinel has not passed")
                        built.append(run["sha"])
                        building[run["id"]] = (now + 2400, run["targets"])
        self.assertEqual(len(built), len(set(built)), built)
        self.assertLessEqual(len(built), 9, "one forty-minute build at a time over six hours")
        for suite in suites:
            runs = [sha for name, sha in measured if name == suite]
            self.assertGreaterEqual(len(runs), 4, measured)
            self.assertLessEqual(set(runs), set(built))
        first = {sha for _, sha in measured[:len(suites)]}
        self.assertEqual(len(first), 1, "suites selected at four slots waited for four builds")

    def test_infrastructure_retries_once_with_a_fresh_lease(self):
        sys.path.insert(0, str(TOOLS))
        from perf_schedule import Job, Schedule
        from perf_board_transport import PREFIX, submit
        from base64 import b64decode
        from uuid import uuid4
        runtime = runpy.run_path(str(TOOLS / "perf-schedule"))
        Controller, Receiver, utc = (runtime[name] for name in ("Controller", "Receiver", "utc"))

        job = Job("checkbox", "main", "04", 3600, 0, 40, owner="fixture")
        with tempfile.TemporaryDirectory() as directory:
            schedule = Schedule(Path(directory))
            self.addCleanup(schedule.close)
            schedule.select("1" * 40, (job,), 3600, {"1" * 40: 0}, canonical=())
            first, = schedule.claim(3600)
            catalog = Path(directory) / "catalog.json"
            catalog.write_text(json.dumps({"hosts": {"04": {}}, "suites": {"checkbox": {"owner": "fixture",
                "shards": {"main": {"kind": "perf", "hosts": ["04"], "rows": {"checksum": {"contract": "a" * 64,
                    "rounds": 1, "engines": {"hirsel": {}}, "metrics": {"count": {"unit": "B", "direction": "cost",
                        "aggregation": "single", "integer": True, "zero": True}}}}}}}}}))
            receiver = Receiver(Path(directory), catalog)
            receiver.store.clock = lambda: utc(3600)
            receiver.issue(first, [])
            controller = Controller(schedule, Path(directory), receiver)
            with patch.object(controller, "live_unit", return_value=True):
                controller.reconcile(3720)
                self.assertEqual(schedule.claim(3720), [])
                self.assertEqual(receiver.terminal(first["id"])["state"], "open")
            with patch.object(controller, "live_unit", return_value=False):
                controller.reconcile(3721)
            self.assertEqual(receiver.terminal(first["id"])["state"], "fenced")
            self.assertEqual(schedule.claim(3780), [])
            retry, = schedule.claim(3781)
            self.assertNotEqual(retry["id"], first["id"])
            self.assertEqual(retry["selected"], first["selected"])
            self.assertFalse(schedule.start(first["id"], 3782))
            receiver.issue(retry, [])
            claimed = receiver.claim(retry, 3822)
            self.assertEqual((claimed["retry"], claimed["lease_until"]), (1, utc(3822).replace("+00:00", "Z")))
            event = {key: claimed[key] for key in ("attempt_id", "catalog_revision", "suite", "shard", "commit")}
            event.update(kind="finish", schema="hirsel.perf/1", event_id=str(uuid4()), disposition="lost",
                         sample_event_ids=[], finished_at=utc(3783), reason="worker lost")
            source = Path(directory) / "event.json"
            source.write_text(json.dumps(event, indent=2) + "\n")
            stream = subprocess.check_output(["python3", TOOLS / "perf_board_transport.py", source], cwd=directory)
            wire = b64decode(stream.removeprefix(PREFIX))
            self.assertEqual(wire, source.read_bytes())
            submit(receiver.submit_argv(job.owner), wire, retry["id"])
            submit(receiver.submit_argv(job.owner), source.read_bytes(), retry["id"])
            with patch.object(controller, "live_unit", return_value=False):
                controller.reconcile(3901)
            self.assertEqual(schedule.attempt(retry["id"])["result"]["receiver"]["finish_event_id"], event["event_id"])
            self.assertEqual(schedule.claim(7200), [])

    def test_law_queue_omits_members_with_separately_owned_tests(self):
        sys.path.insert(0, str(TOOLS))
        from perf_board.check_jobs import law_queue

        members = ["fleet", "jwtbind", "lease_directory", "replay", "replay_receive_laws",
                   "runner", "runner/fixtures", "runner/fixtures/sized_room",
                   "store", "store-archive-tool", "store-crash", "wasm_numbers", "wire", "new_package"]
        law_board = SimpleNamespace(
            WORKSPACE=Path("core/programs"),
            hcfg=SimpleNamespace(projected=lambda *_: {"value": {"members": members}}),
            external_pins=SimpleNamespace(COHORTS={"realtime": None}),
        )
        with patch.dict(sys.modules, {"law_board": law_board}):
            self.assertEqual(law_queue()["laws"],
                             ["package/fleet", "package/jwtbind", "package/replay_receive_laws",
                              "package/runner", "package/store",
                              "package/new_package", "pins/realtime"])

    def test_law_shards_pack_by_observed_cost_within_the_attempt_budget(self):
        sys.path.insert(0, str(TOOLS))
        from perf_board.deployment import check_plan, law_capacity, pack_law_shards
        from perf_schedule_worker import law_manifest_entries

        # Hand-derived: the 7,200 s Laws budget gives 5,400 s per VM. runner (4,500 s) and
        # store (3,000 s) each exceed half of it, so each runs alone. The eight 100 s
        # subjects and the 600 s pin shard (1,400 s in all) share one VM.
        light = [f"package/light{i}" for i in range(8)]
        shards = {name: {"kind": "check", "subjects": [name]}
                  for name in ["package/runner", "package/store", *light]}
        shards["pins/realtime"] = {"kind": "check", "subjects": ["pins/realtime", "pins/realtime/quic"]}
        observed = {"package/runner": 4500, "package/store": 3000} | {name: 100 for name in light}
        self.assertEqual(law_capacity(7200), 5400)
        packed = pack_law_shards(shards, observed, 5400)
        groups = sorted(sorted(arguments["law_subjects"]) for _name, _policy, arguments in packed)
        self.assertEqual(groups, [sorted([*light, "pins/realtime"]), ["package/runner"], ["package/store"]])
        self.assertTrue(all(sum(arguments["law_subject_seconds"].values()) <= 5400
                            for _name, _policy, arguments in packed))

        settings = {
            "checks": {},
            "peers": "/unused",
            "placements": {"boat-law": {"host": "boat-law", "resource": "boat-law"}},
        }
        manifest = {
            "jobs": {"laws": {"seconds": 7200, "targets": ("//:hirsel-toolchain",),
                              "placement": "boat-law", "cadence": "nightly", "worker": "tools/perf-check-worker"}},
            "catalog": {"suites": {"laws": {"owner": "verification", "shards": shards}}},
        }
        planned = list(check_plan(settings, manifest, observed))
        self.assertCountEqual([subject for _suite, _shard, _owner, policy, _job in planned
                               for subject in policy["subjects"]],
                              [subject for policy in shards.values() for subject in policy["subjects"]])
        for _suite, _shard, _owner, _policy, job in planned:
            request = {"id": "12345678-1234-4123-8123-123456789abc"} | job["arguments"]
            entries = law_manifest_entries(request, Path("/tmp/kit"), Path("/tmp/returned"))
            self.assertLessEqual(sum(entry["seconds"] for entry in entries), job["arguments"]["batch_seconds"])
            self.assertLess(job["arguments"]["batch_seconds"], job["seconds"])


class PerfBoardPageTest(unittest.TestCase):
    def test_nightly_health_records_an_explicit_denominator(self):
        sys.path.insert(0, str(TOOLS))
        from perf_board.render import publish
        from perf_board_fixture import Feed

        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            feed = Feed(base / "state", {"laws": {"owner": "verification", "shards": {
                "nightly": {"kind": "check", "hosts": ["controller"], "subjects": ["law"]},
            }}})
            path = base / "PERF.md"
            publish(feed.store, feed.catalog, path)
            self.assertIn("0 rows admitted", path.read_text())
            stage = feed.store.base / "nightly"
            stage.mkdir()
            (stage / "latest.json").write_text(json.dumps({
                "head": "a" * 40, "outcome": "complete", "measured": 11,
                "admitted": 12, "admitted_week_ago": 13, "families": {},
            }))
            publish(feed.store, feed.catalog, path)
            self.assertIn("11/12 admitted rows measured · admitted a week ago 13", path.read_text())
            self.assertEqual(path.read_text().count("Correctness ·"), 1)
            self.assertEqual(path.read_text().count("Nightly ·"), 1)
            (stage / "latest.json").write_text(json.dumps({
                "head": "b" * 40, "outcome": "deferred-capacity", "measured": 0,
                "admitted": 0, "admitted_week_ago": None, "families": {},
            }))
            publish(feed.store, feed.catalog, path)
            line = "Nightly · deferred-capacity at bbbbbbbbbbbb · 0 rows admitted · admitted a week ago unavailable"
            self.assertIn(line, path.read_text().splitlines())

    def test_submit_publishes_only_dirty_updates_and_never_blocks_on_renderer_lock(self):
        """12-01 Boat relay timeouts (#1593/#1594): perf-board submit ran a 10 s publish_live
        under an exclusive renderer.lock on every submit (including 73–145 idempotent replay
        submits in reproduce_events), and board_snapshot re-parsed the full catalog per scope
        and materialized the accepted_value view on every _decisions lookup.

        A snapshot must parse each catalog revision at most once and look up baseline decisions
        by index; submit must publish dirty changes when uncontended, skip publication on clean
        idempotent replays, and defer cleanly without blocking when renderer.lock is held."""
        import fcntl
        sys.path.insert(0, str(TOOLS))
        from perf_board.catalog import Catalog
        from perf_board.store import Store
        from perf_board_fixture import Feed, INSTRUCTIONS, suite

        row = {"contract": "1" * 64, "rounds": 1, "engines": {"hirsel": {"toolchain": None}},
               "metrics": {"instructions": dict(INSTRUCTIONS, gate={"percent": 2})}}
        booked = suite({"mandelbrot": row})
        booked["shards"]["main"]["hosts"] = ["boat", "kiln"]
        commits = [letter * 40 for letter in "abc"]
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            state = base / "state"
            page = base / "PERF.md"
            feed = Feed(state, {"awfy": booked, "langarena": booked})
            (state / "catalog.json").write_bytes(feed.catalog.raw)
            (state / "registrations.json").write_text("[]\n")
            (state / "publication.json").write_text(json.dumps({"page": str(page)}))

            for name in ("awfy", "langarena"):
                for host in ("boat", "kiln"):
                    first = feed.ticket(name, commits[0], 1, [], host=host)
                    feed.finish(first, [feed.sample(first, "mandelbrot", "hirsel", feed.now, instructions=500)])
                    second = feed.ticket(name, commits[1], 2, [commits[0]], host=host)
                    feed.finish(second, [feed.sample(second, "mandelbrot", "hirsel", feed.now, instructions=505)])

            # Snapshot parses each stored catalog revision at most once (0 when passed in)
            # and _decisions uses indexed lookups rather than materializing accepted_value.
            store = Store(state, clock=lambda: feed.now)
            with patch("perf_board.reader.Catalog", wraps=Catalog) as parsed:
                snap = store.board_snapshot(feed.catalog)
                self.assertEqual(parsed.call_count, 0)
                self.assertEqual(len(snap["scopes"]), 4)
            with store.snapshot() as db:
                plan = [r["detail"] for r in db.execute("""EXPLAIN QUERY PLAN
                    SELECT c.metric,c.verdict,c.anchor,c.trend,c.trend_count,c.baseline_attempt_id,
                           o.value,o.unit,s.event_id,a.commit_sha,s.measured_at,s.evidence
                    FROM comparison c
                    LEFT JOIN publication p
                        ON p.attempt_id=c.baseline_attempt_id AND p.row=c.row AND p.engine='hirsel'
                    LEFT JOIN observation o
                        ON o.attempt_id=p.attempt_id AND o.row=p.row AND o.engine=p.engine AND o.metric=c.metric
                    LEFT JOIN sample s
                        ON s.attempt_id=o.attempt_id AND s.row=o.row AND s.engine=o.engine
                    LEFT JOIN attempt a
                        ON a.attempt_id=s.attempt_id
                    WHERE c.attempt_id=? AND c.row=?""", (second["attempt_id"], "mandelbrot"))]
                self.assertFalse(any("MATERIALIZE" in step or "SCAN " in step for step in plan), plan)

            third = feed.ticket("awfy", commits[2], 3, commits[:2], host="boat")
            cli = [sys.executable or "python3", str(TOOLS / "perf-board"), "--state", str(state),
                   "--owner", third["owner"]]
            event = {
                "schema": "hirsel.perf/1", "kind": "sample", "event_id": "00000000-0000-4000-8000-000000000001",
                "attempt_id": third["attempt_id"], "catalog_revision": third["catalog_revision"],
                "suite": "awfy", "shard": "main", "commit": commits[2], "row": "mandelbrot",
                "engine": "hirsel", "contract": row["contract"], "cohort": third["cohort"],
                "host": {"class": "boat", "id": "vm-a", "cpu_model": "EPYC", "core_kind": "physical",
                         "cpus": {"measure": [2]}, "kernel": "6.18", "environment": "2" * 64},
                "pins": {"toolchain": commits[2]}, "started_at": feed.now, "measured_at": feed.now,
                "rounds": 1, "failures": 0, "status": "ok", "evidence": "e/s.json",
                "metrics": {"instructions": {"value": 510, "unit": "instructions:u"}},
            }
            wire = json.dumps(event).encode()

            # 1. Dirty submit with lock free publishes immediately.
            subprocess.run(cli + ["submit"], input=wire, check=True, stdout=subprocess.DEVNULL, timeout=10)
            self.assertTrue(page.is_file())
            self.assertIn("Nightly · 0 rows admitted", page.read_text())
            self.assertFalse(store.publication_pending(page))
            first_mtime = page.stat().st_mtime_ns

            # 2. Idempotent replay sees clean state and does not touch renderer.lock or rewrite page.
            with (state / "renderer.lock").open("a") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                subprocess.run(cli + ["submit"], input=wire, check=True, stdout=subprocess.DEVNULL, timeout=5)
            self.assertEqual(page.stat().st_mtime_ns, first_mtime)

            # 3. Dirty submit while another renderer holds renderer.lock commits and exits 0 without blocking.
            finish = {
                "schema": "hirsel.perf/1", "kind": "finish", "event_id": "00000000-0000-4000-8000-000000000002",
                "attempt_id": third["attempt_id"], "catalog_revision": third["catalog_revision"],
                "suite": "awfy", "shard": "main", "commit": commits[2],
                "finished_at": feed.now, "disposition": "ok", "sample_event_ids": [event["event_id"]],
            }
            with (state / "renderer.lock").open("a") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                result = subprocess.run(cli + ["submit"], input=json.dumps(finish).encode(),
                                        capture_output=True, timeout=5)
                self.assertEqual(result.returncode, 0, result.stderr.decode())
            self.assertEqual(store.terminal(third["attempt_id"])["state"], "finished")
            self.assertTrue(store.publication_pending(page))

    def test_laws_show_the_newest_active_failure_and_retire_deleted_subjects(self):
        sys.path.insert(0, str(TOOLS))
        from perf_board.catalog import Catalog
        from perf_board.render import publish
        from perf_board_fixture import Feed, INSTRUCTIONS, suite

        row = {"contract": "1" * 64, "rounds": 1, "engines": {"hirsel": {"toolchain": None}},
               "metrics": {"instructions": INSTRUCTIONS}}
        shards = {
            shard: {"kind": "check", "hosts": ["boat"], "subjects": subjects}
            for shard, subjects in {
                "package/doc": ["package/doc"],
                "package/store": ["package/store"],
                "pins/realtime": ["pins/realtime", "pins/realtime/dtls"],
            }.items()
        }
        laws_with_doc = {"owner": "verification", "shards": shards}
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            feed = Feed(base / "state", {"awfy": suite({"mandelbrot": row}), "laws": laws_with_doc})
            tickets = {shard: feed.ticket("laws", "a" * 40, 1, shard=shard) for shard in shards}
            for shard, subject, second, checked, error in (
                ("package/store", "package/store", "00", 20, "store law failed"),
                ("pins/realtime", "pins/realtime", "00", 0, None),
                ("pins/realtime", "pins/realtime/dtls", "00.5", 5, "dtls law failed"),
                ("package/doc", "package/doc", "01", 10, "doc@1/tests/d10_open_current_payload"),
            ):
                feed.now = f"2026-11-30T08:00:{second}Z"
                feed.submit(feed.event(
                    tickets[shard], "check", subject=subject, observed_at=feed.now, started_at=feed.now,
                    finished_at=feed.now, checked=checked, expected=checked or 1,
                    outcome="failed" if error else "ok", complete=True,
                    first_error=error, evidence=f"laws/{subject}/run.log",
                ))
            page = base / "board.md"
            publish(feed.store, feed.catalog, page)
            self.assertIn("package/doc", page.read_text())

            laws_without_doc = laws_with_doc | {"shards": {
                shard: spec for shard, spec in shards.items() if shard != "package/doc"
            }}
            updated = Catalog({"hosts": {"boat": {}}, "suites": {
                "awfy": suite({"mandelbrot": row}), "laws": laws_without_doc,
            }})
            publish(feed.store, updated, page)
            rendered = page.read_text()
            self.assertNotIn("package/doc", rendered)
            self.assertIn("Laws failed, 25/26 checked", rendered)
            self.assertIn("pins/realtime/dtls at aaaaaaaa · dtls law failed", rendered)
            self.assertNotIn("store law failed", rendered)


if __name__ == "__main__":
    unittest.main()
