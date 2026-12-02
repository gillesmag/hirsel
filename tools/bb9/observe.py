"""Collect OS facts on a disposable BB-9 guest."""

import argparse
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys


TARGETS = {"amd64": "x86_64", "arm64": "aarch64"}
FORBIDDEN_PACKAGES = re.compile(
    r"(?:gcc(?:-\d+)?|build-essential|docker(?:\.io|-ce)?|containerd(?:\.io)?|podman|"
    r"nginx(?:-.*)?|apache2(?:-.*)?|caddy|haproxy|supervisor|libc6-dev)"
)


def command(*args):
    return subprocess.check_output(args, stdin=subprocess.DEVNULL, text=True).strip()


def boot_id():
    return Path("/proc/sys/kernel/random/boot_id").read_text().strip()


def host_facts(arch):
    os_release = platform.freedesktop_os_release()
    if (os_release.get("ID"), os_release.get("VERSION_ID"), platform.machine()) != (
            "ubuntu", "24.04", TARGETS[arch]):
        raise ValueError(f"expected Ubuntu 24.04 {arch}")
    if Path("/proc/1/comm").read_text().strip() != "systemd":
        raise ValueError("systemd must be PID 1")
    if not Path("/sys/fs/cgroup/cgroup.controllers").is_file():
        raise ValueError("expected cgroup v2")
    if (Path("/sys/module/apparmor/parameters/enabled").read_text().strip() != "Y"
            or Path("/proc/sys/kernel/apparmor_restrict_unprivileged_userns").read_text().strip() != "1"):
        raise ValueError("expected stock Noble AppArmor policy")
    packages = command("dpkg-query", "-W", "-f=${db:Status-Abbrev}\t${Package}\t${Version}\n")
    installed = [line.split("\t")[1] for line in packages.splitlines() if line.startswith("ii ")]
    if not installed or any(FORBIDDEN_PACKAGES.fullmatch(package) for package in installed):
        raise ValueError("expected stock packages without a compiler, container runtime, supervisor or proxy")
    return {"machine": platform.machine(), "kernel": platform.release(), "packages": packages,
            "boot_id": boot_id()}


def pid_sockets(pid):
    inodes = set()
    for path in Path(f"/proc/{pid}/fd").iterdir():
        try:
            target = os.readlink(path)
        except FileNotFoundError:
            continue
        if match := re.fullmatch(r"socket:\[([0-9]+)\]", target):
            inodes.add(int(match[1]))
    return inodes


def listener_inodes(owner):
    observed = {}
    for line in command("ss", "-H", "-lntue").splitlines():
        # ss prints protocol, state, two queue sizes, and the local address.
        protocol, _, _, _, local, *_ = line.split()
        name = f"{protocol}/{local.rsplit(':', 1)[-1]}"
        match = re.search(r"\bino:(\d+)", line)
        if name in ("tcp/80", "tcp/443", "udp/443") and match and int(match[1]) in owner:
            if name in observed:
                raise ValueError(f"more than one systemd-owned listener for {name}")
            observed[name] = int(match[1])
    return observed


def service_facts():
    unit = "hirsel.service"
    fields = ("MainPID", "ActiveState", "SubState", "Delegate", "ControlGroup", "Type")
    result = command("systemctl", "show", unit, *("--property=" + field for field in fields))
    service = dict(row.split("=", 1) for row in result.splitlines())
    pid = int(service["MainPID"])
    if pid <= 1 or not service["ControlGroup"].startswith("/"):
        raise ValueError("hirsel.service has no managed launcher")
    cgroup = Path("/sys/fs/cgroup" + service["ControlGroup"])
    status = dict(row.split(":", 1) for row in Path(f"/proc/{pid}/status").read_text().splitlines())
    activated = listener_inodes(pid_sockets(1))
    launcher = pid_sockets(pid)
    return {
        "boot_id": boot_id(),
        "service": unit,
        "ready": (service["ActiveState"], service["SubState"], service["Type"])
        == ("active", "running", "notify"),
        "delegate": service["Delegate"] == "yes",
        "uid": int(status["Uid"].split()[1]),
        "caps_effective": status["CapEff"].strip(),
        "caps_ambient": status["CapAmb"].strip(),
        "memory_max": int((cgroup / "memory.max").read_text()),
        "pids_max": int((cgroup / "pids.max").read_text()),
        "socket_inodes": activated,
        "launcher_inodes": {name: inode for name, inode in activated.items() if inode in launcher},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("probe", choices=("host", "service"))
    parser.add_argument("arch", choices=TARGETS)
    args = parser.parse_args()
    try:
        facts = host_facts(args.arch) if args.probe == "host" else service_facts()
        print(json.dumps(facts))
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        print(f"BB-9 {args.probe}: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
