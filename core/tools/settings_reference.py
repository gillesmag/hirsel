#!/usr/bin/env python3
"""Generate the references from the Runner and launch settings declarations."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

from store_tests import ROOT, inputs


PROBE = """pub fn main(out: Stdout) -> Result[(), Exit] waits {
    stdout.write(out, runner.operator.reference()) ?=> |_| Exit(status: 1u8)
    Ok(())
}
"""


def generate(compiler, runtime):
    with tempfile.TemporaryDirectory(prefix="hirsel-settings-reference-") as directory:
        work = Path(directory)
        source = work / "probe.hirsel"
        source.write_text(PROBE)
        manifest = inputs(ROOT, package="runner")
        manifest["packages"].append({
            "package": {"name": "settings_reference", "version": "1"},
            "dependencies": [{"name": name, "version": "1"} for name in ("core", "std", "runner")],
            "sources": [{"file": str(source), "modules": ["probe"], "signatures": False}],
        })
        path = work / "inputs.json"
        path.write_text(json.dumps(manifest))
        command = [
            compiler, "run", "--source-core", "--source-std", "--inputs", path,
            "--entry", "settings_reference@1/probe/main", "--grant", "Stdout",
            "--store", work / "store", "-o", work / "probe",
        ]
        if runtime:
            command.extend(["--runtime", runtime])
        return subprocess.check_output(command, cwd=work)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, default=os.environ.get("HIRSEL_CORE_RT_ARCHIVE"))
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    compiler = args.compiler.resolve()
    runtime = args.runtime.resolve() if args.runtime else None
    documents = (
        (ROOT / "docs/operator-settings.md", generate(compiler, runtime)),
        (ROOT / "docs/launch-settings.md",
         subprocess.check_output([compiler, "settings", "describe", "launch"])),
    )
    for path, current in documents:
        if args.check:
            if not path.is_file() or path.read_bytes() != current:
                raise SystemExit(f"{path} is stale. Regenerate it with core/tools/settings_reference.py.")
        else:
            path.write_bytes(current)


if __name__ == "__main__":
    main()
