#!/usr/bin/env python3
"""Run a selected native canary probe and save its row receipts."""

import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1] if HERE.parent.name == "bench" else HERE / "main"
sys.path.insert(0, str(ROOT / "core/tools"))
from omap_bench import (
    OutputReader, PhaseTimeout, counter_command, kill_process_group, measure, remaining, timeout_fields, wait_process,
)
from scratch_xdg import scratch_xdg


class OracleMismatch(ValueError):
    def __init__(self, observed):
        super().__init__(f"unexpected oracle result: {observed!r}")
        self.observed = observed


def validate_oracle(row, observed):
    if observed != row["oracle"]:
        raise OracleMismatch(observed)
    return observed


def run(argv, raw, env, deadline_at, expired, *, cwd=None):
    raw.mkdir()
    argv = list(map(str, argv))
    (raw / "argv.json").write_text(json.dumps(argv) + "\n")
    remaining(deadline_at, expired)
    with (raw / "stdout").open("w") as stdout, (raw / "stderr").open("w") as stderr:
        process = subprocess.Popen(argv, stdout=stdout, stderr=stderr, env=env, cwd=cwd,
                                   start_new_session=True)
        try:
            code = wait_process(process, deadline_at, expired)
        except BaseException:
            kill_process_group(process)
            raise
    if code:
        raise RuntimeError(f"{argv[0]} exited {code}: {(raw / 'stderr').read_text()[-1000:]}")
    return (raw / "stdout").read_text()


def instructions(path, event):
    rows = [line.split(",") for line in path.read_text().splitlines() if line and not line.startswith("#")]
    if len(rows) != 1 or len(rows[0]) < 5:
        raise RuntimeError(f"expected one {event} counter in {path}")
    count, _, observed, running_ns, active, *_ = rows[0]
    if (observed != event or not count.isdecimal() or int(count) <= 0
            or not running_ns.isdecimal() or int(running_ns) <= 0 or float(active) != 100):
        raise RuntimeError(f"invalid instruction counter: {','.join(rows[0])}")
    return {"instructions": int(count), "counter_event": event,
            "counter_runtime_ns": int(running_ns), "counter_active_percent": float(active)}


def counted(argv, raw, env, deadline_at, expired, event, *, cwd=None):
    perf = raw / "perf.csv"
    output = run(["perf", "stat", "--no-big-num", "--no-scale", "-x,", "-e", event,
                  "-o", perf, "--", *argv], raw, env, deadline_at, expired, cwd=cwd)
    return output, instructions(perf, event)


def vector(row, bundle, raw, env, deadline_at, expired, event):
    argv = [bundle / "vector-bench", *row["argv"]]
    env = env | {"HIRSEL_ISA_CAP": str(row["isa_cap"])}
    verified = run([*argv[:-1], "verify"], raw / "verify", env, deadline_at, expired)
    words = []
    for line in verified.splitlines():
        pair = re.fullmatch(r"(\d+) (\d+)", line)
        if pair is None or pair[1] != pair[2]:
            raise OracleMismatch({"word_pair": line})
        words.append(int(pair[1]))
    # The fixture uses exact sums of integer products scaled by 2**-12.
    digest = hashlib.sha256(b"".join(struct.pack("<I", word) for word in words)).hexdigest()
    output, counts = counted(argv, raw / "simd", env, deadline_at, expired, event)
    match = re.fullmatch(r"(\d+) (\d+)\n", output)
    if match is None or int(match[1]) == 0:
        raise OracleMismatch({"output": output})
    observed = validate_oracle(row, {"words": len(words), "words_le_sha256": digest,
                                     "checksum": int(match[2])})
    return counts | {"completed_operations": int(row["argv"][2]), "batch_ns": int(match[1]),
                     "observed_oracle": observed}


def gated(row, bundle, raw, env, deadline_at, expired, event):
    argv = [bundle / row["image"], *row["argv"]]
    with tempfile.TemporaryDirectory(prefix="hirsel-canary-gate-", dir=env.get("HIRSEL_CANARY_TMPFS", "/dev/shm")) as work:
        sample = measure(argv, raw, env, "phase", row["oracle"]["done"], host_directory=Path(work),
                         events=event, unshielded=True, deadline_s=remaining(deadline_at, expired),
                         phase=row["id"], canary=True)
    if sample.get("refusal") == "timeout":
        raise expired()
    observed = {"done": sample["done_result"]}
    if sample["done_result"] is not None and observed["done"] != row["oracle"]["done"]:
        raise OracleMismatch(observed)
    if not sample["complete"]:
        raise RuntimeError(sample["censored"] or "gated counter or DONE oracle refused")
    counted_work = row["operations"]
    result = {}
    if row["probe"] == "doc":
        lines = (raw / "phase/stdout").read_text().splitlines()
        match = re.fullmatch(r"canonical_bytes (\d+)\nchecksum (\d+)", "\n".join(lines[2:]))
        if match is None:
            raise OracleMismatch({"output": lines})
        observed.update(bytes=int(match[1]), checksum=int(match[2]))
        result["mib_per_second"] = observed["bytes"] * counted_work * 1e9 / (sample["wall_ns"] * 2**20)
    return result | instructions(raw / "phase/perf.csv", event) | {
        "completed_operations": counted_work, "phase_ns": sample["wall_ns"],
        "observed_oracle": validate_oracle(row, observed),
    }


def structures(row, bundle, raw, env, deadline_at, expired, event):
    """bench/structures at 100k: counters only between the gate byte after each READY and the one after
    its DONE, so setup, population and verify stay out. The RESULT line (ops, checksum, verify) is the oracle."""
    with tempfile.TemporaryDirectory(prefix="hirsel-canary-structures-",
                                     dir=env.get("HIRSEL_CANARY_TMPFS", "/dev/shm")) as scratch:
        work = Path(scratch)
        fifos = [work / name for name in ("gate", "control", "ack")]
        for path in fifos:
            os.mkfifo(path)
        gate = os.open(fifos[0], os.O_RDWR)
        controls = [os.open(path, os.O_RDWR | os.O_NONBLOCK) for path in fifos[1:]]
        perf = raw / "perf.csv"
        # The image grants its launch directory, where the gate FIFO lives.
        argv = list(map(str, ["perf", "stat", "--no-big-num", "--no-scale", "-x,", "-e", event, "-D", "-1",
                              f"--control=fifo:{fifos[1]},{fifos[2]}", "-o", perf, "--",
                              bundle / "structures-bench", *row["argv"]]))
        (raw / "argv.json").write_text(json.dumps(argv) + "\n")
        lines, regions = [], 0
        with (raw / "stderr").open("w") as stderr:
            process = subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=stderr, env=env, cwd=work,
                                       start_new_session=True)
            reader = OutputReader(process.stdout)
            try:
                while line := reader.readline(deadline_at, expired):
                    lines.append(line)
                    if line == "READY\n":
                        counter_command(controls, "enable", deadline_at, expired)
                        os.write(gate, b"s")
                    elif line.startswith("DONE "):
                        counter_command(controls, "disable", deadline_at, expired)
                        regions += 1
                        os.write(gate, b"f")
                code = wait_process(process, deadline_at, expired)
            except BaseException:
                kill_process_group(process)
                raise
            finally:
                os.close(gate)
                for fd in controls:
                    os.close(fd)
    (raw / "stdout").write_text("".join(lines))
    if code:
        raise RuntimeError(f"structures-bench exited {code}: {(raw / 'stderr').read_text()[-1000:]}")
    results = [line.split()[1:] for line in lines if line.startswith("RESULT ")]
    if len(results) != 1 or not all(value.isdecimal() for value in results[0][:3]):
        raise OracleMismatch({"regions": regions, "result": results})
    sys.path.insert(0, str(ROOT / "bench/structures"))
    import structures_bench
    try:
        structures_bench.require_regions(*row["argv"][:2], [regions])
    except ValueError:
        raise OracleMismatch({"regions": regions, "result": results})
    ops, checksum, verify = map(int, results[0][:3])
    observed = validate_oracle(row, {"ops": ops, "checksum": checksum, "verify": verify})
    return instructions(perf, event) | {"completed_operations": row["operations"], "regions": regions,
                                        "observed_oracle": observed}


def board_runtime(row, bundle, raw, env, deadline_at, expired, event):
    sys.path.insert(0, str(ROOT / "bench/awfy"))
    import awfy_measure
    import screen

    suite = row["probe"]
    inputs = bundle / suite
    if suite == "awfy":
        matched = list(awfy_measure.runtime_cases(suite, inputs, inputs))
        cases = dict(matched)
        if len(matched) != 14 or set(cases) != set(awfy_measure.EXPECTED["AWFY original"]):
            raise RuntimeError("the AWFY canary requires all 14 original workloads")
    else:
        cases = dict(awfy_measure.arena_rows(inputs, inputs / "run.js"))
    argv, marker = cases[row["workload"]]["hirsel"]
    screen.linked_image(argv[0])
    output, counts = counted(argv, raw / "run", env, deadline_at, expired, event, cwd=inputs)
    if not awfy_measure.matches_runtime_marker(output.encode(), marker, exact_output=suite == "arena"):
        raise OracleMismatch({"output": output})
    if suite == "awfy":
        observed = {"marker": output.strip()}
    else:
        match = re.fullmatch(r".+ checksum=(\d+) expected=\d+ status=(\S+)\n", output)
        if match is None:
            raise OracleMismatch({"output": output})
        observed = {"checksum": int(match[1]), "status": match[2]}
    return counts | {"completed_operations": row["operations"],
                     "observed_oracle": validate_oracle(row, observed)}


def awfy(row, bundle, raw, env, deadline_at, expired, event):
    if row["workload"] != "original-14":
        return board_runtime(row, bundle, raw, env, deadline_at, expired, event)
    sys.path.insert(0, str(ROOT / "bench/awfy"))
    from awfy_measure import EXPECTED
    from build import sha256
    from elf_census import STRIP_FLAGS, strip_image
    from screen import linked_image

    verified = []
    for name in EXPECTED["AWFY original"]:
        receipt = raw.parent / name / "row.json"
        if not receipt.is_file() or json.loads(receipt.read_text())["complete"] is not True:
            raise RuntimeError(f"the AWFY size oracle is missing a verified {name} invocation")
        verified.append(name)
    image = bundle / "awfy/hirsel-harness"
    linked_image(image)
    tool = run(["strip", "--version"], raw / "strip-tool", env, deadline_at, expired)
    stripped = raw / "hirsel-harness.stripped"
    try:
        strip_image(image, stripped, timeout=remaining(deadline_at, expired))
    except subprocess.TimeoutExpired:
        raise expired()
    return {"bytes": stripped.stat().st_size, "strip_version": tool.splitlines()[0],
            "strip_flags": list(STRIP_FLAGS), "image_sha256": sha256(image),
            "stripped_sha256": sha256(stripped), "completed_operations": len(verified),
            "observed_oracle": validate_oracle(row, verified)}


def langarena_compile(row, bundle, raw, env, deadline_at, expired, event):
    sys.path.insert(0, str(ROOT / "bench/awfy"))
    import awfy_measure
    import perf_compile
    import build
    from comparison import SPECTRALNORM, SPECTRALNORM_CHECKSUM, spectralnorm_marker

    mode = row["mode"]
    work = Path(env.get("HIRSEL_CANARY_COMPILE_WORK", raw.parent / "work"))
    proof = work / "cold-verified.json"
    products = bundle / "native-tools"
    if mode == "cold":
        work.mkdir()
        runtime, = products.glob("runtime/x86_64-unknown-linux-gnu/*/libhirsel_core_rt.a")
        artifacts = {"compiler": products / "hirsel", "runtime": runtime}
        perf_compile.prepare_hirsel_compile(work, artifacts, env, packages=products / "core-packages")
    else:
        if not proof.is_file() or json.loads(proof.read_text()) != {"checksum": SPECTRALNORM_CHECKSUM}:
            raise RuntimeError("LangArena edit requires its verified cold-build cache")
        perf_compile.edit_arena_hirsel(work / "clbg.hirsel")

    env = build.capped_env(work)
    expected = SPECTRALNORM_CHECKSUM + (mode == "edit")
    fixture, = (entry for entry in json.loads((bundle / "arena/run.js").read_text())
                if entry["name"] == SPECTRALNORM)
    fixture.update(iterations=1, warmup_iterations=0, checksum=expected)
    config = work / "fixture.json"
    config.write_text(json.dumps([fixture]) + "\n")
    _, _, argv, _, image, _ = perf_compile.compile_commands(work, clang=bundle / "clang/bin/clang")
    if event is None:
        output = run(argv, raw / "build", env, deadline_at, expired, cwd=work)
        counts = {}
    else:
        output, counts = counted(argv, raw / "build", env, deadline_at, expired, event, cwd=work)
    report = json.loads(output)
    perf_compile.accepted(raw / "build/stdout")
    manifest = json.loads((work / "inputs.json").read_text())
    evidence = build.hirsel_build_evidence(raw / "build/stdout", False, manifest, image, work)
    rechecked = report["rechecked"]
    if not evidence["rebuilt"] or evidence["release_std_lowered"] != 0 or type(rechecked) is not int or rechecked <= 0:
        raise RuntimeError(f"LangArena {mode} did not recheck, compile and link with installed std: {evidence}")
    verified = run([image, config.name, SPECTRALNORM], raw / "verify", env,
                   deadline_at, expired, cwd=work)
    if not awfy_measure.matches_output({"returncode": 0, "stdout": verified}, spectralnorm_marker("hirsel", expected)):
        raise OracleMismatch({"output": verified})
    match = re.fullmatch(r".+ checksum=(\d+) expected=\d+ status=OK\n", verified)
    if match is None:
        raise OracleMismatch({"output": verified})
    observed = validate_oracle(row, {"checksum": int(match[1])})
    if mode == "cold":
        proof.write_text(json.dumps(observed) + "\n")
    return counts | {"completed_operations": 1, "rechecked": rechecked,
                     "native_compiled": evidence["compiled_parts"], "std_lowered": 0,
                     "observed_oracle": observed}


def places(row, bundle, raw, env, deadline_at, expired, _event):
    output = raw / "place.json"
    mode = row["mode"]
    # The launcher uses a pathname socket. Keep its Store and socket paths
    # short even when the controller's durable run directory is deeply nested.
    with (tempfile.TemporaryDirectory(prefix="hirsel-place-", dir="/var/tmp") as scratch,
          tempfile.TemporaryDirectory(prefix="cache-", dir=raw) as cache):
        tmp = Path(scratch)
        place_env = dict(env, TMPDIR=scratch, XDG_DATA_HOME=str(tmp / "data"),
                         **scratch_xdg(cache, tmp / "state"))
        run([sys.executable, ROOT / "bench/place-density/run.py", "--canary", mode,
             "--prepared", bundle / "place-recipe", "--hirsel", bundle / "place-toolchain/hirsel", output],
            raw / "run", place_env, deadline_at, expired)
    result = json.loads(output.read_text())
    observed = validate_oracle(row, {key: result.get(key) for key in row["oracle"]})
    return result | {"completed_operations": row["operations"], "observed_oracle": observed}


def packed_sdk(row, bundle, raw, env, deadline_at, expired, event):
    consumer = raw / "consumer"
    shutil.copytree(bundle / "packed-sdk", consumer)
    env = {key: value for key, value in env.items() if key not in ("NODE_OPTIONS", "NODE_PATH")}
    node = bundle / "node"
    expected = row["oracle"]
    version = run([node, "--version"], raw / "node-version", env, deadline_at, expired).strip()
    if version != expected["node"]:
        raise RuntimeError(f"unexpected pinned Node version: {version}")
    perf = raw / "perf.csv"
    controls = [raw / "control", raw / "ack"]
    for path in controls:
        os.mkfifo(path)
    argv = [node, "--permission", f"--allow-fs-read={consumer}", f"--allow-fs-write={consumer}",
            "consumer.ts", "--canary-batch"]
    command = ["perf", "stat", "--no-big-num", "--no-scale", "-x,", "-e", event, "-D", "-1",
               "--control=fifo:" + ",".join(map(str, controls)), "-o", perf, "--", *argv]
    (raw / "argv.json").write_text(json.dumps(list(map(str, command))) + "\n")
    fds = []
    try:
        for path in controls:
            fds.append(os.open(path, os.O_RDWR | os.O_NONBLOCK))
        with (raw / "stderr").open("w") as stderr, (raw / "stdout").open("w", buffering=1) as stdout:
            remaining(deadline_at, expired)
            process = subprocess.Popen(list(map(str, command)), stdin=subprocess.PIPE,
                                       stdout=subprocess.PIPE, stderr=stderr, env=env,
                                       cwd=consumer, start_new_session=True)
            output = OutputReader(process.stdout)
            try:
                for marker, control, reply in (("READY\n", "enable", b"start\n"),
                                               ("SETTLED\n", "disable", b"verify\n")):
                    line = output.readline(deadline_at, expired)
                    stdout.write(line)
                    if line != marker:
                        raise RuntimeError(f"packed SDK emitted {line!r}, expected {marker!r}")
                    counter_command(fds, control, deadline_at, expired)
                    process.stdin.write(reply)
                    process.stdin.flush()
                process.stdin.close()
                rest = output.read_rest(deadline_at, expired)
                stdout.write(rest)
                if wait_process(process, deadline_at, expired):
                    raise RuntimeError("packed SDK cohort exited unsuccessfully")
            except BaseException:
                kill_process_group(process)
                raise
    finally:
        for fd in fds:
            os.close(fd)
        for path in controls:
            path.unlink(missing_ok=True)
        shutil.rmtree(consumer)
    result = json.loads(rest)
    observed = validate_oracle(row, {key: result.get(key) for key in expected} | {"node": version})
    counts = instructions(perf, event)
    return counts | {"completed_operations": result["acks"], "phase_ns": int(result["wallNs"]),
                     "instructions_per_call": counts["instructions"] / result["acks"],
                     "observed_oracle": observed}


def runner(row, bundle, raw, env, deadline_at, expired, event):
    output = run([sys.executable, ROOT / "bench/store-transfer/producer.py",
                  "--canary", row["mode"], "--prepared", bundle / "runner-inputs", "--out", raw / "cohort",
                  "--node", bundle / "node", "--calls", "128", "--inflight", "1", "--event", event,
                  "--deadline-s", str(remaining(deadline_at, expired))],
                 raw / "run", env, deadline_at, expired)
    result = json.loads(output)
    validate_oracle(row, result["observed_oracle"])
    if result["completed_operations"] != row["work"]:
        raise OracleMismatch({"completed_operations": result["completed_operations"]})
    if row["mode"] == "instructions":
        result["instructions_per_call"] = result["instructions"] / result["completed_operations"]
    return result


def journal(row, bundle, raw, env, deadline_at, expired, event):
    from store_disk_bench import journal_result

    phase = row["phase"]
    with tempfile.TemporaryDirectory(prefix="hirsel-journal-canary-",
                                     dir=env.get("HIRSEL_CANARY_JOURNAL_DIR", raw.parent)) as directory:
        work = Path(directory)
        mount = run(["findmnt", "-n", "-T", work, "-o", "FSTYPE,SOURCE,TARGET"], raw / "mount",
                    env, deadline_at, expired).strip()
        if mount.split()[0] == "tmpfs":
            raise RuntimeError("journal canary requires the durable benchmark filesystem")
        sample = measure([bundle / "store-journal", phase, "0"], raw, env,
                         "phase", row["oracle"].get("done"), host_directory=work, events=event,
                         unshielded=True, deadline_s=remaining(deadline_at, expired),
                         phase=phase, canary=True)
        journal_result(sample, phase, (raw / "phase/stdout").read_text())
    if sample.get("refusal") == "timeout":
        raise expired()
    if not sample["complete"]:
        if sample["done_result"] is not None and "completed_operations" not in sample:
            raise OracleMismatch({"done": sample["done_result"], "validation": sample["censored"]})
        raise RuntimeError(sample["censored"] or f"{phase} journal counter refused")
    counts = instructions(raw / "phase/perf.csv", event)
    completed = sample["completed_operations"]
    return counts | {"completed_operations": completed, "phase_ns": sample["wall_ns"], "mount": mount,
                     "instructions_per_commit": counts["instructions"] / completed,
                     "commits_per_second": completed * 1e9 / sample["wall_ns"],
                     "validation": {key: sample[key] for key in ("done_result", "commits", "version")},
                     "observed_oracle": validate_oracle(row, {"done": sample["done_result"]}
                                                        if phase == "R4" else
                                                        {"recovered_commits_match_done": True})}


def observed_at():
    return datetime.now(timezone.utc).isoformat(timespec="microseconds").replace("+00:00", "Z")


def dev_latency(rows, bundle, out, env, cpu, *, group_end=None, emit=None):
    raw = out / "dev"
    raw.mkdir()
    receipts = {row["harness_phase"]: row | {"cpu": cpu, "raw": str(raw), "instructions": None,
                                      "complete": False} for row in rows}
    phase = rows[0]["harness_phase"]
    started = time.monotonic()
    group_end = min(group_end or float("inf"), started + sum(row["deadline_s"] for row in rows))
    end = started + rows[0]["deadline_s"]

    def expired():
        return PhaseTimeout(phase, min(end, group_end) - started, started)

    with tempfile.TemporaryDirectory(prefix="hirsel-dev-canary-", dir="/var/tmp") as scratch:
        argv = [bundle / "dev-tools/edit-latency", "--two-saves", bundle / "native-tools/hirsel",
                bundle / "dev-tools/runtime.a", "1", scratch]
        (raw / "argv.json").write_text(json.dumps(list(map(str, argv))) + "\n")
        local_env = env | {"HIRSEL_CANARY_RUSAGE_LIBRARY": str(bundle / "wait-rss.so"), "TMPDIR": scratch}
        with (raw / "stdout").open("w", buffering=1) as log, (raw / "stderr").open("w") as errors:
            process = subprocess.Popen(list(map(str, argv)), stdout=subprocess.PIPE, stderr=errors,
                                       cwd=ROOT, env=local_env, start_new_session=True)
            output = OutputReader(process.stdout)

            def record():
                text = output.readline(min(end, group_end), expired)
                log.write(text)
                if not text:
                    raise RuntimeError("dev supervisor ended before its phase receipt")
                return json.loads(text)

            try:
                for index, row in enumerate(rows):
                    phase = row["harness_phase"]
                    started = time.monotonic()
                    end = min(started + row["deadline_s"], group_end)
                    if record() != {"phase": phase, "status": "begin"}:
                        raise RuntimeError(f"dev did not begin {phase}")
                    started_at = observed_at()
                    sample = record()
                    measured_at = observed_at()
                    terminal = sample["details"]["receipt"]
                    if sample["path"] != phase:
                        raise OracleMismatch({"phase": sample["path"], "state": terminal["state"]})
                    observed = validate_oracle(row, terminal["state"])
                    receipts[phase].update(complete=True, phase_ns=sample["ns"], completed_operations=1,
                                           started_at=started_at, measured_at=measured_at,
                                           observed_oracle=observed, validation=terminal,
                                           work=sample["details"]["work"],
                                           **sample["details"]["resources"],
                                           elapsed_ns=int((time.monotonic() - started) * 1e9))
                    if emit and index + 1 < len(rows):
                        emit(receipts[phase])
                if output.read_rest(min(end, group_end), expired) or wait_process(process, min(end, group_end), expired):
                    raise RuntimeError("dev supervisor did not finish cleanly")
            except (PhaseTimeout, OSError, RuntimeError, ValueError, KeyError) as error:
                kill_process_group(process)
                failed = receipts[phase]
                failed.update(complete=False, censored=str(error))
                if isinstance(error, PhaseTimeout):
                    failed.update(timeout_fields(error))
                if isinstance(error, OracleMismatch):
                    failed["oracle_mismatch"] = error.observed
                for dependent in receipts.values():
                    if not dependent["complete"] and dependent is not failed:
                        dependent["censored"] = f"dev {phase} did not finish"
    for receipt in receipts.values():
        path = out / receipt["id"] / "row.json"
        path.parent.mkdir(exist_ok=True)
        path.write_text(json.dumps(receipt, indent=2) + "\n")
        if emit and (receipt["harness_phase"] == rows[-1]["harness_phase"] or not receipt["complete"]):
            emit(receipt)
    return int(not all(receipt["complete"] for receipt in receipts.values()))


PROBES = {"arena": board_runtime, "awfy": awfy, "compile": langarena_compile,
          "doc": gated, "journal": journal, "omap": gated, "places": places, "runner": runner,
          "sdk": packed_sdk, "structures": structures, "vector": vector}


def measurement_scope(cpu, event):
    os.sched_setaffinity(0, {cpu})
    if os.sched_getaffinity(0) != {cpu}:
        raise RuntimeError(f"could not pin canary to CPU {cpu}")
    if event == "cpu_core/instructions/u":
        from bench_cpus import cpu_list

        cpus = Path("/sys/bus/event_source/devices/cpu_core/cpus").read_text().strip()
        if cpu not in cpu_list(cpus):
            raise RuntimeError(f"CPU {cpu} is outside cpu_core PMU mask {cpus}")
    parent = next(line[3:] for line in Path("/proc/self/cgroup").read_text().splitlines()
                  if line.startswith("0::"))
    root = Path("/sys/fs/cgroup")
    scope = root / parent.lstrip("/")
    for group in (scope, *scope.parents):
        if group == root:
            break
        try:
            maximum = (group / "memory.max").read_text().strip()
            swap = (group / "memory.swap.max").read_text().strip()
        except FileNotFoundError:
            continue
        if maximum.isdecimal() and 0 < int(maximum) <= 2 << 30 and swap == "0":
            return
    raise RuntimeError("canary requires a dedicated cgroup with a 2 GiB memory limit and zero swap")


def measure_rows(rows, bundle, out, env, cpu, event, *, group_end=None, emit=None):
    out.mkdir(parents=True, exist_ok=True)
    if rows[0]["probe"] == "dev":
        return dev_latency(rows, bundle, out, env, cpu, group_end=group_end, emit=emit)
    incomplete = False
    own_end = time.monotonic() + max(row.get("group_deadline_s", row["deadline_s"]) for row in rows)
    group_deadline = min(group_end or float("inf"), own_end)
    for row in rows:
        raw = out / row["id"]
        raw.mkdir(parents=True)
        start = time.monotonic()
        seconds = min(row["deadline_s"], max(group_deadline - start, 0))

        def expired():
            return PhaseTimeout(row["id"], seconds, start)

        receipt = row | {"cpu": cpu, "raw": str(raw), "instructions": None, "complete": False}
        try:
            receipt["started_at"] = observed_at()
            receipt.update(PROBES[row["probe"]](row, bundle, raw, env, start + seconds, expired, event),
                           complete=True, measured_at=observed_at())
        except PhaseTimeout as error:
            receipt.update(timeout_fields(error))
        except OracleMismatch as error:
            receipt.update(oracle_mismatch=error.observed, censored=str(error))
        except (OSError, RuntimeError, ValueError, KeyError, TypeError, struct.error) as error:
            receipt["censored"] = str(error)
        receipt["elapsed_ns"] = int((time.monotonic() - start) * 1e9)
        (raw / "row.json").write_text(json.dumps(receipt, indent=2) + "\n")
        if emit:
            emit(receipt)
        incomplete |= not receipt["complete"]
    return int(incomplete)


def qualification():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--probe", choices=[*PROBES, "dev"], required=True)
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--event", choices=["instructions:u", "cpu_core/instructions/u"],
                        default="cpu_core/instructions/u")
    args = parser.parse_args()
    measurement_scope(args.cpu, args.event)
    manifest = json.loads((args.bundle / "rows.json").read_text())
    rows = [row for row in manifest["rows"] if row["probe"] == args.probe]
    if not rows or len({row["id"] for row in rows}) != len(rows):
        parser.error(f"--probe {args.probe} requires unique rows in the bundle")
    return measure_rows(rows, args.bundle.resolve(), args.out.resolve(), probe_env(), args.cpu, args.event)


def probe_env():
    return os.environ | {"LC_ALL": "C", "HIRSEL_JOBS": "1", "HIRSEL_MEMORY_LIMIT": "2G"}


def file_digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def stage(bundle):
    plan = bundle / "rows.json"
    images = {}
    for pattern in ("*-bench", "store-*", "awfy/hirsel-harness", "arena/*-64", "arena/*-256",
                    "native-tools/hirsel", "dev-tools/edit-latency", "place-toolchain/hirsel",
                    "runner-inputs/store-transfer-place", "node", "wait-rss.so"):
        for path in bundle.glob(pattern):
            if not path.is_file():
                continue
            with path.open("rb") as file:
                if file.read(4) != b"\x7fELF":
                    raise ValueError(f"{path} is not a staged ELF image")
            images[str(path.relative_to(bundle))] = {"sha256": file_digest(path), "bytes": path.stat().st_size}
    if not images:
        raise ValueError("the materialized bundle contains no native images")
    inputs = {"rows.json": file_digest(plan)}
    for name in ("awfy/rebench.conf", "awfy/benchmarks/JavaScript/json.js", "arena/run.js",
                 "packed-sdk/payload.bin", "place-recipe/recipe"):
        path = bundle / name
        if path.is_file():
            inputs[name] = file_digest(path)
    env = probe_env()
    tools = {name: subprocess.check_output([name, "--version"], text=True, env=env).splitlines()[0]
             for name in ("perf", "strip")}
    if (node := bundle / "node").is_file():
        version = subprocess.check_output([node, "--version"], text=True, env=env).strip()
        if version != "v22.21.1":
            raise ValueError(f"unexpected staged Node version: {version}")
    tools["node"] = "v22.21.1"
    mounts = {path: subprocess.check_output(["findmnt", "-n", "-T", path, "-o", "FSTYPE,SOURCE,TARGET"],
                                           text=True, env=env).strip()
              for path in ("/dev/shm", "/var/tmp")}
    print(json.dumps({"inputs": inputs, "images": images, "tools": tools, "mounts": mounts}))


def row_metric(metric, receipt):
    rule = metric["rule"]
    if rule.startswith("instructions-"):
        return {"event": receipt["counter_event"], "value": receipt["instructions"],
                "active_percent": receipt["counter_active_percent"],
                "runtime_ns": receipt["counter_runtime_ns"]}
    value = receipt
    for field in metric["field"].split("."):
        value = value[field]
    if rule == "throughput":
        return round(value * receipt["completed_operations"] * 1000)
    return round(value)


def wire_result(receipt):
    raw = Path(receipt["raw"])
    phase_command = raw / "phase/argv.json"
    command = phase_command if phase_command.is_file() else next(iter(sorted(raw.rglob("argv.json"))), None)
    response = {"event": "result", "row": receipt["id"], "state": "ok",
                "argv": json.loads(command.read_text()) if command else [receipt["selector"]],
                "elapsed_s": receipt.get("elapsed_ns", 0) / 1e9,
                "evidence": str(raw)}
    if "oracle_mismatch" in receipt:
        # The controller compares the observed value and excludes the counter.
        return response | {"observed": receipt["oracle_mismatch"], "work": None, "metrics": {}}
    if not receipt["complete"]:
        timeout = receipt.get("refusal") == "timeout"
        reason = receipt.get("censored", "probe did not complete")
        state = "timeout" if timeout else "pmu-invalid" if "counter" in reason else "probe-failure"
        return response | {"state": state, "reason": reason, "observed": None, "work": None, "metrics": {}}
    return response | {"observed": receipt["observed_oracle"], "work": receipt["completed_operations"],
                       **{key: receipt[key] for key in ("started_at", "measured_at") if key in receipt},
                       "checksums": receipt.get("validation"),
                       "metrics": {m["name"]: row_metric(m, receipt) for m in receipt["metrics"]}}


RUNGS = (256, 2048, 8192)
SCALING_ORACLE = {"separate_commits": True, "ordered_accounts": True, "recovered_head": True}


def store_ladder(row, bundle, out, env, deadline_at, emit):
    from store_disk_bench import sized_rung

    operation = row["operation"]
    raw = out / row["id"]
    raw.mkdir(parents=True)
    store_root = Path(env["HIRSEL_CANARY_TMPFS"]) / "store-ladder"
    store_root.mkdir(exist_ok=True)
    started = time.monotonic()
    checks = {}
    events = {}
    missing = {}
    response = {"event": "result", "row": row["id"], "state": "ok",
                "argv": [str(bundle / "store-journal"), f"sized-{operation}", "N"],
                "observed": SCALING_ORACLE}
    for n in RUNGS:
        directory = store_root / str(n)
        live = directory / "insert-verified.json"
        if operation != "insert" and not live.is_file():
            missing[n] = "populated Store rung unavailable after insert"
            continue
        current = time.monotonic()
        if current >= deadline_at:
            missing[n] = "group deadline reached"
            break
        sample = sized_rung(bundle / "store-journal", store_root, raw,
                            env, operation, n,
                            deadline_at - current, env["HIRSEL_CANARY_EVENT"])
        key = str(n)
        (raw / f"{n}.json").write_text(json.dumps(sample, indent=2) + "\n")
        if not sample["complete"]:
            missing[n] = sample["censored"] or "Store rung incomplete"
            if operation == "insert" or sample.get("refusal") == "timeout":
                break
            continue
        if operation == "insert":
            live.write_text(json.dumps({"head": sample["head"], "digest": sample["digest"]}) + "\n")
        elif sample["before"] != json.loads(live.read_text())["head"]:
            missing[n] = "Store rung started from the wrong populated head"
            continue
        checks[key] = {name: sample[name] for name in ("before", "head", "recovered_head", "live_rows", "digest")}
        counter = instructions(raw / f"{operation}-{n}" / "perf.csv", env["HIRSEL_CANARY_EVENT"])
        events[key] = {"event": counter["counter_event"], "value": counter["instructions"],
                       "active_percent": counter["counter_active_percent"],
                       "runtime_ns": counter["counter_runtime_ns"]}
        # Only validated append-only prefixes are eligible to stop the insert ladder.
        if operation == "insert":
            elapsed = time.monotonic() - started
            message = response | {"work": sum(map(int, events)), "elapsed_s": elapsed,
                                  "checksums": checks, "metrics": {"instructions": events}}
            if emit(message) == "stop":
                break
        if operation == "delete":
            shutil.rmtree(directory)
    (raw / "scaling.json").write_text(json.dumps({"events": events, "checks": checks,
                                                 "missing": missing}, indent=2) + "\n")
    if operation != "insert" or not events:
        elapsed = time.monotonic() - started
        if events:
            emit(response | {"work": sum(map(int, events)), "elapsed_s": elapsed,
                              "checksums": checks, "metrics": {"instructions": events}})
        else:
            emit(response | {"state": "timeout" if any("timeout" in reason or "deadline" in reason
                                                        for reason in missing.values()) else "unavailable",
                              "reason": repr(missing), "observed": None, "work": None,
                              "metrics": {}, "elapsed_s": elapsed})


def serve(request):
    cpu, event = request["cpu"], request["pmu"]
    measurement_scope(cpu, event)
    planned = json.loads((HERE / "rows.json").read_text())["rows"]
    rows = request["rows"]
    if not rows or any(row not in planned for row in rows):
        raise ValueError("the request selected unknown or modified canary rows")
    scratch = Path(request["scratch"]).resolve()
    bundle = Path(request["bundle"]).resolve()
    out = scratch / "rows"
    compile_work = Path(request.get("compile_work") or scratch / "langarena-work")
    env = probe_env() | {"HIRSEL_CANARY_COMPILE_WORK": str(compile_work),
                         "HIRSEL_CANARY_TMPFS": request["tmpfs"], "HIRSEL_CANARY_EVENT": event}
    deadline = request["deadline"] - 0.5
    started = time.monotonic()
    stdin = OutputReader(sys.stdin)

    def emit_wire(response):
        print(json.dumps(response), flush=True)
        reply = stdin.readline(deadline, lambda: PhaseTimeout("controller acknowledgement",
                                                             deadline - started, started)).strip()
        if reply not in ("continue", "stop"):
            raise RuntimeError("missing controller acknowledgement")
        return reply

    print(json.dumps({"event": "ready"}), flush=True)
    if rows[0]["probe"] == "store-scaling":
        for row in rows:
            store_ladder(row, bundle, out, env, deadline, emit_wire)
        print(json.dumps({"event": "done"}), flush=True)
        return 0

    def emit(receipt):
        return emit_wire(wire_result(receipt))

    selected = {row["id"] for row in rows}
    if selected == {"awfy/size"} or rows[0]["group"] == "dev":
        # The size check requires all original invocations, and edit samples
        # share one supervisor. Only publish the controller-selected rows.
        rows = [row for row in planned if row["group"] == rows[0]["group"]]
    if selected == {"compile/edit"} and not compile_work.exists():
        # A standalone edit diagnostic still needs a valid cold-build cache.
        cold, = (row for row in planned if row["id"] == "compile/cold")
        setup = out / "compile/diagnostic-setup"
        setup.mkdir(parents=True)
        langarena_compile(cold, bundle, setup, env, deadline,
                          lambda: PhaseTimeout("edit cache setup", deadline - started, started), None)
    measure_rows(rows, bundle, out, env, cpu, event, group_end=deadline,
                 emit=lambda receipt: emit(receipt) if receipt["id"] in selected else None)
    print(json.dumps({"event": "done"}), flush=True)
    return 0


def main():
    if sys.argv[1:2] == ["stage"]:
        parser = argparse.ArgumentParser(description="Verify the materialized canary artifacts")
        parser.add_argument("--bundle", type=Path, required=True)
        parser.add_argument("--scratch", type=Path, required=True)
        return stage(parser.parse_args(sys.argv[2:]).bundle.resolve())
    if sys.argv[1:2] == ["measure"]:
        parser = argparse.ArgumentParser(description="Run a controller-selected probe group")
        parser.add_argument("--request", type=Path, required=True)
        return serve(json.loads(parser.parse_args(sys.argv[2:]).request.read_text()))
    return qualification()


if __name__ == "__main__":
    sys.exit(main())
