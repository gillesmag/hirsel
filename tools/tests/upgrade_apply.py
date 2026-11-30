#!/usr/bin/env python3
"""Public apply-path laws: the signed launcher, its worker and pre-launcher prefixes."""
import os
from pathlib import Path
import platform
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "toolchain-dist/fixtures"))
from upgrade_launcher import signed_launcher_law
from synthetic_releases import TARGETS

A, B, C = "1.0.0", "1.1.0-rc.10", "1.1.0"


def main():
    os.umask(0o022)
    worker = Path(os.environ["HIRSEL_UPGRADE_TEST_WORKER"]).resolve()
    fault = Path(os.environ["HIRSEL_UPGRADE_TEST_FAULT_WORKER"]).resolve()
    launcher = Path(os.environ["HIRSEL_UPGRADE_TEST_LAUNCHER"]).resolve()
    target = {"Linux": TARGETS[0], "Darwin": TARGETS[1]}[platform.system()]
    with tempfile.TemporaryDirectory(prefix="hirsel-upgrade-apply-") as temp:
        signed_launcher_law(Path(temp).resolve(), target, launcher, fault, worker, (A, B, C))
    print("upgrade apply laws passed")


if __name__ == "__main__":
    main()
