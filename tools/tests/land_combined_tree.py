#!/usr/bin/env python3
"""Stage the proposed combined package tree and run an exact witness, named laws or a law prefix against it."""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.lib import hcfg


def stage_libraries(source, root, packages):
    programs = root / "programs"
    for package in packages:
        shutil.copytree(source / "programs" / package, programs / package,
                        ignore=shutil.ignore_patterns("hirsel.lock", "corpus"))
    hcfg.workspace(programs, packages)
    for library in ("core", "std"):
        shutil.copytree(source / library, root / library)


def stage_tree(source, tree, base, packages):
    install = tree / "install"
    install.mkdir(parents=True)
    subprocess.run(["tar", "-mxf", base, "-C", install], check=True)
    stage_libraries(source, tree / "libraries", packages)
    return 0


def run(compiler, libraries, verb, package, *args):
    command = [compiler, verb, libraries / "programs" / package, "--libraries", libraries, "--offline", *args]
    print(" ".join(map(str, command)), flush=True)
    return subprocess.run(command, stdout=subprocess.PIPE, text=True)


def witness(compiler, libraries, backend, selector, *profile):
    result = run(compiler, libraries, "test", "runner", "--backend", backend, *profile,
                 "--exact", selector, "--rerun", "--test-timeout", "300", "--json")
    if result.stdout:
        print(result.stdout, end="", flush=True)
    if result.returncode:
        return False
    rows = [row for row in json.loads(result.stdout)["tests"] if row.get("refusal") is not True]
    if (len(rows) != 1 or rows[0]["definition"] != selector
            or rows[0].get("source") != "executed" or rows[0].get("passed") is not True):
        print(f"Expected one passing executed body for {selector} on {backend}", flush=True)
        return False
    return True


def laws(compiler, libraries, backend, prefix, *profile):
    """Run every Runner test whose definition starts with `prefix`; each must execute and pass."""
    result = run(compiler, libraries, "test", "runner", "--backend", backend, *profile,
                 "--filter", prefix, "--rerun", "--test-timeout", "300", "--json")
    if result.stdout:
        print(result.stdout, end="", flush=True)
    try:
        rows = [row for row in json.loads(result.stdout)["tests"] if row.get("refusal") is not True]
    except (ValueError, KeyError):
        rows = []
    selected = [row for row in rows if row["definition"].startswith(prefix)]
    bad = [row["definition"] for row in selected
           if row.get("source") != "executed" or row.get("passed") is not True]
    for definition in bad:
        print(f"FAIL {definition} on {backend}", flush=True)
    if not selected or len(selected) != len(rows):
        print(f"Expected only executed {prefix}* bodies on {backend}, got {len(selected)} of {len(rows)}", flush=True)
        return False
    return result.returncode == 0 and not bad


TEST = re.compile(r"^@test\s*\n(?:pub\s+)?fn\s+([a-z_][a-z0-9_]*)\s*\(", re.M)


def exact(compiler, libraries, backend, *flags):
    """Run the named Runner tests; each must execute and pass.

    `--exact NAME` names one law; `--laws-of FILE` names every @test in the Runner file,
    less each `--skip NAME`, so a law added to the file joins without an edit.
    `--test-timeout SECONDS` raises the per-law bound for a law measured over the default 300.
    """
    names, skip, timeout = [], set(), "300"
    pairs = iter(flags)
    for flag in pairs:
        value = next(pairs)
        if flag == "--exact":
            names.append(value)
        elif flag == "--laws-of":
            source = (libraries / "programs" / "runner" / value).read_text()
            found = [f"runner@1/runner/{name}" for name in TEST.findall(source)]
            if not found:
                raise ValueError(f"{value} declares no @test")
            names += found
        elif flag == "--skip":
            skip.add(f"runner@1/runner/{value}")
        elif flag == "--test-timeout":
            timeout = value
        else:
            raise ValueError(f"unknown exact flag {flag!r}")
    if not skip <= set(names):
        raise ValueError(f"skipped laws not in the selection: {sorted(skip - set(names))}")
    names = [name for name in names if name not in skip]
    selectors = [argument for name in names for argument in ("--exact", name)]
    result = run(compiler, libraries, "test", "runner", "--backend", backend, *selectors,
                 "--rerun", "--test-timeout", timeout, "--json")
    if result.stdout:
        print(result.stdout, end="", flush=True)
    try:
        rows = {row["definition"]: row for row in json.loads(result.stdout)["tests"] if row.get("refusal") is not True}
    except (ValueError, KeyError):
        rows = {}
    bad = [name for name in names if rows.get(name, {}).get("source") != "executed"
           or rows.get(name, {}).get("passed") is not True]
    for name in bad:
        print(f"FAIL {name} on {backend}: {'not run' if name not in rows else 'red'}", flush=True)
    return result.returncode == 0 and not bad and set(rows) == set(names)


def main(args):
    verb, *arguments = args
    if verb == "stage":
        source, tree, base, *packages = arguments
        return stage_tree(Path(source), Path(tree), Path(base), packages)
    tree = Path(os.environ["HIRSEL_LAND_TREE"]).resolve(strict=True)
    compiler = tree / "install" / "hirsel"
    with tempfile.TemporaryDirectory(prefix="hirsel-land-", dir=os.environ["XDG_CACHE_HOME"]) as directory:
        libraries = Path(directory) / "libraries"
        # A compiler invocation can resolve a lockfile in its private copy.
        shutil.copytree(tree / "libraries", libraries)
        if verb == "check":
            package, = arguments
            result = run(compiler, libraries, "check", package)
            print(result.stdout, end="", flush=True)
            return result.returncode
        if verb == "witness":
            return int(not witness(compiler, libraries, *arguments))
        if verb == "laws":
            return int(not laws(compiler, libraries, *arguments))
        if verb == "exact":
            return int(not exact(compiler, libraries, *arguments))
        raise ValueError(f"unknown combined-tree action {verb!r}")


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
