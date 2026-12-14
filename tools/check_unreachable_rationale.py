#!/usr/bin/env python3
"""Require compiler unreachable paths to name the invariant that excludes them."""

from collections import defaultdict
from pathlib import Path
import re
import subprocess
import sys

from check_bug_classes import code_part, production_paths


ROOT = Path(__file__).resolve().parents[1]
CRATES = (
    "hirsel-core-ids",
    "hirsel-core-syntax",
    "hirsel-core-resolve",
    "hirsel-core-front",
    "hirsel-core-ir",
    "hirsel-core-layout",
    "hirsel-core-check",
    "hirsel-core-driver",
    "hirsel-cranelift",
    "hirsel-llvm",
)
UNREACHABLE = re.compile(
    r'\bunreachable\s*!\s*[(\[{]\s*(?:"((?:[^"\\]|\\.)*)"\s*,?\s*)?[)\]}]'
)
RESTATEMENTS = {
    "",
    "can't happen",
    "cannot happen",
    "impossible",
    "should never happen",
    "todo",
    "unreachable",
}


def check(root=ROOT):
    files = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard",
         "--", *(f"crates/{crate}/src" for crate in CRATES)],
        cwd=root,
    ).decode(errors="surrogateescape")
    hits = {scan: defaultdict(list) for scan in ("cfg_test", "include", "unreachable")}
    for path in set(files.split("\0")):
        file = root / path
        if not path.endswith(".rs") or not file.is_file():
            continue
        lines = file.read_text().splitlines()
        for number, line in enumerate(lines):
            if "#[cfg(test)]" in line:
                hits["cfg_test"][path].append((number, line))
            if 'include!("' in line:
                hits["include"][path].append((number, line))
        code = "\n".join(map(code_part, lines))
        for call in UNREACHABLE.finditer(code):
            message = (call[1] or "").lower().strip().rstrip(".!")
            if message in RESTATEMENTS:
                hits["unreachable"][path].append((code.count("\n", 0, call.start()), message))
    ok = True
    for path, tests in sorted(production_paths(root, hits, "unreachable")["unreachable"]):
        for line, _ in hits["unreachable"][path]:
            if any(start <= line <= end for start, end in tests):
                continue
            print(f"{path}:{line + 1}: name the invariant in unreachable!", file=sys.stderr)
            ok = False
    return ok


if __name__ == "__main__":
    sys.exit(0 if check() else 1)
