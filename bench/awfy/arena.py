#!/usr/bin/env python3
"""Build the LangArena Hirsel groups and obtain one-iteration Rust checksums."""
import argparse
import json
from pathlib import Path
import re
import subprocess

from build import (
    ROOT, capped_env, inputs, llvm_path, native_provenance, release_input_flags, whole_std_image, write_native_report,
)
from langarena import MOVED


def group(name):
    family, task = name.split("::")
    if family == "Etc":
        return re.sub(r"(?<!^)(?=[A-Z])", "_", task).lower()
    return {"CLBG": "clbg"}.get(family, family.lower())


def root_mib(name):
    if name in ("Binarytrees::Arena", "Maze::Generator", "Maze::BFS", "Maze::AStar"):
        return 256
    if group(name) in ("binarytrees", "graph"):
        return 128
    return 64


def group_inputs(module):
    manifest = inputs(ROOT, module)
    # Groups are independent. Only harness and helper are shared LangArena
    # modules. The compiler checks these manifests, including qualified names,
    # so a new application dependency must be included before a build succeeds.
    app = manifest["packages"][-1]
    app["sources"] = [source for source in app["sources"]
                      if source["modules"] in ([module], ["harness"], ["helper"])]
    return manifest


def build_hirsel(out, artifacts, rows, env=None, *, debug_lines=False, directory_grant=None,
                 whole_std=False, clang=None, launcher=(ROOT / "tools/capped",)):
    if env is None:
        env = capped_env(out)
    library_image = None
    for module, mib in sorted({(group(row["name"]), root_mib(row["name"])) for row in rows
                               if row["name"] not in MOVED}):
        print(f"building {module} at {mib} MiB", flush=True)
        binary = out / f"{module}-{mib}"
        manifest = out / f"{binary.name}-inputs.json"
        manifest_inputs = group_inputs(module)
        manifest.write_text(json.dumps(manifest_inputs))
        if whole_std and library_image is None:
            library_image = whole_std_image(out, manifest_inputs, artifacts, env)
        task_grant = ("--grant", "Tasks") if module == "matmul" else ()
        command = [
            artifacts["compiler"], "build",
            *release_input_flags(manifest, library_image), "--entry", f"langarena@1/{module}/main",
            "--store", out / "store", "--backend", "llvm", "--release",
            "--runtime", artifacts["runtime"], "--cc", clang or llvm_path() / "bin/clang",
            "--dir", out if directory_grant is None else directory_grant,
            "--grant", "Stdout", *task_grant, '--set', f"build.root_limit={mib << 20}",
            "--json", "-o", binary,
        ]
        if debug_lines:
            command += ["--debug-lines", "on"]
        provenance = native_provenance(command, manifest)
        result = subprocess.run([*launcher, *command], env=env,
                                stdout=subprocess.PIPE)
        if result.returncode:
            binary.with_name(f"{binary.name}-build.json").write_bytes(result.stdout)
            result.check_returncode()
        write_native_report(binary, result.stdout, provenance)


def oracle(out, binary, rows):
    # Running once against a sentinel exposes the unmodified Rust checksum.
    # Confirm the resulting checksum in all three binaries during sampling.
    fixture = out / "one-iteration.json"
    fixture.write_text(json.dumps(rows))
    for row in rows:
        name = row["name"]
        result = subprocess.run([ROOT / "tools/capped", binary, fixture, name],
                                cwd=out, env=capped_env(out), capture_output=True, text=True)
        prefix = re.escape(name)
        observed = re.search(rf"^{prefix}: ERR\[actual=(\d+), expected=0\]", result.stdout, re.M)
        zero = re.search(rf"^{prefix}: OK in ", result.stdout, re.M)
        if observed and result.returncode == 1:
            row["checksum"] = int(observed[1])
        elif not (zero and result.returncode == 0):
            raise ValueError(f"{name}: no Rust oracle\n{result.stdout}{result.stderr}")
    fixture.write_text(json.dumps(rows) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    parser.add_argument("--config", type=Path, required=True, help="unchanged upstream run.js")
    parser.add_argument("--artifacts", type=Path)
    parser.add_argument("--whole-std", action="store_true", help="build and use an explicit image of the manifest's std")
    parser.add_argument("--rust", type=Path)
    parser.add_argument("--debug-lines", action="store_true")
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    rows = [dict(row, iterations=1, warmup_iterations=0, checksum=0)
            for row in json.loads(args.config.read_text()) if row["name"] not in MOVED]
    if args.artifacts:
        build_hirsel(out, json.loads(args.artifacts.read_text()), rows,
                     debug_lines=args.debug_lines, whole_std=args.whole_std)
    if args.rust:
        oracle(out, args.rust.resolve(), rows)


if __name__ == "__main__":
    main()
