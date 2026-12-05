#!/usr/bin/env python3
"""The checkbox wire laws as a gate (//:core-checkbox-wire).

Each server mutant must fail an assertion in the wire case it targets, and then
HEAD must pass every wire case. Each case's oracle is its own expected bytes in
core/programs/checkbox/wire-laws.mjs. The gate is red when a mutant leaves its
case green or reds it without failing an assertion, when a HEAD case does not
print its PASS line, or when no case executes."""
import argparse
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "core/programs/checkbox"))
import qualify  # noqa: E402

# bit_order_msb flips the bit order inside a board byte; unchecked_u32_arg accepts
# indexes past the board.
MUTANTS = ("bit_order_msb", "unchecked_u32_arg")
CASES = sorted(qualify.WIRE)
# Bounds each law's node process, not the build. A server that stops reading never lets
# node exit, so a law still running after this has hung and is reported as timed out.
LAW_TIMEOUT_S = 180


def law(compiler, flags, scratch, case, mutant=None):
    """The wire law's status and output against a fresh server; a build or launch failure raises."""
    started = time.monotonic()
    with TemporaryDirectory(prefix=f"checkbox-{case}-", dir=scratch) as work:
        try:
            status, output = qualify.qualify(compiler, Path(work), case, mutant, flags=flags, capture=True,
                                             timeout=LAW_TIMEOUT_S)
        except subprocess.TimeoutExpired as expired:
            partial = expired.output or ""
            status = "timeout"
            output = (partial.decode(errors="replace") if isinstance(partial, bytes) else partial) \
                + f"TIMEOUT {case}: the law was still running after {LAW_TIMEOUT_S} s and was killed\n"
    print(output, end="", flush=True)
    print(f"{'HEAD' if mutant is None else mutant} {case}: exit {status} "
          f"({time.monotonic() - started:.0f} s with the build)", flush=True)
    return status, output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--node", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, default=os.environ.get("HIRSEL_CORE_RT_ARCHIVE"))
    args = parser.parse_args()
    if args.runtime is None:
        parser.error("pass --runtime or set HIRSEL_CORE_RT_ARCHIVE")
    compiler = args.compiler.resolve()
    flags = ("--runtime", args.runtime.resolve())
    os.environ["PATH"] = f"{args.node.resolve().parent}{os.pathsep}{os.environ['PATH']}"
    scratch = Path(os.environ.get("TMPDIR", "/tmp"))
    failures = []
    for mutant in MUTANTS:
        case = qualify.MUTANT_CASES[mutant]
        status, output = law(compiler, flags, scratch, case, mutant)
        if status == 0:
            failures.append(f"mutant {mutant} left {case} green")
        elif "ERR_ASSERTION" not in output:
            failures.append(f"mutant {mutant} turned {case} red without failing an assertion")
    passed = 0
    for case in CASES:
        status, output = law(compiler, flags, scratch, case)
        if status == 0 and f"PASS {case}\n" in output:
            passed += 1
        else:
            failures.append(f"HEAD {case} timed out after {LAW_TIMEOUT_S} s" if status == "timeout"
                            else f"HEAD {case} did not pass")
    if passed == 0:
        failures.append("no wire case passed")
    print(f"{passed}/{len(CASES)} HEAD wire cases passed; {len(MUTANTS)} mutants checked", flush=True)
    for failure in failures:
        print(f"FAIL {failure}", file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
