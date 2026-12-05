#!/usr/bin/env python3
"""Run the wasm32 parity sweep (evaluator, native x86_64 and the C-path wasm32 compute
module under Wasmtime must agree) on the corpora and shard given:

    wasm_parity.py CORPUS[,CORPUS...] [K/N]

The sweep, the compute installation and the native runtime archive come from
HIRSEL_WASM_PARITY, HIRSEL_COMPUTE_INSTALL and HIRSEL_CORE_RT_ARCHIVE. The native leg
links with the host `cc`, so the gate runs on the host.
"""

import os
from pathlib import Path
import subprocess
import sys


def main():
    corpus, *shard = sys.argv[1:]
    command = [
        os.environ["HIRSEL_WASM_PARITY"], "--checkout", ".",
        "--kit", str(Path(os.environ["HIRSEL_COMPUTE_INSTALL"]) / "compute"),
        "--runtime", os.environ["HIRSEL_CORE_RT_ARCHIVE"],
        "--corpus", corpus, "--keep-going",
    ]
    if shard:
        command += ["--shard", *shard]
    return subprocess.run(command).returncode


if __name__ == "__main__":
    sys.exit(main())
