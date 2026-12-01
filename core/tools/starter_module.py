#!/usr/bin/env python3
"""Build a fresh installed Place under the backend's measured RSS reservation."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def main(backend, reservation_kib):
    base = Path(os.environ["HIRSEL_TOOLCHAIN_BASE"]).resolve()
    packages = Path(os.environ["HIRSEL_PLACE_PACKAGES"]).resolve()
    with tempfile.TemporaryDirectory(dir=os.environ.get("HIRSEL_TEST_CACHE_ROOT", "/tmp")) as tmp:
        work = Path(tmp).resolve()
        prefix = work / "install"
        prefix.mkdir()
        subprocess.run(["tar", "-m", "-C", prefix, "-xf", base], check=True)
        for archive in packages.glob("*.hpkg"):
            shutil.copy(archive, prefix / "core-packages" / archive.name)
        env = dict(os.environ, XDG_CACHE_HOME=str(work / "cache"), TMPDIR=str(work),
                   XDG_DATA_HOME=str(work / "data"), HIRSEL_JOBS="1", HIRSEL_MEMORY_LIMIT="2G")
        driver = prefix / "hirsel"
        subprocess.run([driver, "new", "app", "--place"], cwd=work, env=env, check=True)
        audit = work / "audit.json"
        command = [driver, "build", "app", "--locked", "--backend", backend,
                   "--emit", "module", "--json", "-o", "place.mod"]
        with audit.open("wb") as output, subprocess.Popen(command, cwd=work, env=env, stdout=output) as build:
            # wait4 attributes the peak to the build child alone.
            _, status, usage = os.wait4(build.pid, 0)
            build.returncode = os.waitstatus_to_exitcode(status)
        peak = usage.ru_maxrss
        print(f"{backend} starter peak RSS {peak} KiB (reserved {reservation_kib} KiB)", flush=True)
        if build.returncode:
            print(audit.read_text(), file=sys.stderr)
            raise subprocess.CalledProcessError(build.returncode, command)
        if not (work / "place.mod").stat().st_size or not json.loads(audit.read_text())["result"]["native"]["placement"]["roots"]:
            raise AssertionError(f"{backend} build produced an empty module or placement")
        if peak > reservation_kib:
            raise AssertionError(f"{backend} starter used {peak} KiB, reserved {reservation_kib} KiB")


if __name__ == "__main__":
    main(sys.argv[1], int(sys.argv[2]))
