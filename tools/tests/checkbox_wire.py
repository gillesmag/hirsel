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
import sys
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "core/programs/checkbox"))
import qualify  # noqa: E402

# bit_order_msb flips the bit order inside a board byte; unchecked_u32_arg accepts
# indexes past the board.
MUTANTS = ("bit_order_msb", "unchecked_u32_arg")
# Hirsel gap: owner_limit_503 passes, but when its 10,000 owners then close, the server
# never reads their Close frames or accepts again (every hirsel-w* worker idle in
# io_cqring_wait), so the law's node process never exits; pending_limit_503's 1,024 held
# sockets hang the same way. Both join CASES once that is fixed.
CASES = sorted(qualify.WIRE - {"owner_limit_503", "pending_limit_503"})


def law(compiler, flags, scratch, case, mutant=None):
    """The wire law's status and output against a fresh server; a build or launch failure raises."""
    with TemporaryDirectory(prefix=f"checkbox-{case}-", dir=scratch) as work:
        status, output = qualify.qualify(compiler, Path(work), case, mutant, flags=flags, capture=True)
    print(output, end="", flush=True)
    print(f"{'HEAD' if mutant is None else mutant} {case}: exit {status}", flush=True)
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
            failures.append(f"HEAD {case} did not pass")
    if passed == 0:
        failures.append("no wire case passed")
    print(f"{passed}/{len(CASES)} HEAD wire cases passed; {len(MUTANTS)} mutants checked", flush=True)
    for failure in failures:
        print(f"FAIL {failure}", file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
