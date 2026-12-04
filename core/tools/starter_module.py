#!/usr/bin/env python3
"""Verify an installed Place build and record its peak RSS."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]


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
        usage = work / "usage.json"
        with audit.open("wb") as output:
            build = subprocess.run([ROOT / "tools/capped", "--stats", usage, "--", *command],
                                   cwd=work, env=env, stdout=output)
        if build.returncode:
            print(audit.read_text(), file=sys.stderr)
            raise subprocess.CalledProcessError(build.returncode, command)
        if not (work / "place.mod").stat().st_size or not json.loads(audit.read_text())["result"]["native"]["placement"]["roots"]:
            raise AssertionError(f"{backend} build produced an empty module or placement")
        statistics = json.loads(usage.read_text())
        peak = statistics["max_rss_kib"]
        if type(peak) is not int or peak <= 0:
            raise ValueError("starter build did not return child peak RSS")
        print("STARTER_RSS_REPORT " + json.dumps({
            "backend": backend, "peak_rss_kib": peak, "reservation_kib": reservation_kib,
            "over_reservation": peak > reservation_kib, "capped": statistics,
            "memory_limit_bytes": 2 * 1024**3,
        }), flush=True)
        if backend == "cranelift" and peak > reservation_kib:
            raise AssertionError(f"{backend} starter used {peak} KiB, reserved {reservation_kib} KiB")


if __name__ == "__main__":
    main(sys.argv[1], int(sys.argv[2]))
