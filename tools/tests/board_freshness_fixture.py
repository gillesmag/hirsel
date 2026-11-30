"""Fixture helpers for board freshness and publication laws."""

import json
from pathlib import Path
import sys
import tempfile
from unittest.mock import patch

TOOLS = Path(__file__).resolve().parents[1]


def assert_page_publication(test):
    sys.path.insert(0, str(TOOLS))
    from perf_board import output
    from perf_board.check_jobs import Worker, verdict
    from perf_board.page import Timing
    from perf_board.render import publish
    from perf_board.store import Store
    from perf_board_fixture import Feed, INSTRUCTIONS, LAWS, suite

    with tempfile.TemporaryDirectory() as temporary:
        base = Path(temporary)
        path = base / "board.md"
        row = {
            "contract": "1" * 64, "rounds": 1, "engines": {"hirsel": {"toolchain": None}, "rust": {}},
            "required_peers": ["rust"], "metrics": {"instructions": INSTRUCTIONS},
        }
        feed = Feed(base / "state", {"awfy": suite({"mandelbrot": row}), "laws": LAWS})
        store, catalog = feed.store, feed.catalog
        timing = {("awfy", "main", "boat"): Timing.for_cadence(
            "hourly", initial_due="2026-11-30T08:00:00Z", next_due="2026-11-30T11:00:00Z")}
        commits = [letter * 40 for letter in "abcde"]

        def render():
            return publish(store, catalog, path, timing=timing, evidence_root=base / "evidence")

        def acquire(generation, measured=None):
            ticket = feed.ticket("awfy", commits[generation - 1], generation, commits[:generation - 1])
            if measured is None:
                feed.finish(ticket, disposition="not-ready", reason="RE inputs unavailable")
                return []
            samples = [feed.sample(ticket, "mandelbrot", engine, measured, instructions=value)
                       for engine, value in (("hirsel", 500), ("rust", 250))]
            feed.finish(ticket, samples)
            return samples

        def alert_log():
            file = store.base / "alerts/2026-11-30.jsonl"
            return [json.loads(line) for line in file.read_text().splitlines()]

        render()
        test.assertIn("0/2 fresh · boat · next due 2026-11-30 11:00:00Z", path.read_text())
        test.assertIn("never complete", path.read_text())
        feed.now = "2026-11-30T08:00:01Z"
        render()
        test.assertEqual([(a["rule"], a["transition"]) for a in alert_log()], [("missing-initial", "opened")] * 2)

        feed.now = "2026-11-30T08:05:00Z"
        first = acquire(1, "2026-11-30T08:01:00Z")
        feed.now = "2026-11-30T09:00:00Z"
        acquire(2)
        law_ticket = feed.ticket("laws", "d" * 40, 1, shard="store")
        worker = Worker({"ticket": law_ticket, "evidence_output": str(base / "law"), "evidence_dir": "laws"})
        code = worker.command(["python3", "-c", "import threading; threading.Event().wait()"],
                              timeout=0.1, affinity=None)
        test.assertEqual(code, 124)
        feed.record_laws(law_ticket, verdict(code))
        feed.record_vopr("2026-11-30T07:00:00Z", seeds=1200, outcome="ok")
        feed.record_vopr(feed.now, seeds=0, outcome="zero-seeds")
        page_generation = render()
        shown = path.read_text()
        test.assertIn("Measured through 2026-11-30 08:01:00Z · latest valid 2026-11-30 08:01:00Z", shown)
        test.assertIn(f"[500](evidence/{first[0]['attempt_id']}/hirsel.json ", shown)
        test.assertIn("aaaaaaaa · vm-a · 2026-11-30 08:01:00Z", shown)
        test.assertIn("bbbbbbbb · not-ready · 2026-11-30 09:00:00Z · RE inputs unavailable", shown)
        test.assertIn("Laws · timed-out · 3/4 checked · [store · exit 124]", shown)
        test.assertIn("VOPR · [nightly · zero-seeds · 0/1200 seeds", shown)
        test.assertIn("last full sweep 2026-11-30 07:00:00Z · Boat capacity", shown)
        test.assertIn("2.000× Rust", shown)
        test.assertEqual([(a["rule"], a["transition"]) for a in alert_log()[2:]],
                         [("missing-initial", "recovered")] * 2)

        feed.now = "2026-11-30T10:01:01Z"
        with patch.object(output.os, "replace", side_effect=OSError("interrupted before replace")):
            with test.assertRaisesRegex(OSError, "interrupted before replace"):
                render()
        test.assertEqual(path.read_text(), shown)
        test.assertEqual(store.board_snapshot(catalog)["rendered_generation"], page_generation)
        with patch.object(store, "acknowledge_alerts", side_effect=OSError("interrupted after export")):
            with test.assertRaisesRegex(OSError, "interrupted after export"):
                render()
        stale = path.read_text()
        test.assertIn("0/2 fresh", stale)
        test.assertNotIn("2.000× Rust", stale)
        test.assertIn(f"[500](evidence/{first[0]['attempt_id']}/hirsel.json ", stale)
        exported = alert_log()
        test.assertEqual([(a["rule"], a["transition"]) for a in exported[4:]], [("stale", "opened")] * 2)
        feed.submit(first[0])
        render()
        test.assertEqual(alert_log(), exported)

        feed.now = "2026-11-30T10:10:00Z"
        current = acquire(3, feed.now)
        render()
        test.assertIn("cccccccc · vm-a · 2026-11-30 10:10:00Z", path.read_text())
        test.assertIn("2.000× Rust", path.read_text())
        test.assertEqual([(a["rule"], a["transition"]) for a in alert_log()[6:]], [("stale", "recovered")] * 2)

        feed.now = "2026-11-30T10:11:00Z"
        lost = feed.ticket("awfy", commits[3], 4, commits[:3])
        row = feed.sample(lost, "mandelbrot", "hirsel", feed.now, instructions=505)
        store.fence(lost["attempt_id"], "worker disappeared after delivering a row")
        render()
        test.assertIn(f"[505](evidence/{lost['attempt_id']}/hirsel.json ", path.read_text())
        test.assertIn("worker disappeared", path.read_text())

        feed.now = "2026-11-30T10:12:00Z"
        latest = acquire(5, feed.now)
        generation = render()
        published, exported = path.read_bytes(), alert_log()
        store = feed.store = Store(store.base, clock=lambda: feed.now)
        feed.submit(row)
        test.assertEqual(render(), generation)
        test.assertEqual(path.read_bytes(), published)
        test.assertEqual(alert_log(), exported)
        with store.snapshot() as db:
            decision = db.execute("""SELECT baseline_attempt_id FROM comparison
                WHERE attempt_id=? AND row='mandelbrot' AND metric='instructions'""",
                (latest[0]["attempt_id"],)).fetchone()
        test.assertEqual(decision[0], current[0]["attempt_id"])
        test.assertIn("eeeeeeee · vm-a · 2026-11-30 10:12:00Z", path.read_text())
        test.assertIn("Laws · timed-out · 3/4 checked", path.read_text())
        test.assertIn("last full sweep 2026-11-30 07:00:00Z", path.read_text())



def assert_canary_qualification(test):
    sys.path.insert(0, str(TOOLS))
    from perf_board.page import Timing
    from perf_board.render import publish
    from perf_board_fixture import Feed, INSTRUCTIONS, suite

    with tempfile.TemporaryDirectory() as temporary:
        base = Path(temporary)
        row = {"contract": "2" * 64, "rounds": 1, "seed_samples": 3, "engines": {"hirsel": {"toolchain": None}},
               "metrics": {"instructions": dict(INSTRUCTIONS, gate={"percent": 2})}}
        feed = Feed(base / "state", {"fast-slice": suite({"startup": row})})
        path = base / "board.md"
        timings = {("fast-slice", "main", "boat"): Timing.for_cadence("hourly", initial_due=feed.now, tip_lag=4)}
        seed, tip = "a" * 40, "b" * 40

        for index, value in enumerate((100, 101, 102, 103)):
            feed.now = f"2026-11-30T08:{index:02d}:00Z"
            commit = seed if index < 3 else tip
            ticket = feed.ticket("fast-slice", commit, index + 1, [seed] if commit == tip else [])
            sample = feed.sample(ticket, "startup", "hirsel", feed.now, instructions=value)
            feed.finish(ticket, [sample])
            feed.submit(sample)
            publish(feed.store, feed.catalog, path, timing=timings, evidence_root=base / "evidence")
            shown = path.read_text()
            if index < 2:
                test.assertIn("0/1 fresh", shown)
                test.assertIn("Hirsel qualifying", shown)
                test.assertNotIn(f"[{value}]", shown)
            else:
                test.assertIn("1/1 fresh", shown)
                test.assertIn(f"[{value}](evidence/", shown)
        test.assertIn("Canary tip lag 4 commits", shown)
        test.assertIn("+0.98%<br>Previous [102]", shown)
        test.assertIn("Hirsel only", shown)
