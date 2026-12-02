#!/usr/bin/env python3
"""Build the FFI-7 fixture archives and run the lane laws on this host."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import shutil
import signal
import subprocess
import tempfile

PREFIX = "hirsel.ai/ffi_lanes@1"
GRANTS = [f"Foreign={PREFIX}/laws/{kind}" for kind in ("Initial", "Own", "Gate")]
ALL = ("one_thread_for_every_entry", "held_initial_thread_holds_no_worker",
       "lanes_are_outside_the_shared_pool", "queue_order_and_cancellation", "archive_thread_fault",
       "initial_test_has_its_own_process")
MAC = ("one_thread_for_every_entry", "pump_uses_initial_callback")
THREAD_RELEASES = ["lane release 1", "lane release 1", "lane release 2",
                   "lane release 2", "lane release 3", "lane release 3"]


def call(args, *, check=True, env=None):
    result = subprocess.run(args, text=True, capture_output=True, timeout=300, env=env)
    if check and result.returncode:
        raise RuntimeError(f"{result.args}\n{result.stdout}{result.stderr}")
    return result


def build_archives(args, package, env):
    manifest = package / "hirsel.hcfg"
    text = manifest.read_text()
    target = "aarch64-apple-darwin" if platform.system() == "Darwin" else "x86_64-unknown-linux-gnu"
    for module, prefix, source, defines in (
        ("gate", "hfg_", "gate.c", []),
        ("own", "hfo_", "lane.c", ["-DPREFIX=hfo_", "-DINITIAL=0"]),
        ("initial", "hfi_", "lane.c", ["-DPREFIX=hfi_", "-DINITIAL=1"]),
    ):
        header = "gate.h" if module == "gate" else "lane.h"
        header_bytes = subprocess.check_output(
            [args.hirsel, "inspect", package, "--foreign-header", f"{PREFIX}/{module}",
             "--libraries", args.libraries, "--store", package / "store"], env=env)
        (package / header).write_bytes(header_bytes)
        obj = package / f"{module}.o"
        archive = package / f"lib{module}.a"
        subprocess.run([args.cc, "-std=c11", "-O2", "-fPIC", *defines, "-c", package / source,
                        "-o", obj], check=True, env=env)
        subprocess.run([args.ar, "rcs", archive, obj], check=True, env=env)
        sha = hashlib.sha256(archive.read_bytes()).hexdigest()
        pin = f'ArchiveFile(target: "{target}", file: "{archive.name}", sha256: "{sha}")'
        old = f'symbols: "{prefix}",'
        start = text.index(old)
        index = text.index("archives: []", start)
        text = text[:index] + f"archives: [{pin}]" + text[index + len("archives: []"):]
    manifest.write_text(text)


def run(args, package, work, env):
    build_archives(args, package, env)
    common = ["--backend", args.backend, "--runtime", args.runtime, "--cc", args.cc,
              "--libraries", args.libraries, "--source-core", "--source-std",
              "--store", work / "store"]
    def release_image(image, extra, backend):
        # Publish reach and grants first. Assemble exactly that recipe without
        # executing the image or walking it again to write a debug bundle.
        code = work / "code"
        manifest = package / "hirsel.hcfg"
        fixture = manifest.read_text()
        # Only the test cases require an explicit single worker. Recipes
        # resolve their worker count from affinity and the reached lanes.
        manifest.write_text(fixture.replace(", workers: Some(1)", ""))
        try:
            recipe = call([args.hirsel, "build", package, "--backend", backend, *common[2:],
                           "--release", "--emit", "recipe", "--code-store", code,
                           "--json", *extra], env=env)
        finally:
            manifest.write_text(fixture)
        root = json.loads(recipe.stdout)["result"]["recipe"]
        call([args.hirsel, "build", "--release", "--recipe", root, "--code-store", code,
              "--backend", backend, "--runtime", args.runtime, "--cc", args.cc, "-o", image], env=env)

    def tests(case, wanted):
        extra = ["--exact", f"{PREFIX}/tests/{case}"] if len(wanted) == 1 else [
            "--filter", case]
        outputs = work / "outputs"
        result = call([args.hirsel, "test", package, *common, *extra,
                       "--json", "--test-timeout", "20", "--test-outputs", outputs,
                       *[argument for grant in GRANTS for argument in ("--grant", grant)]], env=env)
        rows = json.loads(result.stdout)["tests"]
        observed = {row["definition"].rsplit("/", 1)[-1]: row for row in rows}
        if observed.keys() != set(wanted) or any(row["source"] != "executed" or not row["passed"]
                                                  for row in rows):
            raise AssertionError(rows)
        return (outputs / f"{PREFIX}/tests/{wanted[0]}.stderr").read_text().splitlines()

    laws = () if args.measure_only else args.law or (MAC if platform.system() == "Darwin" else ALL)
    for law in laws:
        if law == "archive_thread_fault":
            image = work / "fault"
            release_image(image, ["--grant", GRANTS[2]], args.backend)
            child = call([image], check=False, env=env)
            if child.returncode != -signal.SIGSEGV or child.stderr:
                raise AssertionError(child)
        elif law == "initial_test_has_its_own_process":
            lines = tests("test_run_", ("test_run_initial", "test_run_other"))
            if lines != THREAD_RELEASES:
                raise AssertionError(lines)
        else:
            lines = tests(law, (law,))
            expected = {"one_thread_for_every_entry": THREAD_RELEASES,
                        "queue_order_and_cancellation": ["lane release 3"]}.get(law, [])
            if lines != expected:
                raise AssertionError(lines)
        print(f"{args.backend}: {law} passed", flush=True)

    if args.measure or args.measure_only:
        image = work / "empty-calls"
        release_image(image, ["--entry", f"{PREFIX}/main/empty_calls",
                              "--grant", GRANTS[0], "--grant", "Stdout", "--grant", "Clock"], "llvm")
        command = [image]
        if platform.system() == "Linux":
            env.update(HIRSEL_MEMORY_LIMIT="2G", HIRSEL_JOBS="1")
            root = args.libraries.parent
            command = ["python3", root / "core/tools/timing_shield.py", "run", "--",
                       "taskset", "-c", "16", root / "tools/capped", image]
        samples = sorted(map(int, call(command, env=env).stdout.splitlines()[1000:]))
        if len(samples) != 9000:
            raise AssertionError(f"expected 9000 measured calls, got {len(samples)}")
        p50, p99 = [samples[math.ceil(q * len(samples)) - 1] / 1000 for q in (0.50, 0.99)]
        print(f"empty pinned call ({len(samples)} samples): p50 {p50:.3f} µs, p99 {p99:.3f} µs",
              flush=True)
        if p99 > 41:
            raise SystemExit("p99 exceeded 41 µs")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for argument in ("hirsel", "libraries", "runtime", "cc", "ar"):
        parser.add_argument(f"--{argument}", type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument("--source", type=Path, default=Path(__file__).parent)
    parser.add_argument("--backend", choices=("cranelift", "llvm"), default="cranelift")
    parser.add_argument("--law", action="append", choices=sorted(set(ALL + MAC)))
    parser.add_argument("--measure", action="store_true", help="use only with a release runtime")
    parser.add_argument("--measure-only", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="ffi-lanes-") as scratch:
        work = Path(scratch)
        package = work / "fixture"
        shutil.copytree(args.source, package, ignore=shutil.ignore_patterns("__pycache__"))
        env = os.environ | {"XDG_CACHE_HOME": str(work / "cache")}
        env["PATH"] = str(args.cc.parent) + os.pathsep + env["PATH"]
        env.pop("LD_LIBRARY_PATH", None)
        run(args, package, work, env)


if __name__ == "__main__":
    main()
