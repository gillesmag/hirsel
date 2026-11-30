#!/usr/bin/env python3
"""Real-release mode of the installer gate. Run on each native release host."""

import fcntl
from hashlib import file_digest
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
from urllib.parse import quote

sys.dont_write_bytecode = True

from upgrade_apply import A, B, C, asset_path, public_version, receipt
from upgrade_read import ASSET_PREFIX, ASSETS, ORIGIN, ReleaseProxy, openssl_ca, serving, snapshot, sums_path
from synthetic_releases import TARGETS, write_release


def qualify_release(tag, release, baseline, legacy):
    """Qualify the published installer bytes against two real host toolchains."""
    system, machine = platform.system(), platform.machine()
    target = {("Linux", "x86_64"): TARGETS[0], ("Darwin", "arm64"): TARGETS[1]}[system, machine]
    baseline_tag, legacy_tag = baseline.name, legacy.name
    before_version, selected = baseline_tag[1:], tag[1:]
    worker = release / f"hirsel-install-{target}"
    installer = release / "install.sh"
    shell = "/bin/sh" if system == "Darwin" else "dash"

    def digest(path):
        with path.open("rb") as stream:
            return file_digest(stream, "sha256").hexdigest()

    def stage(directory, pin):
        archive = directory / f"hirsel-{pin}-{target}.tar.gz"
        manifest = (directory / "SHA256SUMS").read_bytes()
        row = [line.split()[0].decode() for line in manifest.splitlines()
               if line.split()[-1].lstrip(b"*").decode() == archive.name]
        assert row == [digest(archive)], (archive, row)
        expanded = members = 0
        with tarfile.open(archive, "r|gz") as contents:
            for member in contents:
                if member.isfile():
                    assert member.size <= 1 << 30, member.name
                    expanded += member.size
                members += 1
        assert archive.stat().st_size <= 2 << 30 and expanded <= 8 << 30 and members <= 500_000
        print(json.dumps(dict(tag=pin, target=target, bytes=archive.stat().st_size,
                              expanded_bytes=expanded, members=members, sha256=row[0])), flush=True)
        return archive, manifest, row[0]

    old_archive, old_sums, old_sha = stage(baseline, baseline_tag)
    new_archive, new_sums, new_sha = stage(release, tag)
    legacy_archive, legacy_sums, legacy_sha = stage(legacy, legacy_tag)
    old_installer = legacy / "install.sh"
    assert f"{digest(old_installer)}  install.sh".encode() in legacy_sums.splitlines()
    print(json.dumps(dict(host=f"{system}/{machine}", worker_sha256=digest(worker),
                          worker_bytes=worker.stat().st_size, installer_sha256=digest(installer))), flush=True)

    with tempfile.TemporaryDirectory(prefix="hirsel-real-upgrade-") as directory:
        root = Path(directory).resolve()
        home = root / "home"
        home.mkdir()
        private_path = root / "bin"
        private_path.mkdir()
        pacman_log = root / "pacman.log"
        pacman = private_path / "pacman"
        pacman.write_text(f'#!/bin/sh\nprintf probe >> "{pacman_log}"\nexit 1\n')
        pacman.chmod(0o700)
        environment = dict(HOME=str(home), PATH="/usr/bin:/bin", LC_ALL="C", SHELL="/bin/bash", TMPDIR=str(root))
        proxy = ReleaseProxy(openssl_ca(root))
        proxy_env = dict(HTTPS_PROXY=proxy.url, https_proxy=proxy.url, SSL_CERT_FILE=str(root / "ca.pem"),
                         NO_PROXY="", no_proxy="")
        worker_path = ASSET_PREFIX + quote(tag, safe="") + "/" + worker.name
        proxy.response(ASSETS, worker_path, worker)
        for version, archive, sums in ((before_version, old_archive, old_sums), (selected, new_archive, new_sums)):
            proxy.response(ASSETS, sums_path(version), sums)
            proxy.response(ASSETS, asset_path(version, target), archive)

        def run(*args, code=0, diagnostics=False, directory=root, umask=-1, **env):
            output = subprocess.run([str(arg) for arg in args], cwd=directory, env={**environment, **env},
                                    capture_output=True, timeout=240, text=True, umask=umask)
            print(json.dumps(dict(command=list(map(str, args)), exit=output.returncode,
                                  stdout=output.stdout, stderr=output.stderr)), flush=True)
            assert output.returncode == code, output
            return output.stdout + output.stderr if diagnostics else output.stdout

        def shell_install(path, mirror, pin=None, *args, **env):
            if pin is not None:
                env["HIRSEL_VERSION"] = pin
            return run(shell, path, *args, HIRSEL_DOWNLOAD_BASE=f"file://{mirror}", **env)

        def state(prefix, version, checksum, author):
            assert os.readlink(prefix / "current") == f"versions/{version}"
            assert os.readlink(prefix / "bin/hirsel") == "../current/hirsel"
            current = receipt(prefix, version)
            assert (current["target"], current["archive_sha256"], current["installed_by"]) == (target, checksum, author)
            print(json.dumps(current), flush=True)

        shutil.copyfile(worker, baseline / worker.name)
        shutil.copyfile(worker, legacy / worker.name)
        shell_install(installer, baseline, baseline_tag)
        prefix = home / ".hirsel"
        driver = prefix / "bin/hirsel"
        state(prefix, before_version, old_sha, "install.sh")
        if system == "Darwin":
            startup = run("/bin/bash", "--noprofile", "--norc", "-c",
                          '. "$HOME/.bash_profile"; command -v hirsel')
            assert startup.strip() == str(driver), startup
        original = snapshot(prefix / f"versions/{before_version}")
        old_bytes = (prefix / "current/hirsel").stat().st_size

        def cli(*args, code=0, status, wanted, path="/usr/bin:/bin", image=driver):
            output = run(image, "upgrade", *args, "--json", code=code, PATH=path, **proxy_env)
            result = json.loads(output)
            assert result["exit"] == code and result["result"]["status"] == status
            assert result["result"]["selected"] == wanted, result

        def observe():
            output = subprocess.check_output([driver, "env", "--json"], cwd=root, env=environment)
            data = json.loads(output)
            version = data["version"]
            assert version in (before_version, selected), data
            generation = prefix / "versions" / version
            assert Path(data["installed_root"]) == generation
            runtime = Path(data["runtime"])
            assert runtime.is_relative_to(generation), data
            with runtime.open("rb") as stream:
                assert stream.read(8) == b"!<arch>\n", data
            return version

        selected_sums = [(ORIGIN, "/releases/v1/channels.json"), (ASSETS, sums_path(selected))]
        with serving(proxy):
            stable, preview = "0.4.1", "1.1.0-rc.10"
            demo_sums = {version: write_release(root / f"channel-{version}", version, (target,))
                         for version in (stable, preview)}
            for version, manifest in demo_sums.items():
                proxy.response(ASSETS, sums_path(version), manifest)
            curl_env = {**proxy_env, "CURL_CA_BUNDLE": proxy_env["SSL_CERT_FILE"]}
            worker_request = [(ASSETS, worker_path)]
            discovery = worker_request + [(ORIGIN, "/releases/v1/channels.json")]
            proxy.catalog(stable, preview, demo_sums)
            assert f"selected {stable}" in run(shell, installer, "--check", **curl_env)
            proxy.take_requests(discovery + [(ASSETS, sums_path(stable))])
            assert f"{preview} is available" in run(shell, installer, "--check", "--channel", "latest", code=1, **curl_env)
            proxy.take_requests(discovery + [(ASSETS, sums_path(preview))])
            proxy.response(ORIGIN, "/releases/v1/channels.json", status=503)
            assert "available" in run(shell, installer, "--check", code=1, HIRSEL_VERSION=tag, **curl_env)
            proxy.take_requests(worker_request + [(ASSETS, sums_path(selected))])
            proxy.response(ASSETS, worker_path, status=302, location="http://127.0.0.1/refused")
            assert "cannot download pinned bootstrap worker" in run(
                shell, installer, "--check", code=1, diagnostics=True, **curl_env)
            proxy.take_requests(worker_request)
            proxy.response(ASSETS, worker_path, worker)
            stable_pointer = None if "-" in selected.split("+", 1)[0] else selected
            proxy.catalog(stable_pointer, selected, {selected: new_sums})

            # The worker is the supported updater for the historical driver.
            assert f"{selected} is available" in run(shell, installer, "--check", code=1, **curl_env)
            proxy.take_requests(worker_request + selected_sums)
            plan = run(shell, installer, "--dry-run", **curl_env)
            assert f"Would install Hirsel {selected}" in plan and f"sha256 {new_sha}" in plan
            proxy.take_requests(worker_request + selected_sums)
            assert snapshot(prefix / f"versions/{before_version}") == original
            assert observe() == before_version

            stop = threading.Event()
            seen, failures = set(), []
            def read_while_applying():
                try:
                    while not stop.is_set():
                        seen.add(observe())
                        stop.wait(0.2)
                except Exception as error:
                    failures.append(error)

            reader = threading.Thread(target=read_while_applying)
            reader.start()
            try:
                assert f"Upgraded Hirsel {before_version} to {selected}." in run(
                    shell, installer, **curl_env)
            finally:
                stop.set()
                reader.join()
            assert not failures and before_version in seen, (failures, seen)
            proxy.take_requests(worker_request + selected_sums + [(ASSETS, asset_path(selected, target))])
            assert observe() == selected
            state(prefix, selected, new_sha, "install.sh")
            assert snapshot(prefix / f"versions/{before_version}") == original
            old_driver = prefix / "versions" / before_version / "hirsel"
            run(old_driver, "new", "retained-toolchain")
            project = root / "retained-toolchain"
            run(old_driver, "build", "--backend", "llvm", "-o", "old-program", directory=project)
            run(project / "old-program")

            candidate = prefix / f"versions/{selected}"
            new_bytes = (candidate / "hirsel").stat().st_size
            print(json.dumps(dict(old_driver_bytes=old_bytes, new_driver_bytes=new_bytes,
                                  delta_bytes=new_bytes - old_bytes)), flush=True)
            run("/usr/bin/time", "-l" if system == "Darwin" else "-v", driver, "--version")
            report = run(driver, "fleet", "sim", "--seed", "1", "--hosts", "10",
                         "--rounds", "1", "--json")
            json.loads(report)
            if system == "Darwin":
                run("codesign", "--verify", "--strict", candidate / "hirsel",
                    candidate / "libexec/hirsel/fleet_sim", worker)
                run("otool", "-L", candidate / "hirsel", candidate / "libexec/hirsel/fleet_sim", worker)
                assert "APFS" in run("/usr/sbin/diskutil", "info", "/")
                policy = subprocess.run(["/usr/sbin/spctl", "--status"], cwd=root, env=environment,
                                        capture_output=True, text=True, check=True)
                assert "assessments enabled" in policy.stdout + policy.stderr, policy
                def quarantine(path):
                    run("xattr", "-w", "com.apple.quarantine", "0081;00000000;HirselReleaseQualification;", path)
                    run("xattr", "-p", "com.apple.quarantine", path)

                browser = root / "browser"
                browser.mkdir()
                download = browser / new_archive.name
                shutil.copyfile(new_archive, download)
                quarantine(download)
                extracted = browser / "extracted"
                extracted.mkdir()
                run("tar", "-xzf", download, "-C", extracted)
                acquired_driver = extracted / "hirsel"
                quarantine(acquired_driver)
                quarantine(extracted / "bin/ld.lld")
                run("codesign", "--verify", "--strict", acquired_driver)
                quarantined = browser / worker.name
                shutil.copyfile(worker, quarantined)
                quarantined.chmod(0o700)
                quarantine(quarantined)
                for image, arguments in (
                    (acquired_driver, ["--version"]),
                    (quarantined, ["prepare", "--dir", root, "--prefix", prefix,
                                   "--check", "--version", tag, "--asset-base", f"file://{release}"]),
                ):
                    for command in (["/usr/sbin/spctl", "--assess", "--type", "execute", "--verbose=4", image],
                                    [image, *arguments]):
                        name = list(map(str, command))
                        try:
                            result = subprocess.run(command, cwd=root, env=environment, text=True,
                                                    capture_output=True, timeout=60)
                        except PermissionError as error:
                            assert command[0] == image, error
                            print(json.dumps(dict(gatekeeper=name, errno=error.errno, diagnostic=str(error))),
                                  flush=True)
                        else:
                            print(json.dumps(dict(gatekeeper=name, exit=result.returncode,
                                                  stdout=result.stdout, stderr=result.stderr)), flush=True)
                            if command[0] == image:
                                assert result.returncode <= 0, result
                                if result.returncode == 0:
                                    expected = (f"hirsel {selected}" if image == acquired_driver
                                                else f"Hirsel {selected} is up to date.")
                                    assert result.stdout.splitlines()[0] == expected, result
                        assert observe() == selected
                shutil.rmtree(browser)
            else:
                run("readelf", "-dW", candidate / "hirsel", candidate / "libexec/hirsel/fleet_sim", worker)

            cli(status="current", wanted=selected, path=f"{private_path}:/usr/bin:/bin")
            proxy.take_requests(selected_sums)
            if system == "Linux" and not Path("/var/lib/pacman/local").is_dir():
                assert not pacman_log.exists(), "non-Arch upgrade ran pacman"
            old_manifest_request = [(ASSETS, sums_path(before_version))]
            cli("--check", "--version", baseline_tag, code=1, status="available", wanted=before_version)
            proxy.take_requests(old_manifest_request)
            cli("--dry-run", "--version", baseline_tag, status="planned", wanted=before_version)
            proxy.take_requests(old_manifest_request)
            cli("--version", baseline_tag, status="downgraded", wanted=before_version)
            proxy.take_requests([(ASSETS, sums_path(before_version)), (ASSETS, asset_path(before_version, target))])
            state(prefix, before_version, old_sha, "install.sh")
            assert snapshot(prefix / f"versions/{before_version}") == original

            keg = root / "brew/Cellar/hirsel/1.2.3"
            keg.mkdir(parents=True)
            shutil.copyfile(candidate / "hirsel", keg / "hirsel")
            (keg / "hirsel").chmod(0o700)
            (keg / "lib").symlink_to(candidate / "lib", target_is_directory=True)
            (keg / "hirsel-core-toolchain.json").symlink_to(candidate / "hirsel-core-toolchain.json")
            (keg / "INSTALL_RECEIPT.json").write_text(json.dumps(dict(source=dict(
                path="/opt/homebrew/Formula/hirsel.rb", tap="hirsel-lang/tools", versions=dict(stable="1.2.3")))))
            refused = run(keg / "hirsel", "upgrade", "--check", "--json", code=1, **proxy_env)
            answer = json.loads(refused)
            assert answer["error"]["code"] == "ExternallyManaged", refused
            assert answer["next"] == ["brew upgrade hirsel-lang/tools/hirsel"], refused
            proxy.take_requests([])

            other_home = root / "manager-home"
            other_home.mkdir()
            manager_env = {**curl_env, "HOME": str(other_home), "PATH": f"{keg}:/usr/bin:/bin"}
            refused = run(shell, installer, "--check", code=1, diagnostics=True, **manager_env)
            assert "brew upgrade hirsel-lang/tools/hirsel" in refused, refused
            proxy.take_requests(worker_request)
            assert not (other_home / ".hirsel").exists()
            available = run(shell, installer, "--check", code=1,
                            HIRSEL_INSTALL_DIR=str(other_home / "separate"), **manager_env)
            assert f"{selected} is available" in available, available
            proxy.take_requests(worker_request + selected_sums)
            assert not (other_home / "separate").exists()

        shell_install(installer, legacy, legacy_tag, "--no-modify-path")
        assert public_version(prefix) == legacy_tag[1:]
        shell_install(installer, baseline, baseline_tag)
        state(prefix, before_version, old_sha, "install.sh")
        with (prefix / ".install/lock").open("rb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            shell_install(installer, release, None, "--uninstall", "--quiesced", code=75)
        state(prefix, before_version, old_sha, "install.sh")
        shell_install(installer, release, None, "--uninstall", "--quiesced")
        assert not driver.exists() and not (prefix / "current").exists()

        legacy_home = root / "legacy home"
        legacy_home.mkdir()
        legacy_prefix = legacy_home / ".hirsel"
        old_env = dict(HOME=str(legacy_home), HIRSEL_INSTALL_DIR=str(legacy_prefix))
        # The v0 shell lets tar inherit the user's mode mask.
        shell_install(old_installer, legacy, legacy_tag, "--no-modify-path", umask=0o022, **old_env)
        legacy_generation = legacy_prefix / "versions" / legacy_tag[1:]
        legacy_driver = legacy_generation / "hirsel"
        archive_offline = legacy_archive.with_suffix(".offline")
        legacy_archive.rename(archive_offline)
        try:
            shell_install(installer, legacy, legacy_tag, "--check", code=1, **old_env)
        finally:
            archive_offline.rename(legacy_archive)
        assert not (legacy_generation / "install-receipt.json").exists()
        assert not (legacy_prefix / ".install").exists()
        original_legacy = snapshot(legacy_generation)

        unknown = legacy_generation / "local-user-file"
        unknown.write_text("local data")
        shell_install(installer, legacy, legacy_tag, code=1, **old_env)
        assert unknown.read_text() == "local data"
        assert not (legacy_generation / "install-receipt.json").exists()
        assert public_version(legacy_prefix) == legacy_tag[1:]
        unknown.unlink()
        assert snapshot(legacy_generation) == original_legacy

        saved_image = root / "saved-legacy-hirsel"
        called = root / "unverified-hirsel-executed"
        legacy_driver.rename(saved_image)
        legacy_driver.write_text(f'#!/bin/sh\n: > "{called}"\nexit 1\n')
        legacy_driver.chmod(0o755)
        try:
            shell_install(installer, legacy, legacy_tag, code=1, **old_env)
            assert not called.exists()
            assert not (legacy_generation / "install-receipt.json").exists()
        finally:
            saved_image.replace(legacy_driver)
        assert public_version(legacy_prefix) == legacy_tag[1:]
        shell_install(installer, legacy, legacy_tag, **old_env)
        state(legacy_prefix, legacy_tag[1:], legacy_sha, "install.sh")
        assert digest(legacy_driver) == original_legacy["hirsel"][2]
        assert {name: entry for name, entry in snapshot(legacy_generation).items()
                if name != "install-receipt.json"} == original_legacy
        shell_install(installer, legacy, None, "--uninstall", "--quiesced", **old_env)

        startup = home / (".bash_profile" if system == "Darwin" else ".bashrc")
        startup.write_bytes(b"# user startup file\n")
        ci_path = root / "job-path"
        ci_path.write_bytes(b"/usr/bin\n")
        for version in (A, B, C):
            mirror = root / version
            write_release(mirror, version, (target,))
            shutil.copyfile(worker, mirror / worker.name)
            shell_install(installer, mirror, "v" + version, "--no-modify-path", GITHUB_PATH=str(ci_path))
        assert startup.read_bytes() == b"# user startup file\n" and ci_path.read_bytes() == b"/usr/bin\n"
        oldest = prefix / f"versions/{A}"
        unreceipted = prefix / "versions/0.9.0"
        unreceipted.mkdir()
        marker = unreceipted / "keep"
        marker.write_text("user-owned")
        changed = oldest / "core-packages/synthetic.txt"
        was = changed.read_bytes()
        changed.write_text("modified locally")
        with (prefix / ".install/lock").open("rb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            shell_install(installer, mirror, None, "--prune", "--quiesced", code=75)
        kept = shell_install(installer, mirror, None, "--prune", "--quiesced", diagnostics=True)
        assert "core-packages/synthetic.txt" in kept
        assert changed.read_text() == "modified locally" and marker.read_text() == "user-owned"
        changed.write_bytes(was)
        shell_install(installer, mirror, None, "--prune", "--quiesced")
        assert not oldest.exists()
        assert (prefix / f"versions/{B}").is_dir() and (prefix / f"versions/{C}").is_dir()
        assert marker.read_text() == "user-owned"
        shell_install(installer, mirror, None, "--uninstall", "--quiesced")
        assert marker.read_text() == "user-owned"
        print(f"Release E2E passed for {target} ({baseline_tag} → {tag} → {baseline_tag})", flush=True)

if __name__ == "__main__":
    qualify_release(sys.argv[1], *[Path(path).resolve(strict=True) for path in sys.argv[2:]])
