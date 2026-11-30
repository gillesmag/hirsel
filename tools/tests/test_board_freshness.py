#!/usr/bin/env python3
"""Exercise the nightly wrapper and the missed-run check against a fixture board."""
import io
from concurrent.futures import ThreadPoolExecutor
import json
import os
import shlex
from pathlib import Path
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import runpy

from board_freshness_fixture import assert_page_publication, assert_canary_qualification, without_host_mise

TOOLS = Path(__file__).resolve().parents[1]


class PerfScheduleLaw(unittest.TestCase):
    def test_pinned_jobs_share_ready_artifacts_and_recover_independently(self):
        sys.path.insert(0, str(TOOLS))
        from perf_schedule import Job, Schedule

        now = 1_796_000_400
        sha, next_sha = "1" * 40, "2" * 40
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
            schedule.select(sha, jobs, now, canonical=())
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

            for hours in range(1, 6):
                tick = now + 3600 * hours
                schedule.select(sha, jobs, tick, canonical=())
                self.assertEqual(schedule.claim(tick), [])
            tick = now + 21606
            schedule.select(sha, jobs, tick, canonical=())
            fresh = schedule.claim(tick)
            self.assertEqual({run["suite"] for run in fresh}, {"awfy", "langarena", "r1"})
            schedule.select(next_sha, jobs, tick + 3600, canonical=())
            rebuild, = schedule.claim(tick + 3600)
            self.assertEqual((rebuild["phase"], rebuild["sha"]), ("build", next_sha))
            self.assertEqual(rebuild["checkout"], build["checkout"])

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
            schedule.select("1" * 40, (job,), 3600, canonical=())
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


def systemd_state_fixture(base):
    bindir = base / "bin"
    states = base / "systemd-states"
    bindir.mkdir()
    states.mkdir()
    log = base / "systemctl.log"
    systemctl = bindir / "systemctl"
    systemctl.write_text("#!/bin/bash\n"
                         "unit=\n"
                         "for arg in \"$@\"; do case $arg in *.service) unit=$arg ;; esac; done\n"
                         f"printf '%s\\n' \"$unit\" >> {log}\n"
                         f"cat {states}/\"$unit\"\n")
    systemctl.chmod(0o755)
    return states, log


def write_systemd_state(states, unit, result, status, invocation):
    (states / unit).write_text(f"Result={result}\nExecMainStatus={status}\nInvocationID={invocation}\n")


class BoardFreshnessTest(unittest.TestCase):
    def test_failure_instances_select_their_own_producer(self):
        template = TOOLS / "hirsel-alert@.service"
        self.assertIn("--service-failure-producer", template.read_text())
        producers = {
            "board": ("hirsel-board.service", "Hirsel nightly board incomplete (exit 1)", ""),
            "weekly": ("hirsel-board-weekly.service", "Hirsel weekly board incomplete (exit 1)", "-weekly"),
            "vopr": ("hirsel-vopr-nightly.service", "Hirsel nightly VOPR sweep failed (exit 1)", "-vopr"),
        }
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            states, log = systemd_state_fixture(base)
            for producer, (unit, _, _) in producers.items():
                invocation = producer * 32 if producer == "board" else ""
                write_systemd_state(states, unit, "exit-code", "1", invocation)
            environment = os.environ | {
                "PATH": f"{base / 'bin'}:{os.environ['PATH']}",
                "MONITOR_UNIT": "systemd-trigger-propagation-must-not-win.service",
                "MONITOR_EXIT_CODE": "exited",
                "MONITOR_EXIT_STATUS": "9",
            }
            for producer, (unit, sentence, suffix) in producers.items():
                with self.subTest(producer=producer):
                    if producer == "board":
                        run = base / "runs/20261124T020001Z-test00"
                        run.mkdir(parents=True)
                        (run / "attempt.json").write_text(json.dumps({
                            "started": time.time(), "status": 1, "step": "board comparison",
                            "commit": "scheduled-commit", "invocation": "board" * 32,
                        }))
                    result = subprocess.check_output(
                        [sys.executable, TOOLS / "board-freshness.py", "--base", base,
                         "--service-failure-producer", producer],
                        env=environment, text=True,
                    )
                    self.assertIn(sentence, result)
                    if producer == "board":
                        self.assertIn("_SYSTEMD_INVOCATION_ID=", result)
                    else:
                        self.assertIn(f"-u {unit}", result)
                    self.assertEqual((base / "alerts" / f"{result[:10]}{suffix}.txt").read_text(), result)
            self.assertEqual(log.read_text().splitlines(), [unit for unit, _, _ in producers.values()])

    def test_nightly_service_path_includes_cargo_and_mise_shims(self):
        environment = next(
            line.removeprefix("Environment=PATH=")
            for line in (TOOLS / "hirsel-board.service").read_text().splitlines()
            if line.startswith("Environment=PATH=")
        )
        path = environment.split(":")
        self.assertIn("%h/.cargo/bin", path)
        self.assertIn("%h/.local/share/mise/shims", path)
        self.assertLess(path.index("%h/.local/bin"), path.index("%h/.cargo/bin"))

    def test_board_environment_resolves_wrapped_cargo_and_mise_npm(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            local_bin = home / ".local/bin"
            cargo_bin = home / ".cargo/bin"
            node_bin = home / ".local/share/mise/installs/node/25.2.1/bin"
            for directory_path in (local_bin, cargo_bin, node_bin):
                directory_path.mkdir(parents=True)

            def executable(path, text):
                path.write_text(text)
                path.chmod(0o755)

            executable(local_bin / "cargo", """#!/bin/bash
if [[ -z ${KILN_REAL_CARGO:-} ]]; then
  printf 'cargo wrapper: no real cargo found after fixture-kiln on PATH\\n' >&2
  exit 127
fi
exec "$KILN_REAL_CARGO" "$@"
""")
            executable(cargo_bin / "cargo", """#!/bin/bash
printf 'fixture-cargo:%s\\n' "$*"
""")
            executable(local_bin / "mise", f"""#!/bin/bash
if [[ $1 == which ]]; then
  case $2 in
    node) printf '%s\\n' {shlex.quote(str(node_bin / 'node'))}; exit 0 ;;
    npm) printf '%s\\n' {shlex.quote(str(node_bin / 'npm'))}; exit 0 ;;
  esac
fi
exit 1
""")
            executable(node_bin / "node", """#!/bin/bash
printf 'fixture-node:%s\\n' "$*"
""")
            executable(node_bin / "npm", """#!/bin/bash
printf 'fixture-npm:%s\\n' "$*"
""")

            environment = {"HOME": str(home), "PATH": f"{local_bin}:/usr/local/bin:/usr/bin:/bin"}
            helper = TOOLS / "board-environment.sh"
            for command, expected in (
                (("cargo", "+1.99.0", "--version"), "fixture-cargo:+1.99.0 --version"),
                (("npm", "--version"), "fixture-npm:--version"),
            ):
                with self.subTest(command=command):
                    result = subprocess.run([helper, *command], env=environment,
                                            capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(result.stdout.strip(), expected)

    def test_sfu_prepare_web_resolves_npm_through_mise_under_systemd_path(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            local_bin = home / ".local/bin"
            shims = home / ".local/share/mise/shims"
            node_bin = home / ".local/share/mise/installs/node/25.2.1/bin"
            local_bin.mkdir(parents=True)
            shims.mkdir(parents=True)
            node_bin.mkdir(parents=True)
            npm_log = home / "npm.log"

            def executable(path, text):
                path.write_text(text)
                path.chmod(0o755)

            executable(local_bin / "mise", f"""#!/bin/bash
if [[ $1 == which && $2 == npm ]]; then
  printf '%s\\n' {shlex.quote(str(node_bin / 'npm'))}
  exit 0
fi
exit 1
""")
            (shims / "npm").symlink_to(local_bin / "mise")
            executable(node_bin / "npm", f"""#!/bin/bash
printf '%s\\n' "$*" >>{shlex.quote(str(npm_log))}
""")
            compiler = home / "hirsel"
            executable(compiler, """#!/bin/bash
case $1 in
  sdk) [[ $2 == ts ]] && exit 0 ;;
esac
printf 'unexpected compiler command: %s\\n' "$*" >&2
exit 2
""")

            environment = {
                "HOME": str(home),
                "PATH": f"{local_bin}:{home / '.cargo/bin'}:{shims}:/usr/local/bin:/usr/bin:/bin",
            }
            run_py = TOOLS.parent / "core/programs/webrtc_sfu/service/run.py"
            # Exercise web preparation without bootstrapping the config exporter
            # for a service image that the fake compiler would never build.
            prepare = """
import runpy
import sys
from pathlib import Path

script, compiler, executable, web = map(Path, sys.argv[1:])
runpy.run_path(str(script))["prepare_web"](compiler, executable, web)
"""
            result = subprocess.run(
                [sys.executable, "-c", prepare, run_py, compiler, home / "sfu", home / "web"],
                env=environment, capture_output=True, text=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("exec --yes --package=esbuild@0.25.12", npm_log.read_text())

    def test_pruning_keeps_referenced_and_in_progress_runs(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            tags = ("expired", "current", "promoted", "legacy", "profile", "weekly",
                    "history", "accepted", "refused", "recent1", "recent2", "recent3")
            runs = {tag: base / "runs" / f"202611{day:02d}T000000Z-Ab1234"
                    for day, tag in enumerate(tags, start=1)}
            for run in runs.values():
                run.mkdir(parents=True)
            toolchain = runs["expired"] / "toolchain"
            toolchain.mkdir()
            (toolchain / "artifact").touch()
            toolchain.chmod(0o555)

            def complete(tag, status, mtime):
                report = runs[tag] / "board" / "board.json"
                report.parent.mkdir()
                report.write_text(json.dumps({"complete": True, "commit": tag, "exit_status": status}))
                report.with_suffix(".md").touch()
                os.utime(report, (mtime, mtime))
                return report

            promoted = complete("promoted", 0, 1)
            legacy = complete("legacy", 0, 2)
            complete("accepted", 3, 3)
            complete("refused", 2, 4)
            (base / "last-complete.json").symlink_to(promoted.relative_to(base))
            (base / "last-complete.v2.json").symlink_to(legacy)
            (base / "baselines").mkdir()
            (base / "baselines/profile.json").write_text(json.dumps({"cwd": str(runs["profile"] / "images")}))
            (base / "weekly-main").mkdir()
            (base / "weekly-main/nightly-input").symlink_to(runs["weekly"])
            subprocess.run([sys.executable, TOOLS / "board-history.py", "append", "--base", base], check=True)
            with sqlite3.connect(base / "history.sqlite") as history:
                history.execute("INSERT INTO samples VALUES (?, ?, ?, ?, ?, ?, ?, ?)", (
                    runs["history"].name, "goal", "row", "side", "metric",
                    json.dumps([str(runs["history"] / "data")]), 1, None,
                ))

            subprocess.run([sys.executable, TOOLS / "board-freshness.py", "--base", base,
                            "--prune", runs["current"]], capture_output=True, check=True)
            self.assertEqual(set((base / "runs").iterdir()), {runs[tag] for tag in (
                "current", "promoted", "legacy", "profile", "weekly", "history", "accepted",
                "refused", "recent1", "recent2", "recent3",
            )})

    def test_only_a_complete_nightly_sweep_counts_towards_the_26_hour_limit(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            nightly = base / "nightly"
            older = nightly / "older"
            older.mkdir(parents=True)
            newer = nightly / "newer"
            newer.mkdir()
            (newer / "prepare.jsonl").touch()
            command = [sys.executable, TOOLS / "board-freshness.py", "--base", base,
                       "--nightly-dir", nightly, "--alert"]
            self.assertIn("NIGHTLY-STALE age unavailable", subprocess.check_output(command, text=True))
            complete = older / "complete"
            complete.touch()
            before = time.time() - 26 * 3600 - 60
            os.utime(complete, (before, before))
            self.assertIn("NIGHTLY-STALE 26.0 h old", subprocess.check_output(command, text=True))
            # A later night that swept no seeds stays stale, and the alert says why.
            (nightly / "receipts.ndjson").write_text("".join(json.dumps(receipt) + "\n" for receipt in (
                {"night": "older", "scope": "full", "phase": "finished"},
                {"night": "newer", "scope": "full", "phase": "sweep-deferred"},
                {"night": "probe", "scope": "focused", "phase": "finished"},
            )))
            self.assertIn("NIGHTLY-STALE 26.0 h old (>26.0 h; older; latest night newer deferred by Boat",
                          subprocess.check_output(command, text=True))
            (newer / "complete").touch()
            self.assertNotIn("NIGHTLY-STALE", subprocess.check_output(command, text=True))

    def test_locks_release_with_a_live_build_daemon(self):
        with tempfile.TemporaryDirectory() as directory, socket.socket(socket.AF_UNIX) as listener:
            base = Path(directory)
            without_host_mise(base)
            main = base / "main"
            subprocess.run(["git", "init", "-q", main], check=True)
            subprocess.run(["git", "-C", main, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.com",
                            "commit", "--allow-empty", "-qm", "Measured commit"], check=True)
            subprocess.run(["git", "-C", main, "update-ref", "refs/remotes/origin/main", "HEAD"], check=True)
            address = base / "daemon.sock"
            listener.bind(str(address))
            listener.settimeout(5)
            listener.listen()
            taskset = base / "taskset"
            taskset.write_text(r'''#!/bin/bash
shift 2
case "$1 $2 $3" in
  git*) exit 0 ;;
  'python3 bench/awfy/board.py '*) exit 1 ;;
  'python3 tools/buck2/prepare.py ') exit 0 ;;
  '.buck2/bin/buck2 build -j4')
    [[ "$5" == //:hirsel-toolchain ]] || exit 1
    flock -n "$HIRSEL_BOARD_BASE/baseline.lock" true
    echo "$?" >"$HIRSEL_BOARD_BASE/aux-baseline-status"
    python3 -c 'import socket, sys
with socket.socket(socket.AF_UNIX) as daemon:
    daemon.settimeout(15)
    daemon.connect(sys.argv[1])
    daemon.recv(1)' "$FIXTURE_DAEMON" </dev/null >/dev/null 2>&1 &
    exit 1 ;;
  *) exit 91 ;;
esac
''')
            taskset.chmod(0o755)
            result = subprocess.run(
                [TOOLS / "nightly-board.sh"], capture_output=True, text=True, timeout=10,
                env=os.environ | {"HIRSEL_BOARD_BASE": str(base),
                                  "HIRSEL_BOARD_CURRENT": str(base / "CURRENT-BOARD.md"),
                                  "FIXTURE_DAEMON": str(address), "PATH": f"{base}:{os.environ['PATH']}"},
            )
            self.assertEqual(result.returncode, 1, result.stderr)
            daemon, _ = listener.accept()
            with daemon:
                # A live connection keeps the fixture daemon around while both locks are probed.
                lock_statuses = {name: subprocess.run(["flock", "-n", base / name, "true"]).returncode
                                 for name in ("nightly.lock", "baseline.lock")}
                self.assertEqual(lock_statuses, {"nightly.lock": 0, "baseline.lock": 0})
                self.assertEqual((base / "aux-baseline-status").read_text().strip(), "0")

    def test_history_detector_reaches_alerts_and_board_and_its_crash_is_red(self):
        for crash in (False, True):
            with self.subTest(crash=crash), tempfile.TemporaryDirectory() as directory:
                base = Path(directory)
                without_host_mise(base)
                main = base / "main"
                subprocess.run(["git", "init", "-q", main], check=True)
                subprocess.run(["git", "-C", main, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.com",
                                "commit", "--allow-empty", "-qm", "Measured commit"], check=True)
                subprocess.run(["git", "-C", main, "update-ref", "refs/remotes/origin/main", "HEAD"], check=True)

                def board(path, instructions):
                    path.mkdir(parents=True, exist_ok=True)
                    (path / "board.json").write_text(json.dumps({"complete": False, "exit_status": 3, "rows": [
                        {"goal": "LangArena", "row": "Towers", "metrics": ["instructions"],
                         "samples": {"hirsel": {"status": "ok", "instructions": instructions}}}]}))
                    (path / "board.md").write_text("Board exit status 3\n")

                previous = base / "runs/20000101T000000Z-seeded"
                board(previous / "board", 1000)
                if crash:
                    (base / "history.sqlite").mkdir()
                else:
                    subprocess.run([sys.executable, TOOLS / "board-history.py", "append", "--base", base, previous],
                                   check=True)
                taskset = base / "taskset"
                taskset.write_text(r'''#!/bin/bash
shift 2
case "$1 $2 $3" in
  git*) exit 0 ;;
  'python3 bench/awfy/board.py '*)
    python3 -c 'import json, sys
from pathlib import Path
out = Path(sys.argv[1])
out.mkdir(parents=True)
(out / "board.json").write_text(json.dumps({"complete": False, "exit_status": 3, "rows": [
    {"goal": "LangArena", "row": "Towers", "metrics": ["instructions"],
     "samples": {"hirsel": {"status": "ok", "instructions": 2000}}}]}))
(out / "board.md").write_text("Board exit status 3\n")' "$3"
    exit 3 ;;
  *) exit 91 ;;
esac
''')
                taskset.chmod(0o755)
                result = subprocess.run(
                    [TOOLS / "nightly-board.sh"], capture_output=True, text=True, timeout=60,
                    env=os.environ | {"HIRSEL_BOARD_BASE": str(base),
                                      "HIRSEL_BOARD_CURRENT": str(base / "CURRENT-BOARD.md"),
                                      "PATH": f"{base}:{os.environ['PATH']}"},
                )
                self.assertEqual(result.returncode, 3, result.stderr)
                run = Path(result.stdout.strip())
                alerts = "".join(path.read_text() for path in (base / "alerts").glob("*.txt"))
                markdown = (run / "board/board.md").read_text()
                self.assertIn("## History detector", markdown)
                if crash:
                    self.assertIn("Board history append failed", alerts)
                    self.assertIn("Not run: Board history append failed", markdown)
                else:
                    self.assertIn(f"LangArena/Towers hirsel instructions step: 1000 -> 2000 at {run.name}", alerts)
                    self.assertIn("- LangArena/Towers hirsel instructions step: 1000 -> 2000", markdown)

    def test_auxiliary_reds_fail_the_service_and_preserve_the_performance_verdict(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            states, _ = systemd_state_fixture(base)
            without_host_mise(base)
            main = base / "main"
            main.mkdir()
            subprocess.run(["git", "init", "-q", main], check=True)
            for message in ("Previous board", "Measured commit"):
                subprocess.run(["git", "-C", main, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.com",
                                "commit", "--allow-empty", "-qm", message], check=True)
            previous = subprocess.check_output(["git", "-C", main, "rev-parse", "HEAD^"], text=True).strip()
            subprocess.run(["git", "-C", main, "update-ref", "refs/remotes/origin/main", "HEAD"], check=True)
            previous_board = base / "baselines"
            previous_board.mkdir()
            previous_snapshot = previous_board / f"{previous}.json"
            previous_snapshot.write_text(
                json.dumps({"complete": True, "commit": previous, "exit_status": 0}),
            )
            previous_snapshot.with_suffix(".md").write_text("Previous complete board\n")
            taskset = base / "taskset"
            taskset.write_text(r'''#!/bin/bash
shift 2
case "$1 $2 $3" in
  git*) exit 0 ;;
  'python3 bench/awfy/screen.py '*|*/tools/boat-dispatch\ *)
    touch "$HIRSEL_BOARD_BASE/screen-ran"
    exit 7 ;;
  'python3 bench/awfy/board.py rebaseline')
    python3 -c 'from pathlib import Path
from board_baseline import promote
import sys
run, base, previous, inode = sys.argv[1:]
promote(Path(run) / "board/board.json", Path(base), Path(previous) if previous else "", inode)' "$4" "$6" "$8" "${10}" ;;
  'python3 bench/awfy/board.py '*)
    [[ "$4" == "${3%/board}/s4/counts.json" && -s "$4" ]] || exit 90
    mkdir -p "$3"
    complete=true
    if [[ "$FIXTURE_BOARD_STATUS" == 1 ]]; then complete=false; fi
    printf '{"complete":%s,"commit":"%s","exit_status":%s,"rows":[{"goal":"Size","row":"AWFY harness"}]}\n' \
      "$complete" "$(git rev-parse HEAD)" "$FIXTURE_BOARD_STATUS" >"$3/board.json"
    printf 'AWFY harness | 123 bytes\n' >"$3/board.md"
    touch "${HIRSEL_BOARD_BASE}/board-completed"
    exit "$FIXTURE_BOARD_STATUS" ;;
  'python3 tools/buck2/prepare.py ') exit 0 ;;
  '.buck2/bin/buck2 build -j4') echo '{"root//:hirsel-toolchain":"prefix"}' ;;
  'python3 core/tools/law_board.py s4')
    [[ "$4" == --compiler && "$5" == "$PWD/prefix/hirsel" && "$8" == --logs ]] || exit 90
    mkdir -p "$9"
    echo '{}' >"$9/counts.json" ;;
  'python3 core/tools/law_board.py check')
    [[ -f "${HIRSEL_BOARD_BASE}/board-completed" && "$4" == --compiler && "$6" == --compiler-scratch ]] || exit 90
    exit 1 ;;
  'python3 core/tools/law_board.py nightly')
    [[ -f "${HIRSEL_BOARD_BASE}/board-completed" && "$8" == --commit && "$9" == "$FIXTURE_PREVIOUS" ]] || exit 90
    grep -Fx 'AWFY harness | 123 bytes' "$HIRSEL_BOARD_CURRENT" || exit 90
    echo "fixture: weaker property row"
    exit "$FIXTURE_LAW_STATUS" ;;
  'python3 core/tools/sim_campaign.py --compiler')
    [[ "$7" == --prepare-results && "$8/prepared" == "$6" ]] || exit 90
    mkdir -p "$6"
    echo '[{"law":"ready"}]' >"$6/manifest.json"
    exit "$FIXTURE_PREPARE_STATUS" ;;
  */tools/sim-campaign\ batch\ *)
    [[ -f "${HIRSEL_BOARD_BASE}/board-completed" && "$4" == prepared/manifest.json && -s "$4" ]] || exit 90
    echo "fixture: dispatched ready law"
    exit "$FIXTURE_VOPR_STATUS" ;;
  *) exit 91 ;;
esac
''')
            taskset.chmod(0o755)
            for board_status, prepare_status, batch_status in ((0, 0, 0), (0, 1, 0), (0, 0, 75), (2, 0, 0), (1, 0, 0)):
                with self.subTest(board_status=board_status, prepare_status=prepare_status, batch_status=batch_status):
                    law_status = 124 if board_status == 1 else 1
                    campaign_status = prepare_status or batch_status
                    (base / "board-completed").unlink(missing_ok=True)
                    (base / "last-complete.json").unlink(missing_ok=True)
                    (base / "last-complete.json").symlink_to(previous_snapshot)
                    os.utime(previous_snapshot)
                    baseline_bytes = (base / "last-complete.json").read_bytes()
                    commit = subprocess.check_output(["git", "-C", main, "rev-parse", "HEAD"], text=True).strip()
                    snapshot = base / "baselines" / f"{commit}.json"
                    snapshot.unlink(missing_ok=True)
                    invocation = f"{board_status:02x}{prepare_status:02x}{batch_status:028x}"
                    result = subprocess.run(
                        [TOOLS / "nightly-board.sh", "--locked", "--fetched"], capture_output=True, text=True,
                        env=os.environ | {"HIRSEL_BOARD_BASE": str(base),
                                          "HIRSEL_BOARD_CURRENT": str(base / "CURRENT-BOARD.md"),
                                          "HIRSEL_VOPR_LEDGER": str(base / "seeds.sqlite"),
                                          "FIXTURE_BOARD_STATUS": str(board_status),
                                          "FIXTURE_PREPARE_STATUS": str(prepare_status),
                                          "FIXTURE_VOPR_STATUS": str(batch_status),
                                          "FIXTURE_LAW_STATUS": str(law_status if law_status == 124 else 0),
                                          "FIXTURE_PREVIOUS": previous,
                                          "INVOCATION_ID": invocation,
                                          "PYTHONPATH": str(TOOLS.parent / "bench/awfy"),
                                          "PATH": f"{base}:{os.environ['PATH']}"},
                    )
                    self.assertEqual(result.returncode, board_status or 4, result.stderr)
                    current = (base / "CURRENT-BOARD.md").read_text()
                    self.assertIn(f"**Passed** · {'yes' if board_status == 0 else 'no'}", current)
                    # The Boat screen stage is gone: nothing prepares, stages or dispatches it,
                    # and no screen input is published for a later night.
                    self.assertFalse((base / "screen-ran").exists())
                    self.assertFalse((base / "last-screen-inputs").exists())
                    self.assertNotIn("Boat exit", current)
                    self.assertIn(f"VOPR exit {campaign_status}", current)
                    self.assertIn(f"Laws exit {law_status} (failed)", current)
                    self.assertIn("AWFY harness | 123 bytes", current)
                    round_check = [sys.executable, TOOLS / "board-freshness.py", "--base", base, "--alert",
                                   "--nightly-dir", base / "nightly"]
                    first = subprocess.check_output(round_check, text=True).splitlines()
                    self.assertIn(f"BOARD-AUX-FAILED Laws (exit {law_status})", first)
                    self.assertIn("W2 damage sweep", current)
                    self.assertEqual(sum("BOARD-AUX-FAILED Laws" in alert for alert in first), 1)
                    self.assertEqual("BOARD-AUX-FAILED VOPR (exit 1)" in first, campaign_status == 1)
                    self.assertNotIn("BOARD-AUX-FAILED VOPR (exit 75)", first)
                    if board_status == 2:
                        self.assertEqual(first[0], "BOARD-REFUSED board comparison (exit 2)")
                    again = subprocess.check_output(round_check, text=True)
                    self.assertNotIn("BOARD-AUX-FAILED", again)
                    run = Path(result.stdout.strip())
                    log = (run / "run.log").read_text()
                    if board_status:
                        self.assertEqual((base / "last-complete.json").resolve(), previous_snapshot)
                        self.assertEqual((base / "last-complete.json").read_bytes(), baseline_bytes)
                        self.assertFalse(snapshot.exists())
                        if board_status == 2:
                            self.assertIn("Comparison refused. Baseline retained.", log)
                    else:
                        self.assertEqual((base / "last-complete.json").resolve(), snapshot)
                        self.assertEqual(snapshot.read_bytes(), (run / "board/board.json").read_bytes())
                    self.assertIn("fixture: weaker property row", log)
                    self.assertIn("Law lock check exited 1", log)
                    self.assertIn("fixture: dispatched ready law", log)
                    if campaign_status == 1:
                        self.assertIn("VOPR campaign exited 1", log)
                        self.assertIn("VOPR batch exited 0 after partial preparation", log)
                    if campaign_status == 75:
                        self.assertIn("VOPR deferred", log)
                    if board_status == 0:
                        self.assertIn("Finished with auxiliary failures", current)
                        write_systemd_state(states, "hirsel-board.service", "exit-code", "4", invocation)
                        hook = subprocess.check_output(
                            [sys.executable, TOOLS / "board-freshness.py", "--base", base,
                             "--service-failure-producer", "board", "--current", base / "CURRENT-BOARD.md"],
                            env=os.environ | {"PATH": f"{base / 'bin'}:{os.environ['PATH']}"}, text=True,
                        )
                        self.assertIn("auxiliary checks failed (exit 4)", hook)
                        self.assertIn("Laws (exit 1)", hook)
                        self.assertNotIn("service startup", hook)

    def test_stage_over_budget_is_killed_and_is_its_own_red(self):
        with tempfile.TemporaryDirectory() as directory:
            run = Path(directory)
            script = (f"source {shlex.quote(str(TOOLS / 'board-environment.sh'))}; run={shlex.quote(directory)}; "
                      "run_stage hung 1 bash -c 'sleep 300 & echo $! >grandchild; wait'; echo \"hung $?\"; "
                      "run_stage next 60 true; echo \"next $?\"")
            started = time.monotonic()
            result = subprocess.run(["bash", "-c", script], cwd=run, capture_output=True, text=True, timeout=120)
            self.assertLess(time.monotonic() - started, 30)
            self.assertEqual(result.stdout.splitlines(), ["hung 124", "next 0"], result.stderr)
            self.assertIn("hung exceeded its 1 s budget.", (run / "run.log").read_text())
            self.assertFalse(Path(f"/proc/{(run / 'grandchild').read_text().strip()}").exists())

    def test_service_failure_appends_to_dated_alerts(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            states, _ = systemd_state_fixture(base)
            environment = os.environ | {"PATH": f"{base / 'bin'}:{os.environ['PATH']}"}
            culprit = "Culprit fc72987650b1cd38f85493120edf157d2d8c2343 arena/Json::ParseMapping\n"
            expected = {}
            for status, outcome in ((1, "incomplete"), (2, "refused"), (3, "regressed")):
                if status == 3:
                    with path.open("a") as alert:
                        alert.write(culprit)
                    expected[path] += culprit
                invocation = str(status) * 32
                run = base / f"runs/20261124T02000{status}Z-test00"
                run.mkdir(parents=True)
                (run / "attempt.json").write_text(json.dumps({
                    "started": time.time(), "status": status, "step": "board comparison",
                    "commit": "scheduled-commit", "invocation": invocation,
                }))
                write_systemd_state(states, "hirsel-board.service", "exit-code", str(status), invocation)
                result = subprocess.check_output(
                    [sys.executable, TOOLS / "board-freshness.py", "--base", base,
                     "--service-failure-producer", "board"],
                    env=environment,
                    text=True,
                )
                self.assertRegex(result, r"^\d{4}-\d{2}-\d{2} .* UTC Hirsel nightly board ")
                self.assertIn(f"{outcome} (exit {status})", result)
                path = base / "alerts" / f"{result[:10]}.txt"
                expected[path] = expected.get(path, "") + result
                for alert, contents in expected.items():
                    self.assertEqual(alert.read_text(), contents)
            write_systemd_state(states, "hirsel-board-weekly.service", "exit-code", "1", "")
            weekly = subprocess.check_output(
                [sys.executable, TOOLS / "board-freshness.py", "--base", base,
                 "--service-failure-producer", "weekly"],
                env=environment,
                text=True,
            )
            self.assertIn("Hirsel weekly board incomplete (exit 1)", weekly)
            self.assertIn("-u hirsel-board-weekly.service", weekly)
            self.assertEqual((base / "alerts" / f"{weekly[:10]}-weekly.txt").read_text(), weekly)
            for alert, contents in expected.items():
                self.assertEqual(alert.read_text(), contents)
            write_systemd_state(states, "hirsel-vopr-nightly.service", "exit-code", "2", "")
            vopr = subprocess.check_output(
                [sys.executable, TOOLS / "board-freshness.py", "--base", base,
                 "--service-failure-producer", "vopr"],
                env=environment,
                text=True,
            )
            self.assertIn("Hirsel nightly VOPR sweep failed (exit 2)", vopr)
            self.assertIn("-u hirsel-vopr-nightly.service", vopr)
            self.assertEqual((base / "alerts" / f"{vopr[:10]}-vopr.txt").read_text(), vopr)

    def test_s4_counts_refuse_promotion_and_reach_dated_alert(self):
        with patch.object(sys, "path", [str(TOOLS.parent / "bench/awfy"),
                                        str(TOOLS.parent / "core/tools"), *sys.path]):
            import board
            import law_board

        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            states, _ = systemd_state_fixture(base)
            invocation = "5" * 32
            run = base / "runs/20261129T031500Z-test00"
            out = run / "board"
            out.mkdir(parents=True)
            snapshot = base / "previous.json"
            snapshot.write_text('{"complete": true}\n')
            baseline = base / "last-complete.json"
            baseline.symlink_to(snapshot)

            sdk = {"argumentEncodes": 1, "resultDecodes": 1, "callEncodes": 1,
                   "batchDecodes": 1, "sends": 1, "clones": 0, "logicalWrites": 4}
            evidence = run / "s4.json"
            evidence.write_text(json.dumps({"sdk/steady/one": law_board.sdk_count_row(json.dumps({
                "workload": "sdk.client:packed_consumer", "counts": sdk,
            }))}))

            current = board.Board(out, "a" * 40)
            current.expected = {"S4": current.expected["S4"]}
            current.ingest_s4(evidence)
            self.assertEqual(current.finish(), 1)
            self.assertFalse(json.loads((out / "board.json").read_text())["complete"])
            markdown = (out / "board.md").read_text()
            self.assertIn("S4/sdk/steady/one", markdown)
            self.assertIn("logicalWrites=4, expected 3", markdown)
            self.assertIn("| S4/durable/retry | missing |", markdown)
            with self.assertRaisesRegex(ValueError, "requires a complete run"):
                board.rebaseline(run, base)
            self.assertEqual(baseline.resolve(), snapshot)

            env = os.environ | {"PATH": f"{base / 'bin'}:{os.environ['PATH']}", "INVOCATION_ID": invocation}
            tool = [sys.executable, TOOLS / "board-freshness.py", "--base", base]
            subprocess.run([*tool, "--record", run, "--started", "1795922100", "--step", "board",
                            "--status", "1"], env=env, check=True)
            write_systemd_state(states, "hirsel-board.service", "exit-code", "1", invocation)
            alert = subprocess.check_output([*tool, "--service-failure-producer", "board"], env=env, text=True)
            self.assertIn("S4/sdk/steady/one failed", alert)
            self.assertIn("S4/durable/retry missing", alert)
            self.assertEqual((base / "alerts" / f"{alert[:10]}.txt").read_text(), alert)

    def test_nightly_laws_build_the_pinned_external_revisions(self):
        with patch.object(sys, "path", [str(TOOLS.parent / "core/tools"), *sys.path]):
            import law_board

        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            upstream = base / "upstream"
            (upstream / "media").mkdir(parents=True)
            git = ["git", "-C", upstream, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.com"]
            subprocess.run([*git, "init", "-q"], check=True)
            revisions = []
            for rows in ("pinned rows\n", "later rows\n"):
                (upstream / "media/hirsel.laws").write_text(rows)
                subprocess.run([*git, "add", "-A"], check=True)
                subprocess.run([*git, "commit", "-qm", rows], check=True)
                revisions.append(subprocess.check_output([*git, "rev-parse", "HEAD"], text=True).strip())
            pins = base / "pins"
            (pins / "cohort").mkdir(parents=True)
            (pins / "cohort/hirsel.hcfg").write_text("cohort\n")
            binding = {"package": "hirsel.ai/media", "major": 1, "root": "sha256:" + "a" * 64,
                       "authority": [], "locator": {"case": "Git", "fields": {
                           "url": upstream.as_uri(), "rev": revisions[0],
                           "reference": {"case": "None"}, "dir": {"case": "Some", "fields": ["media"]}}}}
            calls = base / "calls.jsonl"
            compiler = base / "hirsel"
            compiler.write_text(f'''#!/usr/bin/env python3
import json, pathlib, sys
args = sys.argv[1:]
row = {{"args": args}}
if args[0] == "config":
    print(json.dumps({{"version": 1, "root": "pkg_v1.Package", "value": {{"dependencies": [
        ["std", {{"case": "Toolchain", "fields": {{"package": "std", "major": 1, "authority": []}}}}],
        ["media", {{"case": "Published", "fields": {json.dumps(binding)}}}],
    ]}}}}))
    raise SystemExit(0)
if args[0] == "test":
    row["baseline"] = pathlib.Path(args[args.index("--laws-baseline") + 1]).read_text()
    print(json.dumps({{"tests": [{{"definition": "hirsel.ai/media@1/laws/law", "passed": True,
                                 "source": "executed"}}],
                      "law_regressions": ["hirsel.ai/media@1/laws/law: held run=3, baseline run=4"]}}))
with open({str(calls)!r}, "a") as log:
    log.write(json.dumps(row) + "\\n")
raise SystemExit(1 if args[0] == "test" else 0)
''')
            compiler.chmod(0o755)
            scratch = base / "scratch"
            scratch.mkdir()
            args = SimpleNamespace(mode="nightly", compiler=compiler, logs=base / "logs",
                                   test_cache=base / "test-cache")
            with patch.dict(os.environ, {"HIRSEL_LAWS_SCRATCH_DIR": str(scratch)}), \
                    patch("sys.stdout", new_callable=io.StringIO) as output:
                status = law_board.run_pins(args, scratch, pins)

            self.assertEqual(status, 1)
            self.assertIn("cohort/media: exit 1", output.getvalue())
            self.assertIn("held run=3, baseline run=4", output.getvalue())
            rows = [json.loads(line) for line in calls.read_text().splitlines()]
            store = str(scratch / "pins-packages")
            checkout = scratch / "pins" / revisions[0]
            member = str(checkout / "media")
            self.assertEqual([row["args"][:3] for row in rows], [
                ["fetch", str(pins / "cohort"), "--locked"],
                ["fetch", str(checkout), "--locked"],
                ["laws", "check", member],
                ["test", member, "--frozen"],
            ])
            self.assertTrue(all(row["args"][-2:] == ["--package-store", store] for row in rows[:2]))
            self.assertEqual(rows[2]["args"][3:], ["--frozen", "--package-store", store])
            self.assertEqual(rows[3]["args"][-2:], ["--laws-baseline", member + "/hirsel.laws"])
            self.assertEqual(rows[3]["baseline"], "pinned rows\n")

    def test_failure_hook_publishes_startup_failure_ahead_of_staleness(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            states, _ = systemd_state_fixture(base)
            board = base / "previous.json"
            board.write_text(json.dumps({"complete": True, "commit": "last-good", "exit_status": 0}))
            board.with_suffix(".md").write_text("Previous complete board\n")
            old = time.time() - 27 * 3600
            os.utime(board, (old, old))
            (base / "last-complete.json").symlink_to(board)
            freshness = [sys.executable, TOOLS / "board-freshness.py", "--base", base]
            write_systemd_state(states, "hirsel-board.service", "exit-code", "2", "b" * 32)
            hook = subprocess.check_output(
                [*freshness, "--service-failure-producer", "board", "--current", base / "CURRENT-BOARD.md"],
                env=os.environ | {"PATH": f"{base / 'bin'}:{os.environ['PATH']}"}, text=True,
            )
            self.assertIn("failed at service startup (exit 2)", hook)
            self.assertEqual((base / "last-complete.json").resolve(), board)
            current = (base / "CURRENT-BOARD.md").read_text()
            self.assertIn("Failed · service startup (exit 2)", current)
            self.assertIn("Previous complete board", current)
            check = [*freshness, "--alert", "--nightly-dir", base / "nightly"]
            alerts = subprocess.check_output(check, text=True).splitlines()
            self.assertEqual(alerts[0], "BOARD-FAILED service startup (exit 2)")
            self.assertTrue(alerts[1].startswith("BOARD-STALE"))
            self.assertTrue(subprocess.check_output(check, text=True).startswith("BOARD-STALE"))

    def test_failed_fetch_preserves_last_complete_and_alerts_when_stale(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            without_host_mise(base)
            main = base / "main"
            main.mkdir()

            def git(*args):
                return subprocess.check_output(["git", "-C", main, *args], text=True).strip()

            git("init", "-q")
            for message in ("Measured commit", "New main commit"):
                git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.com",
                    "commit", "--allow-empty", "-qm", message)
            commit = git("rev-parse", "HEAD^")
            head = git("rev-parse", "HEAD")
            git("update-ref", "refs/remotes/origin/main", head)
            current = base / "CURRENT-BOARD.md"
            nightly = base / "vopr/nightly"
            (nightly / "recent").mkdir(parents=True)
            (nightly / "recent/complete").touch()

            def alert():
                return subprocess.check_output(
                    [sys.executable, TOOLS / "board-freshness.py", "--base", base,
                     "--current", current, "--alert", "--nightly-dir", nightly], text=True,
                )

            self.assertIn("BOARD-STALE age unavailable", alert())
            complete = base / "complete"
            complete.mkdir()
            board = complete / "board.json"
            board.write_text(json.dumps({"commit": commit, "complete": True, "exit_status": 0}))
            (complete / "board.md").write_text("Complete results\n")
            (base / "last-complete.json").symlink_to(board)
            incomplete = base / "runs/20000101T000000Z-old/board"
            incomplete.mkdir(parents=True)
            (incomplete / "board.json").write_text(
                json.dumps({"commit": head, "complete": False, "exit_status": 2}),
            )
            (incomplete / "board.md").write_text("Refused results\n")

            recent = time.time() - 25 * 3600
            os.utime(board, (recent, recent))
            self.assertNotIn("BOARD-STALE", alert())
            old = time.time() - 27 * 3600
            os.utime(board, (old, old))
            self.assertIn("BOARD-STALE 27.0 h old", alert())

            peer = base / "peers/langarena/rust"
            peer.mkdir(parents=True)
            (peer / "Cargo.toml").touch()
            taskset = base / "taskset"
            taskset.write_text(
                '#!/bin/bash\nshift 2\n'
                'case "$1" in\n'
                '  git) exit 0 ;;\n'
                '  cargo) echo "fixture: cargo fetch failed" >&2; exit 2 ;;\n'
                '  *) exit 90 ;;\n'
                'esac\n',
            )
            taskset.chmod(0o755)
            result = subprocess.run(
                [TOOLS / "nightly-board.sh"], capture_output=True, text=True,
                env=os.environ | {"HIRSEL_BOARD_BASE": str(base), "HIRSEL_BOARD_CURRENT": str(current),
                                  "PATH": f"{base}:{os.environ['PATH']}"},
            )
            self.assertEqual(result.returncode, 2, result.stderr)
            self.assertIn("fixture: cargo fetch failed", result.stdout)
            self.assertIn("cargo +1.99.0 fetch langarena/rust/Cargo.toml", result.stderr)
            shown = current.read_text()
            self.assertIn(f"**Latest attempt** · `{head}`", shown)
            self.assertIn("Failed · cargo +1.99.0 fetch langarena/rust/Cargo.toml (exit 2)", shown)
            self.assertIn(f"**Last complete board** · `{commit}`", shown)
            self.assertIn("1 commits behind origin/main", shown)
            self.assertIn("Complete results", shown)
            self.assertNotIn("Refused results", shown)
            self.assertEqual((base / "last-complete.json").resolve(), board)

    def test_refused_board_is_fresh_and_complete(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            run = base / "runs/20261124T020000Z-refused"
            board = run / "board"
            board.mkdir(parents=True)
            (board / "board.json").write_text(json.dumps(
                {"commit": "refused-commit", "complete": True, "exit_status": 2},
            ))
            (board / "board.md").write_text("Refused results\n")
            current = base / "CURRENT-BOARD.md"
            nightly = base / "vopr/nightly"
            (nightly / "recent").mkdir(parents=True)
            (nightly / "recent/complete").touch()
            for recovered in (False, True):
                if recovered:
                    (run / "attempt.json").write_text(json.dumps({
                        "commit": "refused-commit", "started": time.time(), "status": 0, "step": "rebaseline",
                    }))
                alert = subprocess.check_output(
                    [sys.executable, TOOLS / "board-freshness.py", "--base", base,
                     "--current", current, "--alert", "--nightly-dir", nightly], text=True,
                )
                self.assertEqual(alert, "" if recovered else "BOARD-REFUSED board comparison (exit 2)\n")
                shown = current.read_text()
                fields = ("**Fresh** · yes", "**Complete** · yes", "**Passed** · no",
                          "**Refused** · yes", f"**Recovered** · {'yes' if recovered else 'no'}")
                for field in fields:
                    self.assertIn(field, shown)
                print(" | ".join(fields))


class PerfBoardPageTest(unittest.TestCase):
    def test_delayed_publication_ages_samples_and_exports_each_transition_once(self):
        assert_page_publication(self)

    def test_canary_waits_for_three_acquisitions_and_keeps_qualified_values(self):
        assert_canary_qualification(self)


if __name__ == "__main__":
    unittest.main()
