#!/usr/bin/env python3
"""Build the S4 throughput Place and the bindings for its matched client."""

import argparse
from pathlib import Path

from producer import build_place, checked


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--directory", type=Path, required=True)
    parser.add_argument("--compile-store", type=Path)
    args = parser.parse_args()
    args.compiler = args.compiler.resolve()
    args.runtime = args.runtime.resolve()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    place = build_place(args, out, directory_grant=args.directory.resolve(), listen_ports="4110-4110")
    checked([args.compiler, "sdk", "ts", place, "--output", out / "bindings"])


if __name__ == "__main__":
    main()
