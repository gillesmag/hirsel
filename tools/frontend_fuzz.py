"""Common seed runner for the frontend CLI fuzzers."""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import re
import subprocess
import sys


class Failure(Exception):
    def __init__(self, kind, message, *, expected=None, observed=None):
        super().__init__(message)
        self.kind = kind
        self.expected = expected
        self.observed = observed


def run_cli(compiler, *arguments, source=None):
    result = subprocess.run([compiler, *arguments], input=source, capture_output=True)
    stderr = result.stderr.decode(errors="replace").strip()
    if (
        result.returncode < 0
        or result.returncode > 128
        or re.search(r"(?m)^(thread .+ panicked at|.*internal compiler error)", stderr)
    ):
        raise Failure("compiler_crash", f"exit {result.returncode}: {stderr}")
    return result


def campaign(description, generate, check, *, package=False, describe=str, cleanup=None, on_failure=None):
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--seed", type=int, default=0, help="first seed")
    parser.add_argument("--count", type=int, default=1)
    parser.add_argument("--jobs", type=int, default=1)
    if package:
        parser.add_argument("--libraries", type=Path, help="checkout library directory for a bare compiler")
    if on_failure is not None:
        parser.add_argument("--failure-dir", type=Path, default=Path("recovery-fuzz-failures"),
                            help="directory for exact failing inputs and replay history")
    args = parser.parse_args()
    if args.seed < 0 or args.count < 1 or args.jobs < 1:
        parser.error("seed must be nonnegative and count and jobs must be positive")
    args.compiler = args.compiler.resolve()
    if not args.compiler.is_file():
        parser.error(f"compiler does not exist: {args.compiler}")
    if package and args.libraries:
        args.libraries = args.libraries.resolve()

    def run_seed(seed):
        case = generate(seed)
        try:
            check(args, case)
        except Failure as error:
            if on_failure is not None:
                path = on_failure(args, seed, error)
                print(f"seed {seed}: saved recovery artifact at {path}", file=sys.stderr, flush=True)
            return seed, error, describe(case) if args.count == 1 else None
        return seed, None, None

    failures = Counter()
    try:
        with ThreadPoolExecutor(max_workers=args.jobs) as pool:
            for seed, error, case in pool.map(run_seed, range(args.seed, args.seed + args.count)):
                if error is not None:
                    failures[error.kind] += 1
                    print(f"seed {seed}: {error.kind}: {error}", file=sys.stderr, flush=True)
                    if case is not None:
                        print(case, file=sys.stderr)
    finally:
        if cleanup is not None:
            cleanup()
    print(
        f"{Path(sys.argv[0]).stem}: {args.count} seeds, {sum(failures.values())} failed, "
        f"failure counts {dict(sorted(failures.items()))}",
        flush=True,
    )
    return int(bool(failures))
