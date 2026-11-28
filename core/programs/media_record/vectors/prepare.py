"""Stage the recorder's tests against the installed toolchain packages."""
import os
from pathlib import Path
import shutil
import subprocess
import sys


def main():
    work = Path(sys.argv[1]).resolve()
    compiler = os.environ.get("HIRSEL", "hirsel")
    vectors = Path(__file__).resolve().parent
    package = vectors.parent
    shutil.rmtree(work, ignore_errors=True)
    target = work / "media_record"
    target.mkdir(parents=True)
    for source in package.glob("*.hirsel"):
        shutil.copyfile(source, target / source.name)
    manifest = target / "hirsel.hcfg"
    shutil.copyfile(package / manifest.name, manifest)
    # The distribution's staging command checks the original authority ceilings
    # against the installed dependency graph before rebinding the path edges.
    installed = subprocess.check_output([compiler, "--stage-toolchain-package", target])
    manifest.write_bytes(installed)
    shutil.copyfile(vectors / "dump.hirsel", target / "dump.hirsel")
    out = work / "out"
    out.mkdir()
    composed = subprocess.check_output([
        compiler, "config", "vector-package", manifest, vectors / "test.hcfg", out,
    ])
    manifest.write_bytes(composed)


if __name__ == "__main__":
    main()
