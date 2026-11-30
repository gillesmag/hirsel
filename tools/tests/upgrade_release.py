#!/usr/bin/env python3
"""Real-release mode of the installer gate. Run on each native release host.

The release is still unsigned, so the rendered installer and the launcher run
under the staged candidate (`tools/toolchain-dist/candidate`). The old
prefixes come from the published installers that wrote those layouts.
"""
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True

from upgrade_read import snapshot


def qualify_release(tag, release, candidate, recorded, unrecorded):
    system = platform.system()
    target = {("Linux", "x86_64"): "x86_64-unknown-linux-gnu",
              ("Darwin", "arm64"): "aarch64-apple-darwin"}[system, platform.machine()]
    shell = "/bin/sh" if system == "Darwin" else "dash"
    staged = candidate / "release"
    installer, worker = staged / "install.sh", staged / f"hirsel-install-{target}"
    image = (release / f"hirsel-launcher-{target}").read_bytes()
    reported = "hirsel " + tag[1:]

    with tempfile.TemporaryDirectory(prefix="hirsel-real-upgrade-") as directory:
        root = Path(directory).resolve()
        home = root / "home"
        home.mkdir()
        environment = dict(HOME=str(home), PATH="/usr/bin:/bin", LC_ALL="C", SHELL="/bin/bash",
                           TMPDIR=str(root), HIRSEL_CANDIDATE=str(candidate))

        def run(*args, code=0, umask=-1, **env):
            output = subprocess.run([str(arg) for arg in args], cwd=root, env={**environment, **env},
                                    capture_output=True, timeout=600, text=True, umask=umask)
            print(json.dumps(dict(command=list(map(str, args)), exit=output.returncode,
                                  stdout=output.stdout, stderr=output.stderr)), flush=True)
            assert output.returncode == code, output
            return output

        def script(path, mirror, pin, *args, **env):
            return run(shell, path, *args, HIRSEL_VERSION=pin, HIRSEL_DOWNLOAD_BASE=f"file://{mirror}", **env)

        def launched(prefix):
            return run(candidate / "bin/hirsel", "--version", HIRSEL_HOME=str(prefix)).stdout.splitlines()[0]

        def on_launcher(prefix):
            public = prefix / "bin/hirsel"
            assert public.read_bytes() == image and not (prefix / "current").is_symlink()
            assert launched(prefix) == reported

        # A fresh home ends with the signed launcher on PATH running the compiler
        # its record binds. The production root must refuse the same prefix.
        script(installer, staged, tag)
        prefix = home / ".hirsel"
        on_launcher(prefix)
        found = run(shell, "-c", '. "$HOME/.hirsel/env"; command -v hirsel').stdout.strip()
        assert found == str(prefix / "bin/hirsel"), found
        refused = run(prefix / "bin/hirsel", "--version", code=1, HIRSEL_OFFLINE="1")
        assert "unauthorized signer" in refused.stderr, refused
        script(installer, staged, tag, "--check")

        # The last release of the `current`-link installer moves in one step.
        old = root / "recorded prefix"
        script(recorded / "install.sh", recorded, recorded.name, "--no-modify-path",
               HIRSEL_INSTALL_DIR=str(old), HIRSEL_CANDIDATE="")
        assert os.readlink(old / "bin/hirsel") == "../current/hirsel"
        script(installer, staged, tag, "--no-modify-path", HIRSEL_INSTALL_DIR=str(old))
        on_launcher(old)
        run(shell, installer, "--prune", "--quiesced", HIRSEL_DOWNLOAD_BASE=f"file://{staged}",
            HIRSEL_INSTALL_DIR=str(old))
        assert not (old / "versions").exists()
        on_launcher(old)

        # A prefix from before installer records is refused with the command
        # that installs beside it, and keeps working.
        bare = root / "unrecorded prefix"
        script(unrecorded / "install.sh", unrecorded, unrecorded.name, "--no-modify-path", umask=0o022,
               HIRSEL_INSTALL_DIR=str(bare), HIRSEL_CANDIDATE="")
        before = snapshot(bare)
        refused = script(installer, staged, tag, "--no-modify-path", code=1, HIRSEL_INSTALL_DIR=str(bare))
        assert ("next curl -fsSL https://hirsel.ai/install.sh | "
                f"env HIRSEL_INSTALL_DIR='{bare}-hirsel' sh") in refused.stderr.splitlines(), refused
        assert snapshot(bare) == before
        line = run(bare / "bin/hirsel", "--version").stdout.splitlines()[0]
        assert line == "hirsel " + unrecorded.name[1:], line

        run(shell, installer, "--uninstall", "--quiesced", HIRSEL_DOWNLOAD_BASE=f"file://{staged}")
        assert not (prefix / "bin/hirsel").exists()
        assert worker.is_file()
    print(f"{tag} qualified on {target} through the launcher.")


if __name__ == "__main__":
    qualify_release(sys.argv[1], *(Path(arg).resolve() for arg in sys.argv[2:6]))
