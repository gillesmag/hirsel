"""Validate an operator-reserved measurement slice without changing any host settings."""
from pathlib import Path

CGROUP = Path("/sys/fs/cgroup")
KILN_EXECUTOR = "kiln.slice/kiln-executor.slice/kiln-executor.service"
JOB_MEMORY = 8 * 1024**3


def cpus(text):
    result = set()
    for entry in text.strip().split(","):
        if entry:
            low, _, high = entry.partition("-")
            result.update(range(int(low), int(high or low) + 1))
    return result


def check_slice(reserved, measurement_slice, online, *, cgroup=CGROUP):
    measured_group = cgroup / measurement_slice
    for path in cgroup.iterdir():
        if not (path / "cpuset.cpus.effective").is_file() or path == measured_group:
            continue
        effective = cpus((path / "cpuset.cpus.effective").read_text())
        if path.name.endswith((".slice", ".scope")) and effective & reserved:
            raise ValueError(f"{path.name} can run on measurement CPUs")
    measured_mask = measured_group / "cpuset.cpus.effective"
    executor_mask = cgroup / KILN_EXECUTOR / "cpuset.cpus.effective"
    if (not measured_mask.is_file() or cpus(measured_mask.read_text()) != reserved
            or not executor_mask.is_file() or cpus(executor_mask.read_text()) != online - reserved):
        raise ValueError("effective measurement or executor mask changed")
    if ((measured_group / "memory.max").read_text().strip() != str(JOB_MEMORY)
            or (measured_group / "memory.swap.max").read_text().strip() != "0"):
        raise ValueError("measurement slice memory or swap cap changed")


def kiln_reservation(reservation, measures, siblings):
    slice_name = reservation["slice"]
    if slice_name != "hirsel_perf.slice":
        raise ValueError("Kiln measurements require the v2 performance slice")
    reserved = set(reservation["reserved_cpus"])
    if not set(measures) | set(siblings) <= reserved:
        raise ValueError("the booked lease omits measured CPUs or their SMT siblings")
    if reservation["core_kind"].casefold() in ("p", "p-core"):
        if not reserved <= cpus(Path("/sys/bus/event_source/devices/cpu_core/cpus").read_text()):
            raise ValueError("the booked lease contains CPUs outside the P-core PMU")
    if not any(line.startswith("0::/" + slice_name + "/")
               for line in Path("/proc/self/cgroup").read_text().splitlines()):
        raise ValueError("measurement process is outside the booked slice")
    online = cpus(Path("/sys/devices/system/cpu/online").read_text())
    check_slice(reserved, slice_name, online)
    return reserved
