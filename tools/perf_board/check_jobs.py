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
sys.path.insert(0, str(ROOT / "core/tools"))
from pinned_workspace import realtime  # noqa: E402
TOOLS = ROOT / "tools"
BUCK = ROOT / ".buck2/bin/buck2"
TOOLCHAIN = "//:hirsel-toolchain"
COMPILER = "//:hirsel-cli-bin-hirsel"
RUNTIME = "//:core-driver-runtime-pic"
SHIPPING_RUNTIME = "//:hirsel-core-rt-archives"
SCRIPTED = "//:core-scripted-runtime-pic"
EVALUATOR = "//:hirsel-core-contract-eval-bin-hirsel-core-contract-eval"
CRASH = "//:core-store-crash-provider[shared]"
DECODERS = tuple(f"//:{name}-decoder-fuzz" for name in
                 ("hirsel-core-net", "hirsel-data", "hirsel-mod", "hirsel-pkg"))
CPUS = "8-11"


@dataclass(frozen=True)
class Job:
    seconds: int
    targets: tuple = ()
    placement: str = "controller"
    cadence: str = "nightly"


JOBS = {
    "fresh-bootstrap": Job(1800),
    "launcher-cgroup": Job(3600),
    "laws": Job(7200, (TOOLCHAIN,), "boat-law"),
    "store-retention-trace": Job(2700, (TOOLCHAIN,)),
    "fleet-sm1-trace": Job(2700, (TOOLCHAIN,)),
    "runner-gate-trace": Job(2700, (TOOLCHAIN,)),
    "s4-counts": Job(3600, (TOOLCHAIN, "//:bench-store-transfer", RUNTIME, "//tools/buck2:sdk-node",
                          "//tools/buck2:sdk-typescript", "//tools/buck2:sdk-node-types",
                          "//tools/buck2:sdk-undici-types")),
    "containment": Job(7200, (COMPILER, RUNTIME, SCRIPTED, EVALUATOR)),
    "ownership": Job(3600, (COMPILER, RUNTIME, EVALUATOR)),
    "media-vectors": Job(900, (TOOLCHAIN,)),
    # Its fsync ladders may not run on the controller.
    "store-disk-bench": Job(1800, (COMPILER, SHIPPING_RUNTIME), "boat-law"),
    "w2-damage": Job(3600, (COMPILER, SCRIPTED, CRASH)),
    "n1-browser-room": Job(3600, (TOOLCHAIN,)),
    "sanitizers-miri": Job(7200),
    "decoder-discovery": Job(3600, (COMPILER, RUNTIME, *DECODERS)),
    "counter-place-churn": Job(1800, (TOOLCHAIN,)),
    "place-density": Job(3600, (TOOLCHAIN,)),
    "build-diagnostics": Job(600, cadence="on shared build"),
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
    laws: list | None = None
    evidence: str | None = None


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


def printable(message):
    return " ".join(str(message).split())


class Worker:
    def __init__(self, request, *, work=None):
        self.request = request
        self.ticket = request["ticket"]
        self.job = self.ticket["suite"]
        self.subject = request.get("subject", self.ticket["shard"])
        self.expected_subjects = request.get("expected_subjects", self.ticket.get("subjects", []))
        self.out = Path(request["evidence_output"]).resolve()
        self.work = work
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

    def booked_measurement(self):
        reservation = self.request.get("reservation", {})
        cpus = reservation.get("cpus", {}).get("measure")
        host = self.request["host"]
        if (not cpus or not isinstance(host, dict) or not self.request.get("calibration")
                or self.request.get("affinity") != cpus or host["cpus"]["measure"] != cpus
                or not set(cpus) <= set(self.request.get("reserved_cpus", ()))):
            raise Unavailable("measurement requires the calibrated CPU reservation")
        return host, cpus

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
                  evidence=f"{self.evidence}/{path}", complete=result.complete,
                  **({"laws": result.laws} if result.laws is not None else {}))
        if result.outcome != "running":
            self.completed.add(subject)

    def command(self, command, *, name="run", timeout=None, affinity=CPUS, env=None, output=None):
        # The controller's check CPUs do not exist on a Boat guest, which owns the whole VM.
        if affinity and not self.emit:
            command = ["taskset", "-c", affinity, *command]
        if timeout:
            command = ["timeout", "--kill-after=30s", str(timeout), *command]
        with (self.out / f"{name}.log").open("ab") as log:
            if output is None:
                return subprocess.run(command, cwd=ROOT, env=env or self.env,
                                      stdout=log, stderr=subprocess.STDOUT).returncode
            with output.open("wb") as stdout:
                return subprocess.run(command, cwd=ROOT, env=env or self.env, stdout=stdout, stderr=log).returncode

    def scratch(self, name):
        path = self.work / name
        if path.is_relative_to(self.out):
            raise ValueError(f"{name} must be outside returned evidence")
        return path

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
            self.status(result, path=result.evidence or "run.log")
            for subject in self.expected_subjects:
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


def _format_law_failure(test):
    definition = test["definition"]
    failure = test.get("failure")
    if not failure:
        return definition
    if isinstance(failure, dict):
        parts = []
        if failure.get("kind"):
            parts.append(str(failure["kind"]))
        if failure.get("detail"):
            parts.append(str(failure["detail"]))
        summary = ": ".join(parts) if parts else json.dumps(failure, sort_keys=True)
        if failure.get("site"):
            summary = f"{summary} at {failure['site']}"
    else:
        summary = str(failure)
    return f"{definition} ({summary})"


def _law_failure_lines(logs, out):
    sys.path.insert(0, str(ROOT / "core/tools"))
    from law_report import read_test_report

    lines = []
    for path in sorted(logs.rglob("tests.jsonl")):
        try:
            report, _ = read_test_report(path)
            tests = report["tests"]
        except (OSError, ValueError, KeyError):
            continue
        rel = path.relative_to(out).as_posix() if path.is_relative_to(out) else str(path)
        for test in tests:
            if test.get("passed") is not False:
                continue
            status = test.get("status")
            suffix = f" [status {status}]" if status is not None else ""
            lines.append(f"failure: {_format_law_failure(test)}{suffix} (see {rel})")
            if test.get("repro"):
                lines.append(f"repro: {test['repro']}")
    return lines


def law_receipt(logs, code, *, root=None):
    sys.path.insert(0, str(ROOT / "core/tools"))
    from law_report import read_test_report

    checked = expected = 0
    first_red = None
    first_evidence = None
    timed_out = code == 124
    reports = []
    incomplete = None
    executed = 0
    for path in sorted(logs.rglob("tests.jsonl")):
        try:
            report, _ = read_test_report(path)
            tests = report["tests"]
        except (OSError, ValueError, KeyError):
            incomplete = incomplete or "missing package receipt"
            continue
        if not tests:
            continue
        expected += len(tests)
        for test in tests:
            expired = test.get("timed_out", False)
            timed_out |= expired
            checked += not expired
            executed += test.get("source") == "executed" and not expired
            if test.get("passed") is False:
                if first_red is None:
                    first_red = _format_law_failure(test)
                    if root is not None and path.is_relative_to(root):
                        first_evidence = path.relative_to(root).as_posix()
        if timed_out:
            continue
        repeat = path.with_name("repeat.jsonl")
        if repeat.is_file():
            try:
                repeated, _ = read_test_report(repeat)
                executed += sum(test.get("source") == "executed" and not test.get("timed_out")
                                for test in repeated["tests"])
            except (OSError, ValueError, KeyError):
                incomplete = incomplete or "missing repeated body receipt"
        reach = report.get("reach")
        if not reach or reach.get("unobserved") or report["summary"].get("not_run"):
            incomplete = incomplete or (reach or {}).get("unobserved") or "incomplete package reach"
            continue
        witnesses = []
        laws = 0
        for test in tests:
            for law in test["laws"]:
                laws += law["callee"] != "sometimes"
                witnesses.extend([test["definition"], law["site"], label, hits]
                                 for label, hits in sorted(law["witnessed"].items()))
        reports.append(dict(package=reach["package"], tests=len(tests), law_count=laws,
                            witnesses=witnesses, tripwires=reach["tripwires"],
                            definitions={row["definition"]: len(row["unreached"])
                                         for row in reach["definitions"]},
                            reached_outside=reach["reached_outside"]))
    if timed_out:
        return Result("timed-out", checked, None, first_red or "package wall budget expired (exit 124)",
                      evidence=first_evidence)
    if code and not checked:
        return Result("startup-failed", reason=f"law driver exit {code}")
    if incomplete or not executed or not reports or code == 2:
        return Result("partial", checked, expected, incomplete or first_red or "zero executed law bodies",
                      evidence=first_evidence)
    if code or first_red:
        return Result("failed", checked, expected, first_red or f"law driver exit {code}", True, reports,
                      evidence=first_evidence)
    return Result("ok", checked, expected, complete=True, laws=reports)


def law_package(w, subject, output, seconds):
    logs = output / "laws"
    logs.mkdir(parents=True)
    # Compiler stores stay on the job disk. Each law's working files use tmpfs.
    scratch = output / "compiler-scratch"
    scratch.mkdir()
    law_tmp = os.environ.get("HIRSEL_LAWS_SCRATCH_DIR", "/dev/shm")
    env = w.env | {"HIRSEL_LAWS_SCRATCH_DIR": law_tmp}
    args = ["nightly", "--compiler", w.toolchain(), "--compiler-scratch", scratch, "--logs", logs]
    kind, _, package = subject.partition("/")
    if kind == "pins":
        args += ["--pinset", package]
    elif kind == "package" and package:
        args += ["--packages", package]
    else:
        raise ValueError(f"invalid law subject {subject!r}")
    if w.request.get("pool") == "boat-law":
        args += ["--test-cache", w.out / "pass-cache"]
    # Leave time for the package receipt to reach the controller before the outer
    # unit budget stops the worker. No law action gets a larger deadline.
    name = str((output / "run").relative_to(w.out))
    code = w.command(python("core/tools/law_board.py", *args), timeout=seconds, name=name,
                     env=env)
    details = _law_failure_lines(logs, w.out)
    if details:
        with (output / "run.log").open("a") as log:
            for line in details:
                print(line, file=log)
    if kind == "pins":
        for test_log in sorted((logs / "pins" / package).glob("*/tests.jsonl")):
            exit_file = test_log.parent / "exit.json"
            report = law_receipt(test_log.parent, json.loads(exit_file.read_text()) if exit_file.exists() else code,
                                 root=w.out)
            w.status(report, subject=f"{subject}/{test_log.parent.name}",
                     path=test_log.relative_to(w.out).as_posix())
    return law_receipt(logs, code, root=w.out)


def laws(w):
    return law_package(w, w.subject, w.out, JOBS[w.job].seconds - 60)


# job: (package, trace law, verifier, verifier flags, rerun)
TRACES = {
    "store-retention-trace": ("store", "store@1/store/test_store_retention_trace", "proofs/store/check_proofs.py",
                              ["--trace-only"], False),
    "fleet-sm1-trace": ("fleet", "hirsel.ai/fleet@1/laws/sim_sm1_trace_export_ndjson_and_itf",
                        "proofs/fleet/check_proofs.py", ["--trace-only"], True),
    "runner-gate-trace": ("runner", "runner@1/runner/test_runner_gate_trace", "proofs/runner/check_proofs.py",
                          ["--trace-only"], False),
}


def trace(w):
    package, case, verifier, flags, rerun = TRACES[w.job]
    evidence = w.out / "tests.json"
    code = w.command([w.toolchain(), "test", ROOT / "core/programs" / package, "--libraries", ROOT / "core",
                      "--exact", case, "--json", "--test-timeout", "300", "--store", w.out / "objects",
                      *(["--rerun"] if rerun else [])], timeout=900, output=evidence)
    if code:
        status = verdict(code)
        return Result(status.outcome, reason=f"{case}: {status.reason}")
    return verdict(w.command(python(verifier, *flags, "--trace-from-tests", evidence), timeout=1800))


def s4_counts(w):
    sys.path.insert(0, str(ROOT / "core/tools"))
    import law_board

    if w.subject == "main":
        from perf_board.store import Store

        statuses = {row["subject"]: row for row in Store(w.request["state"]).check_status(job="s4-counts")
                    if row["commit"] == w.ticket["commit"] and row["subject"] in law_board.S4_COUNTS}
        (w.out / "s4.json").write_bytes(wire.canonical(statuses))
        expected = len(law_board.S4_COUNTS)
        if len(statuses) != expected or any(row["finished_at"] is None for row in statuses.values()):
            return Result("partial", sum(row["finished_at"] is not None for row in statuses.values()),
                          expected, "fixed-work subject receipts are pending")
        reds = [row for row in statuses.values() if row["outcome"] != "ok"]
        return Result("failed" if reds else "ok", expected, expected,
                      reds[0]["first_error"] if reds else None, complete=True)
    sdk = [w.artifact(target) for target in law_board.SDK_INPUTS] if w.subject == "sdk/steady/one" else None
    transfer = w.artifact("//:bench-store-transfer") if w.subject == "transfer/body" else None
    with law_board.temporary_scratch("s4-objects-", w.out) as scratch:
        rows = law_board.collect_s4(w.toolchain(), w.out, scratch, sdk=sdk, transfer=transfer,
                                    subjects=(w.subject,))
    (w.out / "s4.json").write_bytes(wire.canonical(rows))
    row = rows[w.subject]
    if row["status"] == "ok":
        return Result("ok", 1, 1, complete=True)
    if row["status"] == "failed":
        return Result("failed", 1, 1, row["reason"], complete=True)
    return Result("partial", 0, 1, row["reason"])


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


def store_disk_bench(w):
    """Keeps core/tools/store_disk_bench.py executed on a Boat guest's disk: release images, one RB
    durable-contents check and the R6 phase with its manifest oracle, unshielded (the i9 board owns
    shielded and fsync timing)."""
    sys.path.insert(0, str(ROOT / "core/tools"))
    from measurement_artifacts import PLATFORM, identity

    compiler = w.artifact(COMPILER)
    runtime = w.artifact(SHIPPING_RUNTIME) / PLATFORM / "libhirsel_core_rt.a"
    # A dispatched artifact is not a pinned measurement identity, so the record is diagnostic.
    record = identity(compiler, runtime, "release", diagnostic=True) | {
        "compiler": str(compiler), "runtime": str(runtime)}
    artifacts = w.out / "artifacts.json"
    artifacts.write_text(json.dumps(record, indent=2) + "\n")
    work = w.scratch("store-disk")
    work.mkdir(parents=True, exist_ok=True)
    if w.request.get("pool") == "boat-law":
        # The Boat image's default perf policy refuses the unshielded phase counters.
        w.command(["sudo", "-n", "sysctl", "-q", "-w", "kernel.perf_event_paranoid=-1"], name="prepare")
    # Record which filesystem the journal frames were made durable on.
    w.command(["df", "-PT", work], name="prepare")
    common = ["--artifacts", artifacts, "--out", work, "--profile", "release"]
    for name, flags in (("prepare", ["--prepare"]), ("check-burst", ["--check-burst", "normal"]),
                        ("measure", ["--measure", "--unshielded", "--workload", "R6"])):
        code = w.command(python("core/tools/store_disk_bench.py", *common, *flags), name=name)
        if code:
            return verdict(code)
    shutil.copy2(work / "samples.json", w.out / "samples.json")
    return verdict(0)


def media_vectors(w):
    for tool in ("ffmpeg", "ffprobe"):
        if shutil.which(tool) is None:
            raise Unavailable(f"{tool} is unavailable")
    env = w.env | {"HIRSEL": str(w.toolchain())}
    vectors = realtime(w.out / "media", w.toolchain()) / "media_record/test-vectors.sh"
    return verdict(w.command([vectors, w.out / "media/work"], env=env, timeout=300))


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
    service = realtime(w.out / "n1-source", w.toolchain()) / "webrtc_sfu/service"
    code = w.command([sys.executable, service / "run.py", "--hirsel", w.toolchain(),
                      "--work", work, "--build-only"], env=env, affinity=None)
    if code:
        return verdict(code)
    return verdict(w.command([node, Path(__file__).with_name("n1.mjs"), "--sfu", work / "sfu"],
                             timeout=900, env=env | {"TMPDIR": str(work)}, affinity=None))


def sanitizers(w):
    scratch = w.scratch("sanitizers-target")
    scratch.mkdir()
    try:
        code = w.command(python("tools/sanitizers/run.py", "all", "--defer-if-missing",
                                "--target-dir", scratch, "--json", w.out / "sanitizers.json"))
    finally:
        shutil.rmtree(scratch)
    return Result("unavailable", reason="nightly/Miri toolchain unavailable") if code == 75 else verdict(code)


def decoders(w):
    hosts = [part for target in DECODERS for part in ("--host", w.artifact(target))]
    return verdict(w.command(python(
        "tools/decoder-fuzz/discover.py", "nightly", "--seed", str(w.seed), "--search-cpu-seconds", "60",
        "--reduction-cpu-seconds", "10", *hosts, "--compiler", w.artifact(COMPILER), "--runtime",
        w.artifact(RUNTIME), "--out", w.out / "decoder-discovery", "--alert", w.out / "decoder-discovery/alert.txt")))


CHECKS = {
    "fresh-bootstrap": fresh_bootstrap, "launcher-cgroup": launcher_cgroup, "laws": laws,
    "store-retention-trace": trace, "fleet-sm1-trace": trace, "runner-gate-trace": trace, "s4-counts": s4_counts,
    "containment": containment, "ownership": ownership, "media-vectors": media_vectors,
    "store-disk-bench": store_disk_bench,
    "w2-damage": w2_damage, "n1-browser-room": n1, "sanitizers-miri": sanitizers, "decoder-discovery": decoders,
}


def law_queue():
    sys.path.insert(0, str(ROOT / "core/tools"))
    import law_board

    workspace = law_board.hcfg.projected(law_board.WORKSPACE / "hirsel.hcfg", "pkg_v1.Workspace")["value"]
    separately_tested = {
        "claim_rule",  # no laws of its own; Store and fleet_kernel laws run it
        "lease_directory",  # Fleet directory laws
        "replay",  # property laws live in hirsel-lang/realtime (replay_receive_laws)
        "registry_policy",  # schema only; core/tools/settings_reference.py reads it
        "runner/fixtures",  # core-runner-r0-crash-order-cranelift
        "runner/fixtures/sized_ingress",  # sizing fixtures read by package/runner laws
        "runner/fixtures/sized_room",
        "runner/fixtures/sized_stack",
        "store-bucket-tool",  # no laws; the Fleet bucket scripts run bucket_tool
        "store-crash",  # core-runner-r0-crash-order-cranelift
        "wasm_numbers",  # Installed Compute release gate
        "wire",  # Wire process fixtures
    }
    return {
        "laws": [f"package/{name}" for name in workspace["members"] if name not in separately_tested] +
                [f"pins/{name}" for name in sorted(law_board.external_pins.COHORTS)],
    }


def manifest():
    from perf_board.remaining_jobs import GOALS, build_rows, counter_rows, density_rows

    laws = law_queue()
    import law_board

    pin_members = {}
    for name, directory in sorted(law_board.external_pins.COHORTS.items()):
        pinset = f"pins/{name}"
        package = law_board.hcfg.projected(directory / "hirsel.hcfg", "pkg_v1.Package")["value"]
        pin_members[pinset] = [f"{pinset}/{alias}" for alias, binding in package["dependencies"]
                               if binding["case"] != "Toolchain"]
    jobs, suites = {}, {}
    for name, spec in JOBS.items():
        if name in GOALS:
            rows = counter_rows(name)
        elif name == "place-density":
            rows = density_rows()
        elif name == "build-diagnostics":
            rows = build_rows()
        else:
            rows = None
        shards = {}
        scheduled = (*law_board.S4_COUNTS, "main") if name == "s4-counts" else laws.get(name, ("main",))
        for subject in scheduled:
            subjects = [subject, *pin_members.get(subject, ())]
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
    if "evidence_output" not in request:
        request["evidence_output"] = args.request.resolve().parent / "returned/perf-evidence"
        request["evidence_dir"] = f"dispatch/{request['ticket']['attempt_id']}/returned/perf-evidence"
    w = Worker(request, work=args.request.resolve().parent)
    if request["sha"] != w.ticket["commit"]:
        raise ValueError("request SHA differs from ticket")
    if w.job in CHECKS:
        operation = CHECKS[w.job]
        check = True
    else:
        from perf_board.remaining_jobs import GOALS, run_remaining
        operation = run_remaining
        check = w.job not in {*GOALS, "place-density", "build-diagnostics"}
    return w.run(operation, check=check)
