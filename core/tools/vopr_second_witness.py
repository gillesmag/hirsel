"""Record a served call on Cranelift and replay its tape on LLVM."""

import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
FIXTURE = "tape_replay_fixture.hirsel"


def prepare(work):
    libraries = work / "libraries"
    programs = libraries / "programs"
    programs.mkdir(parents=True)
    for name in ("core", "std"):
        (libraries / name).symlink_to(ROOT / "core" / name)
    for name in ("runner", "store"):
        shutil.copytree(ROOT / "core" / "programs" / name, programs / name,
                        ignore=shutil.ignore_patterns("*.md", "corpus"))
    (programs / "hirsel.hcfg").write_text(
        'pkg_v1.Workspace(members: ["runner", "store"])\n')
    package = programs / "runner"
    shutil.copyfile(ROOT / "core/tools" / FIXTURE, package / FIXTURE)
    manifest = package / "hirsel.hcfg"
    manifest.write_text(manifest.read_text().replace(
        "sources: [",
        'program: Some(Program(module: Some("runner"), function: Some("witness_fixture"))), '
        f'sources: [("{FIXTURE}", "runner"),', 1))
    return libraries, package


def replay(compiler, package, inputs, tape, work, *, diagnose=False):
    flags = ["--diagnose"] if diagnose else []
    completed = subprocess.run([
        compiler, "tape", "replay", package, *inputs, "--tape", tape, "--backend", "llvm",
        *flags,
    ], cwd=work, capture_output=True, text=True)
    verdicts = [line for line in completed.stderr.splitlines() if line.startswith("replay: ")]
    outcomes = [line for line in verdicts if " at " in line]
    if completed.returncode == 0:
        status = "clean"
    elif completed.returncode != 1 or not outcomes:
        status = "failed"
    elif all(line.startswith(("replay: Diverged(Schedule)", "replay: Truncated")) for line in outcomes):
        status = "inconclusive"
    else:
        status = "different"
    return {"status": status, "exit": completed.returncode, "verdicts": verdicts,
            "stderr": completed.stderr}


def check(compiler, runtime, work):
    libraries, package = prepare(work)
    tape = work / "call.tape"
    inputs = ["--libraries", libraries, "--source-core", "--source-std",
              "--runtime", runtime, "--cc", ROOT / "tools/buck2/toolchains/llvm-files/bin/hirsel-clang",
              "--store", work / "cas", '--set', 'build.root_limit=1073741824']
    recorded = subprocess.run([
        compiler, "run", package, *inputs, "--backend", "cranelift", "--record", tape,
        "--grant", "Clock", "--grant", "Random", "--grant", "Stdout",
    ], cwd=work, stdout=subprocess.PIPE, check=True)
    if recorded.stdout != (42).to_bytes(8, "little"):
        raise ValueError("the recorded call did not return 42")
    result = replay(compiler, package, inputs, tape, work)
    source = package / FIXTURE
    source.write_text(source.read_text().replace("WITNESS_ADD: u64 = 1u64",
                                                 "WITNESS_ADD: u64 = 2u64"))
    control = replay(compiler, package, inputs, tape, work, diagnose=True)
    result["diagnose_control"] = control
    if (control["status"] != "different" or "replay: revision differs" not in control["verdicts"]
            or not any(line.startswith("replay: Diverged(Arg)") for line in control["verdicts"])):
        result["status"] = "failed"
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("runtime", type=Path)
    parser.add_argument("work", type=Path)
    parser.add_argument("receipt", type=Path)
    args = parser.parse_args()
    try:
        result = check(args.compiler.resolve(), args.runtime.resolve(), args.work.resolve())
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        result = {"status": "failed", "reason": str(error)}
        print(f"second witness: {error}", file=sys.stderr)
    args.receipt.write_text(json.dumps(result) + "\n")
    return int(result["status"] in ("different", "failed"))


if __name__ == "__main__":
    sys.exit(main())
