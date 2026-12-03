#!/usr/bin/env python3
"""Check and execute the package witnesses used by the speculative land gate."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.lib import hcfg


SSE = "runner@1/runner/app_http_refuses_sse_handoff_over_budget"
BUDGET = "runner@1/runner/operate_derived_budgets"


def stage_libraries(root, packages):
    programs = root / "programs"
    for package in packages:
        shutil.copytree(Path("core/programs") / package, programs / package,
                        ignore=shutil.ignore_patterns("hirsel.lock", "corpus"))
    hcfg.workspace(programs, packages)
    for library in ("core", "std"):
        (root / library).symlink_to((Path("core") / library).resolve(strict=True), target_is_directory=True)


def run(compiler, libraries, verb, package, *args):
    command = [compiler, verb, libraries / "programs" / package, "--libraries", libraries, "--offline", *args]
    print(" ".join(map(str, command)), flush=True)
    return subprocess.run(command, stdout=subprocess.PIPE, text=True)


def witness(compiler, libraries, backend, selector, *profile):
    result = run(compiler, libraries, "test", "runner", "--backend", backend, *profile,
                 "--exact", selector, "--rerun", "--test-timeout", "300", "--json")
    if result.stdout:
        print(result.stdout, end="", flush=True)
    if result.returncode:
        return False
    rows = [row for row in json.loads(result.stdout)["tests"] if row.get("refusal") is not True]
    if (len(rows) != 1 or rows[0]["definition"] != selector
            or rows[0].get("source") != "executed" or rows[0].get("passed") is not True):
        print(f"Expected one passing executed body for {selector} on {backend}", flush=True)
        return False
    return True


def main(packages):
    with tempfile.TemporaryDirectory(prefix="hirsel-land-", dir=os.environ["XDG_CACHE_HOME"]) as directory:
        work = Path(directory)
        install = work / "install"
        install.mkdir()
        subprocess.run(["tar", "-mxf", os.environ["HIRSEL_LAND_BASE"], "-C", install], check=True)
        compiler = install / "hirsel"
        libraries = work / "libraries"
        stage_libraries(libraries, packages)
        checks = []
        for package in ("runner", "platform"):
            result = run(compiler, libraries, "check", package)
            print(result.stdout, end="", flush=True)
            checks.append(result.returncode == 0)
        witnesses = [witness(compiler, libraries, "cranelift", SSE),
                     witness(compiler, libraries, "llvm", SSE, "--release"),
                     witness(compiler, libraries, "llvm", BUDGET, "--release")]
        return 0 if all(checks + witnesses) else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
