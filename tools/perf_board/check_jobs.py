"""Dispatcher entry points for the independent nightly correctness jobs."""

import argparse
from dataclasses import dataclass
from datetime import datetime
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time
from uuid import UUID, uuid5

from perf_board import wire

ROOT = Path(__file__).resolve().parents[2]
TOOLS = ROOT / "tools"
BUCK = ROOT / ".buck2/bin/buck2"
TOOLCHAIN = "//:hirsel-toolchain"
COMPILER = "//:hirsel-cli-bin-hirsel"
RUNTIME = "//:core-driver-runtime-pic"
SHIPPING_RUNTIME = "//:hirsel-core-rt-archives"
ALLOCATION_RUNTIME = "//:hirsel-core-rt-allocation-count-archives"
SCRIPTED = "//:core-scripted-runtime-pic"
EVALUATOR = "//:hirsel-core-contract-eval-bin-hirsel-core-contract-eval"
CRASH = "//:core-store-crash-provider[shared]"
DECODERS = tuple(f"//:{name}-decoder-fuzz" for name in
                 ("hirsel-core-net", "hirsel-data", "hirsel-mod", "hirsel-pkg"))
CPUS = "8-11"
NETWORK_TARGETS = (COMPILER, RUNTIME, SHIPPING_RUNTIME, ALLOCATION_RUNTIME)


@dataclass(frozen=True)
class Job:
    seconds: int
    targets: tuple = ()
    placement: str = "controller"
    cadence: str = "nightly"


JOBS = {
    "fresh-bootstrap": Job(1800),
    "launcher-cgroup": Job(3600),
    "laws-lock": Job(3600, (TOOLCHAIN,)),
    "laws": Job(7200, (TOOLCHAIN,), "boat-law"),
    "store-retention-trace": Job(2700, (TOOLCHAIN,)),
    "fleet-sm1-trace": Job(2700, (TOOLCHAIN,)),
    "s4-counts": Job(3600, (TOOLCHAIN, "//:bench-store-transfer", RUNTIME, "//tools/buck2:sdk-node",
                          "//tools/buck2:sdk-typescript", "//tools/buck2:sdk-node-types",
                          "//tools/buck2:sdk-undici-types")),
    "containment": Job(7200, (COMPILER, RUNTIME, SCRIPTED, EVALUATOR)),
    "ownership": Job(3600, (COMPILER, RUNTIME, EVALUATOR)),
    "media-vectors": Job(900, (TOOLCHAIN,)),
    "w2-damage": Job(3600, (COMPILER, SCRIPTED, CRASH)),
    "n1-browser-room": Job(3600, (TOOLCHAIN,)),
    "sanitizers-miri": Job(7200),
    "decoder-discovery": Job(3600, (COMPILER, RUNTIME, *DECODERS)),
    "counter-rtp": Job(900, NETWORK_TARGETS),
    "counter-srtp": Job(900, NETWORK_TARGETS),
    "counter-turn": Job(900, NETWORK_TARGETS),
    "counter-multicore-s0": Job(3600, (COMPILER, SHIPPING_RUNTIME)),
    "counter-place-churn": Job(1800, (TOOLCHAIN,)),
    "place-density": Job(3600, (TOOLCHAIN,)),
    "build-diagnostics": Job(600, cadence="on shared build"),
    "weekly-objstore": Job(17100, (COMPILER, SHIPPING_RUNTIME, ALLOCATION_RUNTIME), cadence="Sat 22:00 UTC"),
    "weekly-http": Job(17100, (COMPILER, RUNTIME), cadence="Sat 22:00 UTC"),
    "weekly-game": Job(17100, (COMPILER, SHIPPING_RUNTIME), cadence="Sat 22:00 UTC"),
    "weekly-units": Job(17100, (COMPILER, SHIPPING_RUNTIME), cadence="Sat 22:00 UTC"),
    "weekly-paired-aa": Job(17100, (COMPILER, SHIPPING_RUNTIME), cadence="Sat 22:00 UTC"),
    "counter-aa": Job(17100, cadence="Sun 12:00 UTC (opt-in)"),
    "row-bisect": Job(7200, cadence="on confirmed comparable red"),
}


class Unavailable(ValueError):
    pass


@dataclass(frozen=True)
class Result:
    outcome: str
    checked: int = 0
    expected: int | None = 1
    reason: str | None = None
    complete: bool = False


def verdict(code):
    if code == 124:
        return Result("timed-out", reason="exit 124")
    if code == 75:
        return Result("deferred", reason="resource admission deferred (exit 75)")
    if code:
        return Result("failed", reason=f"exit {code}")
    return Result("ok", 1, complete=True)


def python(script, *args):
    return [sys.executable, ROOT / script, *args]


def evidence_line(path):
    if path.is_file():
        return next((line.strip() for line in path.read_text(errors="replace").splitlines()
                     if line.strip()), None)
    return None


def printable(message):
    return " ".join(str(message).split())


class Worker:
    def __init__(self, request):
        self.request = request
        self.ticket = request["ticket"]
        self.job = self.ticket["suite"]
        self.subject = self.ticket["shard"]
        self.out = Path(request["evidence_output"]).resolve()
        self.out.mkdir(parents=True, exist_ok=True)
        self.events = self.out / "events"
        self.events.mkdir(exist_ok=True)
        self.evidence = request["evidence_dir"].rstrip("/")
        self.emit = os.environ.get("HIRSEL_PERF_EMIT")
        self.submit = os.environ.get("HIRSEL_PERF_SUBMIT")
        self.sample_ids = []
        self.completed = set()
        self.started = wire.now()
        self.seed = int(datetime.fromisoformat(self.started).timestamp())
        self.env = os.environ.copy()
        self.env["TZ"] = "UTC"
        self.env["LLVM_SYS_231_PREFIX"] = str(ROOT / "tools/buck2/toolchains/llvm-files")
        llvm = str(Path(self.env["LLVM_SYS_231_PREFIX"]) / "lib")
        self.env["LD_LIBRARY_PATH"] = os.pathsep.join(filter(bool, (llvm, self.env.get("LD_LIBRARY_PATH"))))

    def artifact(self, target):
        artifacts = self.request["artifacts"]
        entry = artifacts.get(target, artifacts.get("root" + target))
        if not entry:
            raise Unavailable(f"missing prepared artifact {target}")
        [path] = entry["paths"] if "paths" in entry else [entry["path"]]
        result = (Path(self.request.get("kit_root", ".")) / path).resolve()
        if not result.exists():
            raise Unavailable(f"prepared artifact {target} is unavailable")
        return result

    def toolchain(self):
        return self.artifact(TOOLCHAIN) / "hirsel"

    def prepared_outputs(self):
        return json.dumps({target: str(self.artifact(target)) for target in JOBS[self.job].targets})

    def send(self, kind, **fields):
        event_id = str(uuid5(UUID(self.ticket["attempt_id"]),
                             f"{kind}:{fields.get('subject', fields.get('row', ''))}:"
                             f"{fields.get('engine', '')}:{fields.get('outcome', '')}:"
                             f"{fields.get('observed_at', '')}"))
        event = dict(schema=wire.SCHEMA, kind=kind, event_id=event_id,
                     **{key: self.ticket[key] for key in
                        ("attempt_id", "suite", "shard", "commit", "catalog_revision")}, **fields)
        raw = wire.canonical(event)
        evidence = self.events / f"{event_id}.json"
        temporary = evidence.with_suffix(".pending")
        temporary.write_bytes(raw)
        temporary.replace(evidence)
        if self.emit:
            subprocess.run([self.emit, evidence], check=True)
        else:
            command = (json.loads(self.submit) if self.submit else
                       [TOOLS / "perf-board", "--state", self.request["state"],
                        "--owner", self.ticket["owner"], "submit"])
            subprocess.run(command, input=raw, check=True, stdout=subprocess.DEVNULL)
        if kind == "sample":
            self.sample_ids.append(event_id)

    def status(self, result, *, subject=None, path="run.log", started=...):
        subject = subject or self.subject
        now = wire.now()
        self.send("check", subject=subject, observed_at=now, started_at=self.started if started is ... else started,
                  finished_at=None if result.outcome == "running" else now,
                  outcome=result.outcome, checked=result.checked, expected=result.expected,
                  first_error=printable(result.reason) if result.reason else None,
                  evidence=f"{self.evidence}/{path}", complete=result.complete)
        if result.outcome != "running":
            self.completed.add(subject)

    def command(self, command, *, name="run", timeout=None, affinity=CPUS, env=None, output=None):
        if affinity:
            command = ["taskset", "-c", affinity, *command]
        if timeout:
            command = ["timeout", "--kill-after=30s", str(timeout), *command]
        with (self.out / f"{name}.log").open("ab") as log:
            if output is None:
                return subprocess.run(command, cwd=ROOT, env=env or self.env,
                                      stdout=log, stderr=subprocess.STDOUT).returncode
            with output.open("wb") as stdout:
                return subprocess.run(command, cwd=ROOT, env=env or self.env, stdout=stdout, stderr=log).returncode

    def run(self, operation, *, check=True):
        (self.out / "run.log").touch()
        if check:
            self.status(Result("running", expected=None))
        try:
            result = operation(self)
        except (Unavailable, FileNotFoundError) as error:
            result = Result("unavailable", reason=str(error))
        except subprocess.CalledProcessError as error:
            result = verdict(error.returncode)
        except (OSError, ValueError, RuntimeError, KeyError) as error:
            result = Result("startup-failed", reason=str(error))
        if result.reason:
            with (self.out / "run.log").open("a") as log:
                print(f"{result.outcome}: {result.reason}", file=log)
        if check:
            self.status(result)
            for subject in self.ticket.get("subjects", []):
                if subject not in self.completed:
                    outcome = result.outcome if result.outcome != "ok" else "partial"
                    self.status(Result(outcome, expected=None, reason=result.reason or "no subject receipt"),
                                subject=subject, started=None)
        else:
            disposition = {"unavailable": "not-ready", "startup-failed": "not-ready",
                           "partial": "failed", "zero-seeds": "not-run"}.get(result.outcome, result.outcome)
            fields = {"reason": printable(result.reason)} if result.reason else {}
            self.send("finish", finished_at=wire.now(), disposition=disposition,
                      sample_event_ids=self.sample_ids, **fields)
        return {"ok": 0, "deferred": 75, "timed-out": 124, "unavailable": 2}.get(result.outcome, 1)


def fresh_bootstrap(w):
    return verdict(w.command(python("tools/tests/fresh_worktree.py"), affinity=None))


def launcher_cgroup(w):
    # Buck owns the test action's admission and timeout.
    return verdict(w.command([BUCK, "test", "-j4", "//:core-driver-cgroup"], affinity=None))


def law_receipt(logs, code):
    sys.path.insert(0, str(ROOT / "core/tools"))
    from law_report import read_test_report

    checked = expected = 0
    first_red = None
    timed_out = code == 124
    reports = 0
    for path in sorted(logs.rglob("tests.jsonl")) + sorted(logs.rglob("repeat.jsonl")):
        try:
            report, _ = read_test_report(path)
            tests = report["tests"]
        except (OSError, ValueError, KeyError):
            continue
        reports += 1
        expected += len(tests)
        regressions = report.get("law_regressions", [])
        for test in tests:
            expired = test.get("timed_out", False)
            timed_out |= expired
            checked += not expired
            if test.get("passed") is False:
                first_red = first_red or test["definition"]
        if regressions:
            first_red = first_red or str(regressions[0])
    if timed_out:
        return Result("timed-out", checked, None, first_red or "package wall budget expired (exit 124)")
    if code or first_red:
        return Result("failed" if reports else "startup-failed", checked, expected if reports else None,
                      first_red or f"law driver exit {code}", bool(reports and code != 2 and checked == expected))
    if not reports:
        return Result("partial", reason="no package receipt")
    return Result("ok", checked, expected, complete=True)


def law_package(w, subject, output, seconds):
    logs = output / "laws"
    logs.mkdir(parents=True)
    # Compiler stores stay on the job disk. Each law's working files use tmpfs.
    scratch = output / "compiler-scratch"
    scratch.mkdir()
    law_tmp = os.environ.get("HIRSEL_LAWS_SCRATCH_DIR", "/dev/shm")
    env = w.env | {"HIRSEL_LAWS_SCRATCH_DIR": law_tmp}
    mode = "check" if w.job == "laws-lock" else "nightly"
    args = [mode, "--compiler", w.toolchain(), "--compiler-scratch", scratch, "--logs", logs]
    kind, _, package = subject.partition("/")
    if kind == "pins" and mode == "nightly":
        args += ["--pinset", package]
    elif kind == "package" and package:
        args += ["--packages", package]
    else:
        raise ValueError(f"invalid {mode} law subject {subject!r}")
    if mode == "nightly":
        baseline = w.request["law_baseline"]
        if baseline is not None:
            args += ["--commit", wire.digest(baseline, "law baseline", (40,))]
            if locks := w.request.get("baseline_locks"):
                args += ["--baseline-locks", Path(locks).resolve()]
        if w.request.get("pool") == "boat-law":
            args += ["--test-cache", w.out / "pass-cache"]
        (logs / "baseline.json").write_bytes(wire.canonical({"commit": baseline}))
    # Leave time for the package receipt to reach the controller before the outer
    # unit budget stops the worker. No law action gets a larger deadline.
    name = str((output / "run").relative_to(w.out))
    code = w.command(python("core/tools/law_board.py", *args), timeout=seconds, name=name,
                     env=env, affinity=None if w.emit else CPUS)
    if mode == "check":
        result = verdict(code)
        if code == 1:
            result = Result("failed", 1, reason=evidence_line(output / "run.log") or "law lock check failed",
                            complete=True)
        return result
    if kind == "pins":
        for output in sorted((logs / "pins" / package).glob("*/tests.jsonl")):
            exit_file = output.parent / "exit.json"
            report = law_receipt(output.parent, json.loads(exit_file.read_text()) if exit_file.exists() else code)
            lock_error = evidence_line(output.parent / "lock-error.log")
            if lock_error:
                report = Result("failed", report.checked, report.expected, lock_error, report.complete)
            w.status(report, subject=f"{subject}/{output.parent.name}",
                     path=output.relative_to(w.out).as_posix())
    return law_receipt(logs, code)


def laws(w):
    seconds = JOBS[w.job].seconds - 60
    if not w.subject.startswith("batch/"):
        return law_package(w, w.subject, w.out, seconds)
    deadline = time.monotonic() + seconds
    packages = [subject for subject in w.ticket["subjects"] if subject != w.subject]
    checked = 0
    failure = None
    for subject in packages:
        remaining = int(deadline - time.monotonic())
        if remaining < 1:
            failure = Result("timed-out", reason="law batch deadline expired (exit 124)")
            break
        started = wire.now()
        path = f"{subject}/run.log"
        w.status(Result("running", expected=None), subject=subject, path=path, started=started)
        result = law_package(w, subject, w.out / subject, remaining)
        w.status(result, subject=subject, path=path, started=started)
        checked += result.complete
        if result.outcome == "timed-out":
            failure = result
            break
        if result.outcome != "ok" and failure is None:
            failure = result
    if failure is not None:
        return Result(failure.outcome, checked, len(packages), failure.reason, checked == len(packages))
    return Result("ok", checked, len(packages), complete=True)


def trace(w):
    store = w.job == "store-retention-trace"
    package, case, verifier, flags = (
        ("store", "store@1/store/test_store_retention_trace", "proofs/store/check_proofs.py", ["--trace-only"])
        if store else
        ("fleet", "hirsel.ai/fleet@1/laws/sim_sm1_trace_export_ndjson_and_itf",
         "proofs/fleet/check_proofs.py", ["--only", "trace"])
    )
    evidence = w.out / "tests.json"
    code = w.command([w.toolchain(), "test", ROOT / "core/programs" / package, "--libraries", ROOT / "core",
                      "--exact", case, "--json", "--test-timeout", "300", "--store", w.out / "objects",
                      *([] if store else ["--rerun"])], timeout=900, output=evidence)
    if code:
        status = verdict(code)
        return Result(status.outcome, reason=f"{case}: {status.reason}")
    return verdict(w.command(python(verifier, *flags, "--trace-from-tests", evidence), timeout=1800))


def s4_counts(w):
    sys.path.insert(0, str(ROOT / "core/tools"))
    import law_board

    sdk = [w.artifact(target) for target in law_board.SDK_INPUTS]
    transfer = w.artifact("//:bench-store-transfer")
    with law_board.temporary_scratch("s4-objects-", w.out) as scratch:
        rows = law_board.collect_s4(w.toolchain(), w.out, scratch, sdk=sdk, transfer=transfer,
                                    report_counts=False)
    (w.out / "s4.json").write_bytes(wire.canonical(rows))
    for name, row in rows.items():
        status = row["status"]
        if status == "ok":
            result = Result("ok", 1, complete=True)
        else:
            result = Result("failed" if status == "failed" else "partial",
                            int(status == "failed"), reason=row["reason"], complete=(status == "failed"))
        w.status(result, subject=name, path="s4.json")
    checked = sum(row["status"] != "incomplete" for row in rows.values())
    errors = [f"{name}: {row['reason']}" for name, row in rows.items() if row["status"] != "ok"]
    if not errors:
        return Result("ok", checked, len(rows), complete=True)
    return Result("failed" if checked == len(rows) else "partial", checked, len(rows), errors[0],
                  checked == len(rows))


def containment(w):
    return verdict(w.command(python(
        "core/tools/containment_fuzz.py", "nightly", "--cpu-seconds", "3600", "--base-seed", str(w.seed),
        "--jobs", "4", "--run-jobs", "1", "--builds", "evaluator,cranelift-dev,llvm-dev,llvm-release",
        "--compiler", w.artifact(COMPILER), "--runtime", w.artifact(RUNTIME), "--meter-runtime",
        w.artifact(SCRIPTED), "--evaluator", w.artifact(EVALUATOR),
        "--out", w.out / "containment", "--alert", w.out / "containment/alert.txt")))


def ownership(w):
    code = w.command(python("core/tools/test_ownership_soundness_fuzz.py"))
    if code:
        return verdict(code)
    return verdict(w.command(python(
        "core/tools/ownership_soundness_fuzz.py", "nightly", "--count", "240", "--cpu-seconds", "600",
        "--base-seed", str(w.seed), "--jobs", "4", "--builds", "evaluator,cranelift-dev,llvm-dev",
        "--shrink", "--compiler", w.artifact(COMPILER), "--runtime-archive", w.artifact(RUNTIME),
        "--evaluator", w.artifact(EVALUATOR), "--out", w.out / "ownership",
        "--alert", w.out / "ownership/alert.txt")))


def media_vectors(w):
    for tool in ("ffmpeg", "ffprobe"):
        if shutil.which(tool) is None:
            raise Unavailable(f"{tool} is unavailable")
    env = w.env | {"HIRSEL": str(w.toolchain())}
    return verdict(w.command([ROOT / "core/programs/media_record/test-vectors.sh", w.out / "media/work",
                              "--libraries", ROOT / "core"], env=env, timeout=300))


def w2_damage(w):
    bundle = w.out / "w2"
    code = w.command(python("core/tools/store_crash_tests.py", "prepare", "--compiler", w.artifact(COMPILER),
                            "--runtime", w.artifact(SCRIPTED), "--bridge", w.artifact(CRASH), "--bundle", bundle))
    if code:
        return verdict(code)
    return verdict(w.command([TOOLS / "boat-dispatch", "--log-dir", w.out / "boat-logs",
                              "--job-class", "vopr", "w2-damage", bundle,
                              f"python3 store_crash_tests.py sweep {w.seed * 4}"]))


def n1(w):
    node = shutil.which(w.env.get("BOARD_NODE") or "node", path=w.env["PATH"])
    if node is None or shutil.which("npm", path=f"{Path(node).parent}:{w.env['PATH']}") is None:
        raise Unavailable("N1 requires Node and npm")
    work = w.out / "n1"
    env = w.env | {"PATH": f"{Path(node).parent}:{w.env['PATH']}"}
    code = w.command(python("core/programs/webrtc_sfu/service/run.py", "--hirsel", w.toolchain(),
                            "--work", work, "--build-only"), env=env, affinity=None)
    if code:
        return verdict(code)
    return verdict(w.command([node, ROOT / "core/programs/webrtc_sfu/service/n1.mjs", "--sfu", work / "sfu"],
                             timeout=900, env=env | {"TMPDIR": str(work)}, affinity=None))


def sanitizers(w):
    code = w.command(python("tools/sanitizers/run.py", "all", "--defer-if-missing", "--clean-target",
                            "--target-dir", w.out / "sanitizers-target", "--json", w.out / "sanitizers.json"))
    return Result("unavailable", reason="nightly/Miri toolchain unavailable") if code == 75 else verdict(code)


def decoders(w):
    hosts = [part for target in DECODERS for part in ("--host", w.artifact(target))]
    return verdict(w.command(python(
        "tools/decoder-fuzz/discover.py", "nightly", "--seed", str(w.seed), "--search-cpu-seconds", "60",
        "--reduction-cpu-seconds", "10", *hosts, "--compiler", w.artifact(COMPILER), "--runtime",
        w.artifact(RUNTIME), "--out", w.out / "decoder-discovery", "--alert", w.out / "decoder-discovery/alert.txt")))


CHECKS = {
    "fresh-bootstrap": fresh_bootstrap, "launcher-cgroup": launcher_cgroup, "laws-lock": laws, "laws": laws,
    "store-retention-trace": trace, "fleet-sm1-trace": trace, "s4-counts": s4_counts,
    "containment": containment, "ownership": ownership, "media-vectors": media_vectors,
    "w2-damage": w2_damage, "n1-browser-room": n1, "sanitizers-miri": sanitizers, "decoder-discovery": decoders,
}


def law_queue():
    sys.path.insert(0, str(ROOT / "core/tools"))
    import law_board

    workspace = law_board.hcfg.projected(law_board.WORKSPACE / "hirsel.hcfg", "pkg_v1.Workspace")["value"]
    return {
        "laws-lock": [f"package/{name}" for name in law_board.lock_packages()],
        "laws": [f"package/{name}" for name in workspace["members"]] +
                [f"pins/{file.parent.name}" for file in sorted(law_board.external_pins.PINS.glob("*/hirsel.hcfg"))],
    }


def law_baseline(store, catalog, ancestors, commit, slot):
    """Select the nearest ancestor with a fully green law generation."""
    expected = {(job, subject) for job in ("laws", "laws-lock")
                for shard in catalog.suites.get(job, {}).get("shards", {}).values()
                for subject in shard["subjects"]}
    if not expected:
        return None
    with store._write() as db:
        db.execute("""CREATE TABLE IF NOT EXISTS law_baseline_selection (
            commit_sha TEXT NOT NULL, slot INTEGER NOT NULL, baseline TEXT,
            PRIMARY KEY (commit_sha, slot))""")
        saved = db.execute("SELECT baseline FROM law_baseline_selection WHERE commit_sha=? AND slot=?",
                           (commit, slot)).fetchone()
        if saved is not None:
            return saved["baseline"]
        rows = db.execute("""SELECT * FROM (
            SELECT c.job, c.subject, c.outcome, c.complete, a.commit_sha, a.slot,
                ROW_NUMBER() OVER (PARTITION BY c.job,c.subject,a.commit_sha,a.slot
                    ORDER BY a.generation DESC,a.retry DESC,c.finished_at IS NOT NULL DESC,c.observed_at DESC) AS latest
            FROM check_status c JOIN attempt a USING (attempt_id)
            WHERE c.job IN ('laws', 'laws-lock') AND a.purpose='ordinary' AND a.fenced_at IS NULL
        ) WHERE latest=1 AND complete=1 AND outcome='ok'""")
        greens = {}
        for row in rows:
            key = row["commit_sha"], row["slot"]
            greens.setdefault(key, set()).add((row["job"], row["subject"]))
        completed = {sha for (sha, _), subjects in greens.items() if expected <= subjects}
        baseline = next((sha for sha in ancestors if sha in completed), None)
        db.execute("INSERT INTO law_baseline_selection VALUES (?, ?, ?)", (commit, slot, baseline))
        return baseline


def manifest():
    from perf_board.remaining_jobs import GOALS, WEEKLY_STAGES, build_rows, counter_rows, density_rows, weekly_rows

    laws = law_queue()
    import law_board

    pin_members = {}
    for file in sorted(law_board.external_pins.PINS.glob("*/hirsel.hcfg")):
        pinset = f"pins/{file.parent.name}"
        package = law_board.hcfg.projected(file, "pkg_v1.Package")["value"]
        pin_members[pinset] = [f"{pinset}/{alias}" for alias, binding in package["dependencies"]
                               if binding["case"] != "Toolchain"]
    jobs, suites = {}, {}
    for name, spec in JOBS.items():
        if name in GOALS:
            rows = counter_rows(name)
        elif name in WEEKLY_STAGES:
            rows = weekly_rows(name)
        elif name == "place-density":
            rows = density_rows()
        elif name == "build-diagnostics":
            rows = build_rows()
        else:
            rows = None
        shards = {}
        scheduled = laws.get(name, ("main",))
        batches = {}
        if name == "laws":
            # The 5089 timings put Runner, Store and Platform above 30 minutes
            # each under contention. Give each its own lease and start the long
            # packages before the five shards of shorter packages.
            dedicated = [subject for subject in ("package/runner", "package/store", "package/platform")
                         if subject in scheduled]
            packages = [subject for subject in scheduled if subject.startswith("package/")
                        and subject not in dedicated]
            batches = {f"batch/{index}": packages[index::5] for index in range(min(5, len(packages)))}
            scheduled = [*dedicated, *batches, *(subject for subject in scheduled if subject.startswith("pins/"))]
        for subject in scheduled:
            subjects = [subject, *pin_members.get(subject, ())]
            subjects.extend(batches.get(subject, ()))
            if name == "s4-counts":
                subjects.extend(law_board.S4_COUNTS)
            shards[subject] = ({"kind": "perf", "rows": rows} if rows is not None else
                               {"kind": "check", "subjects": subjects})
        jobs[name] = {"seconds": spec.seconds, "targets": spec.targets, "placement": spec.placement,
                      "cadence": spec.cadence, "worker": "tools/perf-check-worker"}
        suites[name] = {"owner": "verification", "shards": {
            shard: fields | {"hosts": [spec.placement]} for shard, fields in shards.items()}}
    jobs["vopr"] = {"placement": "receipt-owner", "cadence": "nightly receipt", "worker": "tools/perf-check-vopr"}
    suites["vopr"] = {"owner": "verification", "shards": {
        "nightly": {"kind": "check", "hosts": ["receipt-owner"], "subjects": ["nightly"]}}}
    return {"jobs": jobs, "catalog": {
        "hosts": {spec["placement"]: {} for spec in jobs.values()}, "suites": suites,
    }}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    command = parser.add_mutually_exclusive_group()
    command.add_argument("--law-queue", action="store_true")
    command.add_argument("--manifest", action="store_true")
    parser.add_argument("--state", type=Path)
    parser.add_argument("--peers", type=Path)
    parser.add_argument("--law-baseline", help="Frozen prior law SHA, or 'none' for the first nightly selection")
    parser.add_argument("request", nargs="?", type=Path)
    args = parser.parse_args()
    if args.law_queue:
        print(json.dumps(law_queue()))
        return 0
    if args.manifest:
        print(json.dumps(manifest(), sort_keys=True))
        return 0
    if args.request is None:
        parser.error("a dispatcher request file is required")
    request = wire.decode(args.request.read_bytes())
    if args.state is not None:
        request["state"] = args.state
    elif "state" not in request and args.request.name == "request.json":
        request["state"] = args.request.resolve().parents[2]
    if args.peers is not None:
        request["peers"] = args.peers
    if args.law_baseline is not None:
        request["law_baseline"] = None if args.law_baseline == "none" else args.law_baseline
    if "evidence_output" not in request:
        request["evidence_output"] = args.request.resolve().parent / "returned/perf-evidence"
        request["evidence_dir"] = f"dispatch/{request['ticket']['attempt_id']}/returned/perf-evidence"
    w = Worker(request)
    if request["sha"] != w.ticket["commit"]:
        raise ValueError("request SHA differs from ticket")
    if w.job in CHECKS:
        operation = CHECKS[w.job]
        check = True
    else:
        from perf_board.remaining_jobs import GOALS, WEEKLY_STAGES, run_remaining
        operation = run_remaining
        check = w.job not in {*GOALS, *WEEKLY_STAGES, "place-density", "build-diagnostics"}
    return w.run(operation, check=check)
