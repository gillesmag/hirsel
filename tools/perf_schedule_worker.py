"""Execute one persisted perf attempt. The minute tick never waits for this work."""
import gzip
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import runpy
import shlex
import shutil
import socket
import subprocess
import sys
import tarfile
import time

from perf_board_transport import EVENTS, submit
from perf_canary_runner import CommandError, Deadline, Refused, command, submit_inputs
from perf_canary_state import write_json
from perf_schedule import BOAT_POOLS, BOAT_TRANSFER_SECONDS, kiln_route

TOOLS = Path(__file__).resolve().parent
RETURN_GRACE = 60
BUCK_STOP_GRACE = 15
MEASURE_OUTCOMES = {0: "ok", 65: "failed-oracle", 66: "regression", 69: "unavailable",
                    75: "deferred-capacity", 124: "timeout", 137: "timeout"}
SSH_OPTIONS = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"]


def artifact_digest(path):
    """Hash the materialized files the consumer can read, including linked inputs."""
    if path.is_file():
        with path.open("rb") as contents:
            return hashlib.file_digest(contents, "sha256").hexdigest()
    if not path.is_dir():
        raise ValueError(f"missing build output {path}")
    hashes = {child.name: (child.stat().st_mode, artifact_digest(child))
              for child in sorted(path.iterdir())}
    return hashlib.sha256(json.dumps(hashes, sort_keys=True).encode()).hexdigest()


def snapshot_output(source, checkout, snapshot, deadline):
    destination = snapshot / source.relative_to(checkout)
    if destination.exists():
        return destination
    destination.parent.mkdir(parents=True, exist_ok=True)
    command(["cp", "-aL", "--reflink=auto", "--", source, destination], deadline)
    return destination


def select_checkout(checkout, repository, sha, deadline):
    if checkout.exists():
        command(["git", "checkout", "--detach", "--quiet", sha], deadline, cwd=checkout)
    else:
        command(["git", "-C", repository, "worktree", "add", "--detach", "--quiet", checkout, sha], deadline)


def clean_build(checkout, deadline):
    command([checkout / ".buck2/bin/buck2", "clean"], deadline, cwd=checkout)
    # measurement_artifacts.py writes pins outside Buck2's v2 output tree.
    # Consumers use the copies in the dispatch snapshot.
    try:
        shutil.rmtree(checkout / "buck-out/measurement")
    except FileNotFoundError:
        pass


def build(request, repository, work, deadline):
    checkout = Path(request["checkout"])
    canary = request["phase"] == "canary-prebuild"
    buck = checkout / ".buck2/bin/buck2"
    if not canary and buck.exists() and (checkout / "buck-out").exists():
        # A killed worker can leave outputs before its final cleanup.
        clean_build(checkout, deadline)
    select_checkout(checkout, repository, request["sha"], deadline)
    receipt = {"checkout": str(checkout), "sha": request["sha"]}
    try:
        execution = submit_inputs(checkout, work, deadline, request["targets"], materialize=not canary,
                                  platform=request["platform"], fast_class=canary, keep_going=True,
                                  fetch_registry=False)
        outputs = execution.pop("outputs")
        receipt["execution"] = execution
        complete = {}
        if canary:
            if execution["returncode"] == 0:
                complete = {label: {"remote": True, "execution": execution, "checkout": str(checkout)}
                            for label in request["targets"]}
        else:
            started = time.monotonic()
            base = checkout / "buck-out"
            snapshot = work / "artifacts"
            for label in request["targets"]:
                output = outputs.get(f"root{label}") if label.startswith("//") else outputs.get(label)
                if output:
                    path = checkout / output
                    if not path.absolute().is_relative_to(base):
                        raise ValueError(f"build output is outside the checkout's Buck outputs: {path}")
                    pinned = snapshot_output(path, checkout, snapshot, deadline)
                    complete[label] = {"path": str(pinned), "sha256": artifact_digest(pinned),
                                       "checkout": str(checkout), "source": str(path)}
            compiler = complete.get("//:hirsel-cli-bin-hirsel")
            runtime = complete.get("//:hirsel-core-rt-archives")
            if compiler:
                compiler["build_event_log"] = execution["event_log"]
            if compiler and runtime:
                platform = "x86_64-unknown-linux-gnu"
                checks = command([sys.executable, checkout / "core/tools/measurement_artifacts.py",
                                  "--compiler", compiler["source"], "--compiler-profile", "release",
                                  "--runtime", Path(runtime["source"]) / platform / "libhirsel_core_rt.a"],
                                 deadline, cwd=checkout)
                receipt["shipping"] = json.loads(checks.stdout)
                for kind, asset in (("compiler", compiler), ("runtime", runtime)):
                    pinned = snapshot_output(Path(receipt["shipping"][kind]), checkout, snapshot, deadline)
                    receipt["shipping"][kind] = str(pinned)
                    asset["shipping"] = {"path": str(pinned),
                                         "sha256": receipt["shipping"][f"{kind}_archive_sha256"
                                                                        if kind == "runtime" else "compiler_sha256"]}
                compiler["provenance"] = receipt["shipping"]
            if any(Path(asset["path"]).is_file() and os.access(asset["path"], os.X_OK) for asset in complete.values()):
                llvm = checkout / "tools/buck2/toolchains/llvm-files"
                for directory in ("engine", "lib"):
                    snapshot_output(llvm / directory, checkout, snapshot, deadline)
            receipt["identity_s"] = time.monotonic() - started
        receipt["artifacts"] = complete
        if execution["returncode"]:
            receipt["reason"] = execution["failure"]
            return "build-error", receipt
        if set(complete) != set(request["targets"]):
            return "infrastructure", receipt | {"reason": "Buck omitted a requested output"}
        return "ok", receipt
    except Refused as error:
        receipt["reason"] = str(error)
        return ("build-error" if error.status == "unbuildable" else "infrastructure"), receipt
    finally:
        if buck.exists():
            if canary:
                command([buck, "kill"], Deadline(time.monotonic, time.monotonic() + BUCK_STOP_GRACE),
                        cwd=checkout, check=False)
            else:
                clean_build(checkout, Deadline(time.monotonic, time.monotonic() + RETURN_GRACE))


def run_logged(argv, work, deadline, *, cwd=None, env=None, stdin=subprocess.DEVNULL):
    with (work / "worker.log").open("ab") as output, subprocess.Popen(
            argv, cwd=cwd, env=env, stdin=stdin, stdout=output,
            stderr=subprocess.STDOUT) as child:
        try:
            return child.wait(deadline.remaining())
        except (subprocess.TimeoutExpired, TimeoutError):
            # Boat owns any created VM and handles TERM by returning its reservation.
            child.terminate()
            try:
                child.wait(RETURN_GRACE)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
            return 124


def refusal(work):
    """The reason a dispatcher or guest printed last for not starting the measurement."""
    lines = (work / "worker.log").read_text(errors="replace").splitlines()
    return lines[-1] if lines else "the worker printed no reason"


def relative(value):
    path = PurePosixPath(value)
    if not path.parts or path.is_absolute() or ".." in path.parts:
        raise ValueError(f"invalid bundle path {value!r}")
    return path


def copy_input(source, destination):
    if destination.exists() or destination.is_symlink():
        raise ValueError(f"duplicate kit destination {destination}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    if source.is_dir():
        shutil.copytree(source, destination)
    else:
        shutil.copy2(source, destination)


LAW_SOURCE = ("core/core", "core/std", "core/programs", "core/tools",
              "tools/lib", "tools/perf_board", "tools/perf-check-worker", "tools/toolchain-dist/hcfg.py")
SDK_CLIENT_TREES = ("crates/hirsel-sdk/client", "sdk/client")


def source_trees(paths, repository, sha, deadline):
    """Keep the SDK at the location used by the source being archived."""
    requested = set(paths).intersection(SDK_CLIENT_TREES)
    if len(requested) != 1:
        return paths
    sdk, = requested
    tracked = command(["git", "ls-tree", "--name-only", sha, "--", *SDK_CLIENT_TREES],
                      deadline, cwd=repository).stdout.splitlines()
    if sdk in tracked or len(tracked) != 1:
        return paths
    return [tracked[0] if path == sdk else path for path in paths]


def stage_law_source(request, repository, work, kit, deadline):
    archive = work / "law-source.tar"
    source = kit / "law-source"
    try:
        command(["git", "archive", "--output", archive, request["sha"], *LAW_SOURCE],
                deadline, cwd=repository)
        with tarfile.open(archive) as tracked:
            tracked.extractall(source, filter="data")
    finally:
        archive.unlink(missing_ok=True)


def prepare_kit(request, repository, work, deadline=None):
    kit = work / "kit"
    kit.mkdir()
    staged = {}
    entries = request["kit"]
    if request.get("pool") == "boat-law":
        stage_law_source(request, repository, work, kit, deadline)
        entries = [{"target": "//:hirsel-toolchain", "destination": "toolchain"}]
    for entry in entries:
        destination = relative(entry["destination"])
        if "target" in entry:
            target = entry["target"]
            output = request["artifacts"][target]
            source = Path(output["shipping"]["path"] if entry.get("shipping") else output["path"])
            if "path" in entry:
                source /= relative(entry["path"])
            staged.setdefault(target, []).append(str(destination))
        elif "tree" in entry:
            archive = work / "source.tar"
            try:
                paths = source_trees(entry["tree"], repository, request["sha"], deadline)
                command(["git", "archive", "--output", archive, request["sha"], *paths],
                        deadline, cwd=repository)
                with tarfile.open(archive) as tracked:
                    tracked.extractall(kit / destination, filter="data")
            finally:
                archive.unlink(missing_ok=True)
            continue
        else:
            source = repository / relative(entry["source"])
            if not source.resolve().is_relative_to(repository.resolve()):
                raise ValueError("kit source leaves the repository")
        copy_input(source, kit / destination)
    evidence = "perf-evidence"
    artifacts = {}
    for target, paths in staged.items():
        files = {}
        for path in paths:
            root = kit / path
            inputs = (root,) if root.is_file() else sorted(root.rglob("*"))
            files.update((str(file.relative_to(kit)), artifact_digest(file)) for file in inputs if file.is_file())
        output = request["artifacts"][target]
        artifacts[target] = {"sha256": output["sha256"], "paths": paths, "files": files, "checkout": output["checkout"]}
    guest = request | {"artifacts": artifacts, "evidence_output": evidence,
                       "evidence_dir": f"dispatch/{request['id']}/returned/{evidence}"}
    if request.get("pool") == "boat-law":
        guest.update(command=["law-source/tools/perf-check-worker"])
    write_json(kit / "perf-request.json", guest)
    if request.get("pool") == "boat-law" and request.get("law_subjects"):
        members_map = request.get("law_subject_members", {})
        for index, subject in enumerate(request["law_subjects"], 1):
            slug = _law_slug(subject)
            subject_request = guest | {
                "subject": subject,
                "expected_subjects": list(members_map.get(subject, [subject])),
                "evidence_output": f"{evidence}/{slug}",
                "evidence_dir": f"dispatch/{request['id']}/returned/{evidence}/{slug}",
            }
            write_json(kit / f"perf-request-{index}.json", subject_request)
    shutil.copy2(TOOLS / "perf_board_transport.py", kit / "perf-board-emit")
    shutil.copy2(TOOLS / "perf_board_guest.py", kit / "perf_board_guest.py")
    shutil.copy2(TOOLS / "perf_core_lease.py", kit / "perf_core_lease.py")
    shutil.copy2(TOOLS.parent / "core/tools/bench_cpus.py", kit / "bench_cpus.py")
    return kit


def reproduce_events(work, receiver, attempt):
    for path in sorted((work / "returned" / EVENTS).glob("*.json")):
        submit(receiver, path.read_bytes(), attempt)


def _law_slug(subject):
    return re.sub(r"[^A-Za-z0-9_.-]+", "-", subject).strip("-") or "subject"


def law_manifest_entries(request, kit, returned, *, evidence="perf-evidence"):
    """Build boat-dispatch --manifest entries for a packed boat-law shard batch."""
    seconds_map = request.get("law_subject_seconds", {})
    entries = []
    for index, subject in enumerate(request["law_subjects"], 1):
        slug = _law_slug(subject)
        lane = f"law-{slug}-{request['id'][:8]}"[:120]
        entries.append({
            "lane": lane,
            "bundle": str(kit),
            "command": (
                f"mkdir -p {EVENTS} {evidence}/{slug} && export HIRSEL_PERF_EMIT=./perf-board-emit && "
                f"exec python3 perf_board_guest.py perf-request-{index}.json"
            ),
            "seconds": int(seconds_map.get(subject, 120)),
            "fetch": [f"{EVENTS}:{returned}", f"{evidence}/{slug}:{returned}/{evidence}"],
            "controller": str(TOOLS / "perf_board_transport.py"),
        })
    return entries


def measure_boat(request, repository, work, deadline, receiver):
    started = time.monotonic()
    law = request["pool"] == "boat-law"
    kit = prepare_kit(request, repository, work, deadline)
    evidence, returned = "perf-evidence", work / "returned"
    prepared = time.monotonic()
    logs = work / "boat"
    archives = work / "archives"
    if law and request.get("law_subjects"):
        manifest_path = work / "laws-manifest.json"
        write_json(manifest_path, law_manifest_entries(request, kit, returned, evidence=evidence))
        batch_seconds = int(request.get("batch_seconds", 1800))
        ttl = max(int(request["seconds"]), batch_seconds) + BOAT_TRANSFER_SECONDS + 2 * RETURN_GRACE
        argv = [TOOLS / "boat-dispatch", "--job-class", "law", "--defer-if-full",
                "--manifest", str(manifest_path), "--batch-seconds", str(batch_seconds),
                "--ttl", str(ttl), "--log-dir", str(logs), "--bundle-cache", str(archives)]
    else:
        remote = (f"mkdir -p {EVENTS} {evidence} && export HIRSEL_PERF_EMIT=./perf-board-emit && "
                  "exec python3 perf_board_guest.py perf-request.json")
        admission = (["--job-class", "law", "--defer-if-full"] if law else
                     ["--job-class", "perf", "--perf-machine-type", request["reservation"].get("machine_type", "default")])
        lane = "law" if law else "perf"
        argv = [TOOLS / "boat-dispatch", *admission,
                "--ttl", str(request["seconds"] + BOAT_TRANSFER_SECONDS + 2 * RETURN_GRACE),
                "--log-dir", str(logs), "--bundle-cache", str(archives),
                "--fetch", f"{EVENTS}:{returned}", "--fetch", f"{evidence}:{returned}",
                "--controller", TOOLS / "perf_board_transport.py", f"{lane}-{request['id']}", kit, remote]
    env = os.environ | {"HIRSEL_PERF_SUBMIT": json.dumps(receiver), "HIRSEL_PERF_ATTEMPT": request["id"]}
    try:
        status = run_logged(argv, work, deadline, env=env)
    finally:
        shutil.rmtree(kit, ignore_errors=True)
        shutil.rmtree(archives, ignore_errors=True)
    try:
        reproduce_events(work, receiver, request["id"])
    except (ValueError, KeyError, OSError, subprocess.SubprocessError) as error:
        return "infrastructure", {"phase": "receive", "reason": str(error)}
    log = next(iter(logs.glob("boat-*")), logs)
    timings = log / "perf-timings.jsonl"
    data = {"phase": "measure", "status": status,
            "prepare_s": prepared - started, "boat_wall_s": time.monotonic() - prepared, "logs": str(log)}
    if timings.exists():
        data["boat"] = [json.loads(line) for line in timings.read_text().splitlines()]
        if data["boat"]:
            data["phase"] = data["boat"][-1]["phase"]
    if status in (os.EX_TEMPFAIL, os.EX_CANTCREAT):
        # EX_CANTCREAT is the dispatcher out of day starts: the scheduler places the fallback class.
        return "deferred-capacity", data | {"reason": refusal(work), "phase": "admit",
                                            "starts_exhausted": status == os.EX_CANTCREAT}
    calibration = returned / evidence / "calibration.json"
    # Boat SSH can report a nonzero guest exit as status 1. The guest's returned
    # calibration receipt identifies a CPU-class refusal independently of that status.
    if not law and status in (1, os.EX_UNAVAILABLE) and calibration.is_file():
        refused = json.loads(calibration.read_text())
        if refused.get("status") == "unavailable":
            return "unavailable", data | {"phase": "admit", "reason": refused["reason"],
                                          "cpu_class_mismatch": refused.get("cpu_class_mismatch", False)}
    return MEASURE_OUTCOMES.get(status, "infrastructure"), data


def kiln_unit(attempt):
    return f"hirsel-perf-measure-{attempt}.service"


def measure_kiln(request, repository, work, deadline, receiver):
    reservation = request["reservation"]
    host = request["pool"]
    if not kiln_route(host, reservation):
        raise ValueError("Kiln measurement requires an explicit host and v2 slice reservation")
    reserved = reservation["reserved_cpus"]
    if any(type(cpu) is not int or cpu < 0 for cpu in reserved) or not reserved:
        raise ValueError("Kiln measurement requires a nonempty reserved CPU set")
    mask = ",".join(map(str, reserved))
    remote = f".local/state/hirsel-perf-kiln/{request['id']}"
    ssh = ["ssh", *SSH_OPTIONS, host]
    prepared = time.monotonic()
    kit = prepare_kit(request, repository, work, deadline)
    archive = work / "kit.tar.gz"
    try:
        dispatcher = runpy.run_path(str(TOOLS / "boat-dispatch"))
        with gzip.open(archive, "wb", compresslevel=3) as bundle:
            dispatcher["archive"](dispatcher["Input"](kit, False), bundle)
        shipped = time.monotonic()
        unpack = f"umask 077 && mkdir -p {remote} && tar -xzf - -C {remote}"
        with archive.open("rb") as payload:
            if run_logged([*ssh, unpack], work, deadline, stdin=payload):
                return "infrastructure", {"phase": "ship", "reason": "Kiln kit upload failed"}
    finally:
        shutil.rmtree(kit, ignore_errors=True)
        archive.unlink(missing_ok=True)

    command_started = time.monotonic()
    unit = kiln_unit(request["id"])
    write_json(work / "kiln.pending", {"host": host, "unit": unit})
    options = ["sudo", "-n", "systemd-run", "--quiet", "--wait", "--pipe", "--collect",
               f"--unit={unit}", "--slice=hirsel_perf.slice", f"--property=AllowedCPUs={mask}",
               f"--property=CPUAffinity={mask}", "--property=MemoryMax=8G", "--property=MemorySwapMax=0",
               # tools/capped caps each measured command in a child cgroup on these CPUs.
               "--property=Delegate=yes", "--property=DelegateSubgroup=guest",
               "--property=AmbientCapabilities=CAP_PERFMON", "--property=NoNewPrivileges=yes",
               f"--property=RuntimeMaxSec={request['seconds'] + RETURN_GRACE}s",
               "--setenv=HIRSEL_PERF_EMIT=./perf-board-emit"]
    launch = (f'cd {remote} && mkdir -p {EVENTS} perf-evidence && '
              + shlex.join(options) + ' --uid="$(id -u)" --working-directory="$PWD" -- '
              'python3 perf_board_guest.py perf-request.json')
    env = os.environ | {"HIRSEL_PERF_SUBMIT": json.dumps(receiver), "HIRSEL_PERF_ATTEMPT": request["id"]}
    status = run_logged([TOOLS / "perf_board_transport.py", *ssh, launch], work, deadline, env=env)
    returned = time.monotonic()
    stated = refusal(work) if status in (os.EX_UNAVAILABLE, os.EX_TEMPFAIL) else None
    target = work / "returned"
    target.mkdir()
    copied = run_logged(["scp", *SSH_OPTIONS, "-r", f"{host}:{remote}/{EVENTS}",
                         f"{host}:{remote}/perf-evidence", target], work, deadline)
    if copied:
        return "infrastructure", {"phase": "return", "reason": "Kiln evidence fetch failed", "status": status}
    reproduce_events(work, receiver, request["id"])
    if status not in (124, 137, 255):
        run_logged([*ssh, f"rm -rf -- {remote}"], work, deadline)
    data = {"phase": "measure", "status": status, "prepare_s": shipped - prepared,
            "ship_s": command_started - shipped, "measure_s": returned - command_started,
            "return_s": time.monotonic() - returned, "host": host}
    if stated:
        data |= {"reason": stated, "phase": "admit"}
    return MEASURE_OUTCOMES.get(status, "infrastructure"), data


def work_attempt(request, repository, work, deadline, receiver):
    phase = request["phase"]
    if phase in ("build", "prepare", "canary-prebuild"):
        return build(request, repository, work, deadline)
    if phase != "measure":
        raise ValueError(f"unsupported dispatch phase: {phase}")
    if request["pool"] in BOAT_POOLS:
        if request["reservation"].get("physical"):
            return "unavailable", {"phase": "admit", "reason": "Boat does not attest distinct physical cores"}
        return measure_boat(request, repository, work, deadline, receiver)
    if "slice" in request["reservation"]:
        return measure_kiln(request, repository, work, deadline, receiver)
    before = time.monotonic()
    path = work / "request.json"
    argv = [*request["command"], path]
    request["state"] = str(work.parents[1])
    if request["suite"] == "build-diagnostics":
        request["build_event_log"] = request["artifacts"]["//:hirsel-cli-bin-hirsel"]["build_event_log"]
        # The controller is the observer of these remote action receipts. The
        # command log, rather than a measurement lease, identifies the actions.
        cpu_model = next(line.partition(":")[2].strip() for line in Path("/proc/cpuinfo").read_text().splitlines()
                         if line.startswith("model name"))
        observer = {"class": request["host"], "id": socket.gethostname(), "cpu_model": cpu_model,
                    "core_kind": "controller", "cpus": {"observer": sorted(os.sched_getaffinity(0))},
                    "kernel": os.uname().release}
        request["host"] = observer | {"environment": hashlib.sha256(json.dumps(observer, sort_keys=True).encode()).hexdigest()}
    write_json(path, request)
    if (request["suite"] != "build-diagnostics" and request["reservation"].get("cpus")
            and "subjects" not in request["ticket"]):
        write_json(path, request | {"evidence_output": str(work / "returned/perf-evidence"),
                                   "evidence_dir": f"dispatch/{request['id']}/returned/perf-evidence"})
        argv = [sys.executable, TOOLS / "perf_board_guest.py", path]
    checkout = repository
    if request["command"] == ["tools/perf-check-worker"]:
        # Controller checks share one scheduler lane. They must read the selected
        # sources even if the installed controller and origin/main have diverged.
        checkout = work.parents[1] / "check-checkout"
        select_checkout(checkout, repository, request["sha"], deadline)
        if request["suite"] in ("launcher-cgroup", "counter-multicore-s0"):
            command([sys.executable, checkout / "tools/buck2/prepare.py"], deadline, cwd=checkout)
    status = run_logged(argv, work, deadline,
                        cwd=checkout, env=os.environ | {"HIRSEL_PERF_SUBMIT": json.dumps(receiver)})
    detail = {
        "phase": "measure", "status": status, "measure_s": time.monotonic() - before}
    calibration = work / "returned/perf-evidence/calibration.json"
    if request["suite"] == "place-density" and status in (os.EX_UNAVAILABLE, os.EX_TEMPFAIL) and calibration.is_file():
        record = json.loads(calibration.read_text())
        if record.get("status") == "unavailable":
            detail.update(phase="admit", reason=record["reason"])
    return MEASURE_OUTCOMES.get(status, "infrastructure"), detail
