"""Build the independent, cold Serve references for the retained-link laws."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def source(original, edit):
    if edit == 0:
        return original
    anchor = "fn compute(take x: u64) -> Result[u64, Capacity] {\n    Ok(x)"
    if original.count(anchor) != 1:
        raise ValueError("the compute edit site moved")
    prefix = ""
    if edit == 6:
        # Move every unchanged function so retained units must refresh their sites.
        prefix = "fn specialize[T: send](take x: T) -> T { take x }\n\n"
        expression = "specialize(x)"
    elif edit == 7:
        expression = "x * 3u64 + x / 7u64 + x % 5u64 + x * x + x / 3u64"
    else:
        expression = f"x + {edit}u64"
    return prefix + original.replace(anchor, anchor.replace("Ok(x)", f"Ok({expression})"))


def build(arm, part, output, core, base, packages=None):
    with tempfile.TemporaryDirectory(dir=os.environ["BUCK_SCRATCH_PATH"]) as scratch:
        work = Path(scratch).resolve()
        output.mkdir(exist_ok=True)
        env = dict(os.environ, XDG_CACHE_HOME=str(work / "cache"),
                   XDG_DATA_HOME=str(work / "data"), XDG_STATE_HOME=str(work / "state"),
                   TMPDIR=str(work), HIRSEL_JOBS="1", HIRSEL_MEMORY_LIMIT="2G")
        if part == "prepare":
            prefix = output / "toolchain"
            prefix.mkdir()
            subprocess.run(["tar", "-m", "-C", prefix, "-xf", base], check=True)
            for name in ("claim_rule", "store", "runner"):
                shutil.copy(packages / f"{name}-1.hpkg", prefix / "core-packages")
            with (output / "prepared").open("wb") as digest:
                subprocess.run([prefix / "hirsel", "prepare-libraries", prefix,
                                "x86_64-unknown-linux-gnu", core if arm == "source" else "installed",
                                "runner", "store"], env=env, cwd=work, stdout=digest, check=True)
            return

        driver = base / "toolchain" / "hirsel"
        fixture = Path(__file__).parent
        package = work / "mixed"
        package.mkdir()
        for name in ("hirsel.hcfg", "main.hirsel"):
            shutil.copyfile(fixture / name, package / name)
        subprocess.run([driver, "lock", package], cwd=work, env=env, check=True)
        original = (package / "main.hirsel").read_text()
        libraries = ["--source-core", "--source-std", "--libraries", core] if arm == "source" else []
        for edit in range(3 * int(part), 3 * int(part) + 3):
            directory = output / str(edit)
            directory.mkdir()
            text = source(original, edit)
            (package / "main.hirsel").write_text(text)
            (directory / "main.hirsel").write_text(text)
            with tempfile.TemporaryDirectory(dir=work) as cache:
                result = subprocess.run(
                    [driver, "build", package, "--locked", "--backend", "cranelift",
                     "--emit", "module", "--entry", "local/mixed@1/main/main",
                     "-o", directory / "place.mod", "--code-store", directory / "release", *libraries],
                    cwd=work, env=dict(env, XDG_CACHE_HOME=cache, HIRSEL_TRACE_REQUEST_PHASES="1"),
                    stderr=subprocess.PIPE)
                if result.returncode:
                    sys.stderr.buffer.write(result.stderr)
                    result.check_returncode()
                (directory / "trace").write_bytes(result.stderr)


if __name__ == "__main__":
    build(*sys.argv[1:3], *(Path(arg).resolve() for arg in sys.argv[3:]))
