#!/usr/bin/env python3
"""Run the WebSocket admission wire regressions."""
import os
from pathlib import Path
import subprocess
import sys


def run(compiler, backend):
    runtime = Path(os.environ["HIRSEL_CORE_RT_ARCHIVE"]).resolve()
    failed = subprocess.run([
        sys.executable, "core/tools/std_native.py", "--compiler", compiler,
        "--runtime", runtime, "--backend", backend, "--timeout", "300",
        "--filter", "websocket_upgrade:socket_origin_admission",
        "--filter", "http_connection_request:default_websocket_refusal_names_upgrades_max",
    ]).returncode != 0
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(run(*sys.argv[1:]))
