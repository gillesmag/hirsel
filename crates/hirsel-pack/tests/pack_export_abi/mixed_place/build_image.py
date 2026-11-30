"""Prepare one native input for the mixed Place registration law on Kiln."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


CALLERS = (
    "schema_word", "exercise_compute", "exercise_granted", "exercise_transact",
    "exercise_fenced", "exercise_query", "exercise_durable_body", "exercise_trigger",
    "exercise_transact_attempt",
)


def caller_selection(name):
    definition = {
        "package": {"name": "local/mixed", "version": "1"},
        "modules": ["main"],
        "name": name,
    }
    return {"definition": definition, "arguments": [], "dictionaries": []}


def build(backend, kind, output, base, packages):
    fixture = Path(__file__).parent
    output.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=os.environ["BUCK_SCRATCH_PATH"]) as scratch:
        work = Path(scratch).resolve()
        env = dict(os.environ, XDG_CACHE_HOME=str(work / "cache"),
                   XDG_DATA_HOME=str(work / "data"), TMPDIR=str(work),
                   HIRSEL_JOBS="1", HIRSEL_MEMORY_LIMIT="2G")
        prefix = work / "toolchain"
        prefix.mkdir()
        subprocess.run(["tar", "-m", "-C", prefix, "-xf", base], check=True)
        for name in ("store-1.hpkg", "runner-1.hpkg"):
            shutil.copy(packages / name, prefix / "core-packages" / name)
        package = work / "mixed"
        package.mkdir()
        for name in ("main.hirsel", "hirsel.hcfg"):
            shutil.copy(fixture / name, package / name)
        driver = prefix / "hirsel"
        subprocess.run([driver, "lock", package], check=True, cwd=work, env=env)
        options = [package, "--backend", backend, "--emit", "module"]
        if kind == "callers":
            rows = "".join(json.dumps(caller_selection(name)) + "\n" for name in CALLERS)
            target = output / "callers.mod"
            subprocess.run([driver, "__build-module", *options, "-o", target],
                           check=True, cwd=work, env=env, input=rows, text=True)
            if not target.is_file():
                raise RuntimeError("mixed Place caller compilation produced no module")
        elif kind == "place":
            with (output / "place.json").open("wb") as audit:
                subprocess.run([driver, "build", *options, "--locked", "--json", "--entry",
                                "local/mixed@1/main/main", "--code-store", output / "release",
                                "-o", output / "place.mod"], check=True, cwd=work, env=env,
                               stdout=audit)
            with (output / "program.json").open("wb") as audit:
                subprocess.run([driver, "build", *options, "--locked", "--json", "--entry",
                                "local/mixed@1/main/program", "-o", output / "program.mod"],
                               check=True, cwd=work, env=env, stdout=audit)
        else:
            raise ValueError(kind)


if __name__ == "__main__":
    build(*sys.argv[1:3], *(Path(arg).resolve() for arg in sys.argv[3:]))
