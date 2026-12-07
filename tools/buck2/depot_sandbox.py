"""Run a Depot leaf with only its Buck inputs, system runtime, mirror and private scratch."""
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


def main(config, manifest, launcher, harness, *args):
    root = Path.cwd()
    mirror = Path(config).parent
    target = os.environ.get("TEST_TARGET", "").removeprefix("root")
    inputs = [launcher, harness, *json.loads(Path(manifest).read_text())]
    command = ["/usr/bin/bwrap", "--unshare-all", "--unshare-user", "--die-with-parent", "--new-session",
               "--cap-drop", "ALL", "--disable-userns", "--proc", "/proc", "--dev", "/dev",
               "--dir", "/work", "--chdir", "/work"]
    for path in ("/usr/bin", "/usr/lib", "/usr/lib64", "/usr/share", "/etc/alternatives", "/bin", "/lib", "/lib64"):
        runtime = Path(path)
        if runtime.is_symlink():
            command.extend(["--symlink", os.readlink(runtime), path])
        elif runtime.is_dir():
            command.extend(["--ro-bind", path, path])
    for name in sorted(set(inputs)):
        path = Path(name)
        source = path.resolve(strict=True)
        if path.is_absolute() or ".." in path.parts or root not in source.parents:
            raise ValueError(f"invalid project-relative Depot input: {name}")
        command.extend(["--ro-bind", str(source), str(Path("/work") / path)])
    env = {k: os.environ[k] for k in os.environ["HIRSEL_TEST_ACTION_ENV"].split() if k in os.environ}
    env.pop("HIRSEL_DEPOT_CONFIG", None)
    env.update(PATH="/usr/bin:/bin", TMPDIR="/tmp", HOME="/tmp/home")
    if "HIRSEL_TEST_FILTER_CASES" in os.environ:
        env["HIRSEL_TEST_FILTER_CASES"] = os.environ["HIRSEL_TEST_FILTER_CASES"]
    if target not in os.environ.get("HIRSEL_TEST_DEPOT_SPOT_CHECKS", "").split():
        command.extend(["--ro-bind", config, "/run/hirsel-test-depot/trust.hcfg",
                        "--ro-bind", str(mirror / "depot"), "/run/hirsel-test-depot/depot"])
        env["HIRSEL_DEPOT_CONFIG"] = "/run/hirsel-test-depot/trust.hcfg"
    command.append("--clearenv")
    for name, value in env.items():
        command.extend(["--setenv", name, value])
    # The launcher needs disk-backed cache scratch. No other host directory is writable.
    with TemporaryDirectory(prefix="hirsel-depot-", dir="/var/tmp" if os.access("/var/tmp", os.W_OK) else "/tmp") as work:
        return subprocess.run([*command, "--bind", work, "/tmp", "--dir", "/tmp/home",
                               "--dir", str(Path("/work") / env["HIRSEL_TEST_CWD"]),
                               "--", "/bin/sh", launcher, harness, *args],
                              env={"PATH": "/usr/bin:/bin"}, stdin=subprocess.DEVNULL).returncode


if __name__ == "__main__":
    try:
        sys.exit(main(*sys.argv[1:]))
    except (OSError, ValueError, KeyError) as error:
        sys.exit(f"cannot confine Depot action: {error}")
