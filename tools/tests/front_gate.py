#!/usr/bin/env python3
"""Build and test `deploy/front` (hirsel.ai/front@1) end to end.

Three legs, one installed toolchain (//:place-test-install):
1. `hirsel test deploy/front`: the package's plan and reload laws.
2. `deploy/front/tests/native_reload.py`: the compiled Front through its control socket.
3. The driver's real-listener fixture and the joined SIGHUP law, by exact name.
Each leg must execute at least one case; a leg that selects nothing is red.
"""
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
FRONT = ROOT / "deploy/front"
DRIVER_CASES = (
    "front_reload_fixture::direct_front_coalesces_hup_and_retains_its_listeners",
    "front_reload_fixture::front_hup_law::hup_reloads_the_compiled_front_and_coalesces_wakes",
)


def input_path(name):
    return (ROOT / os.environ[name]).resolve()


def laws(hirsel):
    run = subprocess.run(
        [hirsel, "test", ".", "--frozen", "--package-store", "vendor", "--fixture", "files=fixtures",
         "--rerun", "--test-timeout", "300"],
        cwd=FRONT, capture_output=True, text=True)
    sys.stdout.write(run.stdout + run.stderr)
    summary = re.search(r"^test result: (\d+) passed, (\d+) failed", run.stdout, re.M)
    assert run.returncode == 0 and summary and int(summary[1]) > 0 and summary[2] == "0", \
        f"hirsel test deploy/front exited {run.returncode}"


def native(hirsel):
    with tempfile.TemporaryDirectory(prefix="front-gate-") as scratch:
        subprocess.run([sys.executable, FRONT / "tests/native_reload.py", hirsel,
                        Path(scratch) / "hirsel-front"], check=True)


def driver(hirsel_install):
    env = dict(os.environ,
               HIRSEL_PLACE_TEST_INSTALL=str(hirsel_install),
               HIRSEL_CORE_RT_ARCHIVE=str(input_path("HIRSEL_CORE_RT_ARCHIVE")),
               LLVM_SYS_231_PREFIX=str(Path(os.environ["LLVM_SYS_231_PREFIX"]).resolve()))
    run = subprocess.run([input_path("HIRSEL_FRONT_DRIVER_TESTS"), "--exact", *DRIVER_CASES],
                         cwd=ROOT / "crates/hirsel-core-driver", env=env,
                         capture_output=True, text=True)
    sys.stdout.write(run.stdout + run.stderr)
    summary = re.search(r"^test result: \w+\. (\d+) passed; (\d+) failed", run.stdout, re.M)
    assert run.returncode == 0 and summary and int(summary[1]) == len(DRIVER_CASES), \
        f"driver Front cases exited {run.returncode}, expected {len(DRIVER_CASES)} executed"


def main():
    install = input_path("HIRSEL_PLACE_TEST_INSTALL")
    hirsel = install / "hirsel"
    laws(hirsel)
    native(hirsel)
    driver(install)
    print("deploy/front gate passed")


if __name__ == "__main__":
    main()
