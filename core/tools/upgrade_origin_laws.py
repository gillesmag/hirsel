#!/usr/bin/env python3
"""Run the upgrade Origin wire regression and cross-protocol parity law."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def run(compiler, backend):
    runtime = Path(os.environ["HIRSEL_CORE_RT_ARCHIVE"]).resolve()
    failed = subprocess.run([
        sys.executable, "core/tools/std_native.py", "--compiler", compiler,
        "--runtime", runtime, "--backend", backend, "--timeout", "300",
        "--filter", "websocket_upgrade:socket_origin_admission",
    ]).returncode != 0
    if backend == "llvm":
        return int(failed)
    with tempfile.TemporaryDirectory(prefix="upgrade-origin-") as scratch:
        workspace = Path(scratch) / "programs"
        workspace.mkdir()
        (workspace / "hirsel.hcfg").write_text(
            'pkg_v1.Workspace(members: ["quic", "webtransport"])\n'
        )
        for member in ("quic", "webtransport"):
            shutil.copytree(Path("core/programs") / member, workspace / member)
        for law in ("upgrade_origin_parity", "refusals"):
            definition = f"webtransport@1/laws/{law}"
            command = [
                compiler, "test", workspace / "webtransport", "--libraries", "core",
                "--source-core", "--runtime", runtime, "--store", Path(scratch) / "store",
                "--test-cache", Path(scratch) / "test-cache",
                "--backend", backend, "--exact", definition,
                "--test-timeout", "300", "--json",
            ]
            result = subprocess.run(command, stdout=subprocess.PIPE, text=True)
            print(result.stdout, end="", flush=True)
            report = json.loads(result.stdout) if result.stdout else {}
            observations = [(row["definition"], row["passed"]) for row in report.get("tests", [])]
            if result.returncode or observations != [(definition, True)]:
                print(f"{law}: expected exactly one passing law", file=sys.stderr)
                failed = True
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(run(*sys.argv[1:]))
