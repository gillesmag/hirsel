#!/usr/bin/env python3
"""Exercise scheduling, restart, freshness and publication against a temporary store."""
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import runpy

from board_freshness_fixture import assert_page_publication, assert_canary_qualification

TOOLS = Path(__file__).resolve().parents[1]


class PerfScheduleLaw(unittest.TestCase):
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

    def test_jobs_share_the_green_build_and_recover_independently(self):
        sys.path.insert(0, str(TOOLS))
        from perf_schedule import Job, Schedule

        now = 1_796_000_400
        sha, next_sha, red = "1" * 40, "2" * 40, "3" * 40
        common, awfy, arena = "//:common", "//:awfy", "//:arena"
        jobs = (
            Job("awfy", "main", "boat", 3600, 0, 10, targets=(common, awfy), freshness=21600),
            Job("langarena", "main", "boat", 3600, 0, 20, targets=(common, arena), freshness=21600),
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

    def test_suites_selected_across_a_moving_main_share_one_green_build(self):
        """A head lands every five minutes, the sentinel passes every third one fifteen minutes
        late, and one release build takes forty (11-30: 65 red builds, six suites on six SHAs).

        Every waiting suite follows the build SHA until that build starts, so one build serves
        all of them, and only heads the sentinel built green are ever built."""
        sys.path.insert(0, str(TOOLS))
        from perf_schedule import Job, Schedule

        suites = ("awfy", "langarena", "structures", "compile")
        jobs = tuple(Job(suite, "main", "boat", 3600, 600 * index, 600, targets=(f"//:{suite}",))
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



class PerfBoardPageTest(unittest.TestCase):
    def test_delayed_publication_ages_samples_and_exports_each_transition_once(self):
        assert_page_publication(self)

    def test_canary_waits_for_three_acquisitions_and_keeps_qualified_values(self):
        assert_canary_qualification(self)


if __name__ == "__main__":
    unittest.main()
