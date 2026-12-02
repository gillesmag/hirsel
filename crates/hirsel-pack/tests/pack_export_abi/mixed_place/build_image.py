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
                   XDG_DATA_HOME=str(work / "data"),
                   XDG_STATE_HOME=str(work / "state"), TMPDIR=str(work),
                   HIRSEL_JOBS="1", HIRSEL_MEMORY_LIMIT="2G")
        prefix = work / "toolchain"
        prefix.mkdir()
        subprocess.run(["tar", "-m", "-C", prefix, "-xf", base], check=True)
        for archive in packages.glob("*.hpkg"):
            shutil.copy(archive, prefix / "core-packages" / archive.name)
        driver = prefix / "hirsel"
        if kind == "starter":
            subprocess.run([driver, "new", "app", "--place"], check=True, cwd=work, env=env)
            source = work / "app" / "main.hirsel"
            # The second release is the first with one registered body edited.
            for module, release, owner in (("place", "release", "local"),
                                           ("next", "next-release", "edited")):
                text = source.read_text()
                if text.count('owner: "local"') != 1:
                    raise RuntimeError("the starter's note owner moved")
                source.write_text(
                    text.replace('owner: "local"', f'owner: "{owner}"'))
                built = subprocess.run([driver, "build", work / "app", "--locked", "--backend",
                                        backend, "--emit", "module", "--json", "--code-store",
                                        output / release, "-o", output / f"{module}.mod"],
                                       cwd=work, env=env, stdout=subprocess.PIPE)
                source.write_text(text)
                if built.returncode:
                    sys.stderr.buffer.write(built.stdout)
                    built.check_returncode()
                (output / f"{module}.json").write_bytes(built.stdout)
            return
        package = work / "mixed"
        package.mkdir()
        for name in ("main.hirsel", "hirsel.hcfg"):
            shutil.copy(fixture / name, package / name)
        subprocess.run([driver, "lock", package], check=True, cwd=work, env=env)
        if kind == "exe":
            subprocess.run([driver, "build", package, "--backend", backend, "--locked", "--grant",
                            "Clock", "--grant", "Random", "--entry", "local/mixed@1/main/main",
                            "-o", output / "place"],
                           check=True, cwd=work, env=env)
            return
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
                                "local/mixed@1/main/main", "--grant", "Clock", "--grant", "Random",
                                "--code-store", output / "release",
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
