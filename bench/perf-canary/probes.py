"""Acquire the dev supervisor's activation phase receipts."""
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "core/tools"))
from omap_bench import OutputReader, PhaseTimeout, kill_process_group, timeout_fields, wait_process


class OracleMismatch(ValueError):
    def __init__(self, observed):
        super().__init__(f"unexpected oracle result: {observed!r}")
        self.observed = observed


def validate_oracle(row, observed):
    if observed != row["oracle"]:
        raise OracleMismatch(observed)
    return observed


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

    with tempfile.TemporaryDirectory(prefix="hirsel-dev-measure-", dir="/var/tmp") as scratch:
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


def measurement_scope(cpu, event):
    os.sched_setaffinity(0, {cpu})
    if os.sched_getaffinity(0) != {cpu}:
        raise RuntimeError(f"could not pin dev probe to CPU {cpu}")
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
    raise RuntimeError("dev probe requires a dedicated cgroup with a 2 GiB memory limit and zero swap")
