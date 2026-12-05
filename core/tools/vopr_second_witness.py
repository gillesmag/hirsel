"""Record a Runner witness on Cranelift and replay its tape on LLVM."""

import argparse
import json
from pathlib import Path
import re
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
    for name in ("runner", "store", "claim_rule"):
        shutil.copytree(ROOT / "core" / "programs" / name, programs / name,
                        ignore=shutil.ignore_patterns("*.md", "corpus"))
    (programs / "hirsel.hcfg").write_text(
        'pkg_v1.Workspace(members: ["runner", "store", "claim_rule"])\n')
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
        compiler, "tape", "replay", *([package] if package else []), *inputs,
        "--tape", tape, "--backend", "llvm",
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


def runner_events(compiler, runtime, work):
    from store_tests import runner_inputs

    work.mkdir(parents=True, exist_ok=True)
    source = ROOT / "core/programs/runner/runner-event-publication-law.hirsel"
    candidate = work / source.name
    manifest = runner_inputs(ROOT)
    for package in manifest["packages"]:
        for entry in package["sources"]:
            if Path(entry["file"]) == source:
                entry["file"] = str(candidate)
    inputs_file = work / "inputs.json"
    inputs_file.write_text(json.dumps(manifest))
    inputs = ["--inputs", inputs_file, "--entry", "runner@1/runner/runner_event_witness",
              "--source-core", "--source-std", "--runtime", runtime,
              "--cc", ROOT / "tools/buck2/toolchains/llvm-files/bin/hirsel-clang",
              "--store", work / "cas", "--set", "build.root_limit=1073741824"]
    original = source.read_text()
    candidate.write_text(original)
    command = [compiler, "run", *inputs, "--backend", "cranelift", "--grant", "Stdout",
               "--grant", "Stderr", "--grant", "Tasks"]
    tape = work / "events.tape"
    repeat_tape = work / "repeat.tape"

    def record(path):
        run = subprocess.run([*command, "--record", path], cwd=work, capture_output=True)
        if run.returncode or b"record: truncated" in run.stderr:
            raise ValueError("recording failed: " + run.stderr.decode(errors="replace"))
        if run.stdout[:8] != (651).to_bytes(8, "little") or len(run.stdout) <= 8:
            raise ValueError("missing timed-out disconnect row or Runner transcript")
        sequence = [line for line in run.stderr.decode(errors="replace").splitlines()
                    if line.startswith(("runner event witness: ", 'data: {"version":'))]
        if len(sequence) != 3:
            raise ValueError(f"missing Runner event sequence: {sequence}")
        return run.stdout, sequence

    transcript, sequence = record(tape)
    if record(repeat_tape) != (transcript, sequence):
        raise ValueError("fixed-seed Runner transcripts differ")
    for line in sequence:
        print(line, flush=True)
    replays = {
        recording.name: replay(compiler, None, inputs, recording, work)
        for recording in (tape, repeat_tape)
    }
    result = dict(replays[tape.name])
    result["replays"] = replays
    if any(outcome["status"] != "clean" for outcome in replays.values()):
        result["status"] = "failed"
        return result
    result["transcript_bytes"] = len(transcript)
    result["sequence"] = sequence
    hook_write = "stdout.write_bytes(out, encoded_u64(int.widen(timed_row)))"
    hook_line = original[:original.index(hook_write)].count("\n") + 1
    # The Front shares the witness Unit, so its CONN_SEND (165) observes
    # the changed event before the timeout row reaches stdout.
    front_send = (
        r"\[event \d+: frame OP; expected task=(\d+) op=165 object=(\d+) args=redacted; "
        r"observed task=\1 op=165 object=\2 args=redacted\]$"
    )
    for name, old, new, site in [
        ("payload", "WITNESS_PAYLOAD: u8 = 65u8", "WITNESS_PAYLOAD: u8 = 66u8", front_send),
        ("close_reason", "WITNESS_TIMEOUT: CloseCause = TimedOut", "WITNESS_TIMEOUT: CloseCause = PeerLost",
         re.escape(f"{candidate.name}:{hook_line}:")),
    ]:
        if original.count(old) != 1:
            raise ValueError(f"missing unique {name} control")
        candidate.write_text(original.replace(old, new))
        control = replay(compiler, None, inputs, tape, work, diagnose=True)
        result[name] = control
        if control["exit"] != 1 or "replay: revision differs" not in control["verdicts"] or not any(
                line.startswith("replay: Diverged(Arg) at ") and re.search(site, line)
                for line in control["verdicts"]):
            result["status"] = "failed"
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("runtime", type=Path)
    parser.add_argument("work", type=Path)
    parser.add_argument("receipt", type=Path)
    parser.add_argument("--runner-events", action="store_true")
    args = parser.parse_args()
    try:
        law = runner_events if args.runner_events else check
        result = law(args.compiler.resolve(), args.runtime.resolve(), args.work.resolve())
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        result = {"status": "failed", "reason": str(error)}
        print(f"second witness: {error}", file=sys.stderr)
    args.receipt.write_text(json.dumps(result) + "\n")
    return int(result["status"] in ("different", "failed"))


if __name__ == "__main__":
    sys.exit(main())
