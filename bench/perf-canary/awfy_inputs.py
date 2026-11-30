#!/usr/bin/env python3
"""Prepare the selected AWFY and LangArena images with the board recipes."""

import argparse
import json
from pathlib import Path
import shutil
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "bench/awfy"))
import arena
import build


ARENA_ROWS = ("Json::ParseMapping", "Json::Generate", "Base64::Encode", "Matmul::Single",
              "Binarytrees::Arena")


def prepare(suite, compiler, runtime, clang, fixture, out):
    out.mkdir()
    artifacts = {"compiler": str(compiler), "runtime": str(runtime)}
    with tempfile.TemporaryDirectory(prefix=f"prepare-{suite}-", dir=out.parent) as directory:
        work = Path(directory)
        env = build.capped_env(work)
        if suite == "awfy":
            provenance = work / "compiler.json"
            provenance.write_text(json.dumps(artifacts) + "\n")
            args = argparse.Namespace(out=work, artifacts=provenance, upstream=fixture,
                                      env=env, hirsel_entries=["harness"])
            build.hirsel(args, clang=clang, launcher=())
            for name in ("rebench.conf", "benchmarks/JavaScript/json.js"):
                (out / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(fixture / name, out / name)
            names = ("hirsel-harness",)
        else:
            rows = [row for row in json.loads((fixture / "run.js").read_text())
                    if row["name"] in ARENA_ROWS]
            if sorted(row["name"] for row in rows) != sorted(ARENA_ROWS):
                raise ValueError("LangArena config does not contain each selected board workload once")
            arena.build_hirsel(work, artifacts, rows, env, directory_grant=".", clang=clang,
                               launcher=())
            shutil.copyfile(fixture / "run.js", out / "run.js")
            names = sorted({f"{arena.group(row['name'])}-{arena.root_mib(row['name'])}" for row in rows})
        for name in names:
            for path in (work / name, work / f"{name}-build.json"):
                path.rename(out / path.name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", choices=["awfy", "arena"])
    for name in ("compiler", "runtime", "clang", "fixture", "out"):
        parser.add_argument(name, type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    prepare(args.suite, args.compiler, args.runtime, args.clang, args.fixture, args.out)


if __name__ == "__main__":
    main()
