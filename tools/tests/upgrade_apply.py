#!/usr/bin/env python3
"""Public apply-path laws: `hirsel upgrade` and the private installer worker.

The CLI upgrades a real-driver install through the TLS release fixture. The
synthetic releases it installs cannot upgrade themselves, so later laws drive
the real worker (and its test-only fault twin) with local release directories.
"""
import fcntl
from hashlib import sha256
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
from urllib.parse import quote

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "toolchain-dist/fixtures"))
from upgrade_launcher import signed_launcher_law
from synthetic_releases import RESOURCE, TARGETS, write_release, write_v0_tree
from upgrade_read import (ASSET_PREFIX, ASSETS, ReleaseProxy, make_install, openssl_ca,
                          serving, snapshot, sums_path)

A, B, C, T = "1.0.0", "1.1.0-rc.10", "1.1.0", "2.0.0"
BARRIERS = ("journal", "extract", "receipt", "publish", "commit", "sync", "history", "path")
COMMITTED = BARRIERS[BARRIERS.index("commit"):]


def asset_path(tag, target):
    return ASSET_PREFIX + quote("v" + tag, safe="") + "/" + quote(f"hirsel-v{tag}-{target}.tar.gz")


def visible(prefix):
    """Everything a user or reader can observe; installer scratch is checked separately."""
    return {path: entry for path, entry in snapshot(prefix).items()
            if not path.startswith(".install/inventories")}


def assert_quiet(prefix):
    leftovers = [path.name for path in (prefix / ".install").iterdir()
                 if path.name.startswith(("stage-", "pending", ".")) or path.name.startswith("current-")]
    leftovers += [path.name for path in prefix.iterdir() if path.name.startswith("current-")]
    assert not leftovers, leftovers


def receipt(prefix, version):
    return json.loads((prefix / "versions" / version / "install-receipt.json").read_text())


def history(prefix):
    return json.loads((prefix / ".install/history.json").read_text())


def resource_line(version, target):
    return f"{version} SYNTHETIC Hirsel {version} for {target}\n"


class Fixture:
    def __init__(self, root, worker, fault, target):
        self.root, self.worker, self.fault, self.target = root, worker, fault, target
        self.releases = root / "releases"
        self.work = root / "work"
        self.work.mkdir()
        self.serial = 0

    def release(self, version, name=None, **options):
        directory = self.releases / (name or version)
        if not directory.exists():
            write_release(directory, version, (self.target,), **options)
        return directory

    def env(self, home, **extra):
        env = {"HOME": str(home), "PATH": "/usr/bin:/bin", "LC_ALL": "C", "SHELL": "/bin/bash",
               "TMPDIR": os.environ.get("TMPDIR", "/tmp")}
        env.update(extra)
        return {key: value for key, value in env.items() if value is not None}

    def call(self, verb, *args, home, fault=None, **env):
        executable = self.worker if fault is None else self.fault
        environment = self.env(home, **env)
        if fault is not None:
            environment["HIRSEL_FAULT"] = fault
        return subprocess.run([str(executable), verb, *map(str, args)], env=environment,
                              cwd=self.root, input=b"", capture_output=True, timeout=120)

    def prepare(self, prefix, version, *flags, home, base=None, **env):
        self.serial += 1
        directory = self.work / f"plan-{self.serial}"
        directory.mkdir(mode=0o700)
        base = base or self.release(version)
        destination = ("--prefix", prefix) if prefix is not None else ()
        output = self.call("prepare", "--dir", directory, *destination, "--version", version,
                           "--asset-base", f"file://{base}", *flags, home=home, **env)
        return directory, output

    def install(self, prefix, version, *flags, home, expect=None, **env):
        directory, prepared = self.prepare(prefix, version, *flags, home=home, **env)
        assert prepared.returncode == 0 and not prepared.stderr, prepared
        assert (directory / "ready").exists(), prepared
        applied = self.call("apply", "--dir", directory, home=home, **env)
        assert applied.returncode == 0 and not applied.stderr, applied
        if expect is not None:
            assert applied.stdout.decode() == expect, applied
        return applied.stdout.decode()

    def refused(self, prefix, version, code, error, *, home, base=None, tamper=None, fault=None,
                published=False):
        """A refusal leaves every prior entry byte-identical. A failure after publication
        may only add the complete candidate generation, which the next apply reuses."""
        before = visible(prefix)
        directory, prepared = self.prepare(prefix, version, home=home, base=base)
        if prepared.returncode == 0 and (directory / "ready").exists():
            if tamper:
                tamper(directory)
            prepared = self.call("apply", "--dir", directory, home=home, fault=fault)
        assert prepared.returncode == code, prepared
        assert prepared.stderr.decode().startswith(f"hirsel-install: {error}: "), prepared
        assert b"effect" not in prepared.stderr, prepared
        after = visible(prefix)
        if published:
            generation = f"versions/{version}"
            assert (prefix / generation / "install-receipt.json").exists(), prepared
            after = {path: entry for path, entry in after.items()
                     if path != generation and not path.startswith(generation + "/")}
        assert after == before, sorted(set(after.items()) ^ set(before.items()))
        assert_quiet(prefix)
        return prepared


def public_version(prefix):
    output = subprocess.run([str(prefix / "bin/hirsel"), "--version"], capture_output=True, timeout=30,
                            env={"PATH": "/usr/bin:/bin"})
    assert output.returncode == 0, output
    return output.stdout.decode().splitlines()[0].removeprefix("hirsel ")


def cli_laws(run, proxy, source, root, target, current):
    """CLI apply from a real driver install to a synthetic release."""
    sums = write_release(root / "cli-release", A, (target,))
    archive = (root / "cli-release" / f"hirsel-v{A}-{target}.tar.gz").read_bytes()
    proxy.response(ASSETS, sums_path(A), sums)
    prefix = root / "cli ' prefix"
    tree, _ = make_install(source, prefix, current, target)
    driver = prefix / "bin/hirsel"
    hits = [(ASSETS, sums_path(A)), (ASSETS, asset_path(A, target))]

    def submit(code, error, **env):
        output = run(driver, "upgrade", "--version", A, "--json", **env)
        assert output.returncode == code and not output.stderr, output
        envelope = json.loads(output.stdout)
        assert envelope["contract"] == "submit" and envelope["exit"] == code, envelope
        if error:
            assert envelope["error"]["code"] == error and envelope["outcome"]["effect"] == "none", envelope
        proxy.take_requests(hits)
        return envelope

    before = visible(prefix)
    tampered = bytearray(archive)
    tampered[len(tampered) // 2] ^= 1
    for body, framing in [(bytes(tampered), "length"), (archive, "oversized"), (archive, "truncated")]:
        proxy.response(ASSETS, asset_path(A, target), body, framing=framing)
        submit(1, "IntegrityFailure")
        assert visible(prefix) == before
        assert_quiet(prefix)
    old_tree = snapshot(tree)

    proxy.response(ASSETS, asset_path(A, target), archive)
    envelope = submit(0, None)
    assert envelope["outcome"] == {"kind": "Installed", "effect": "committed"}, envelope
    result = envelope["result"]
    assert (result["status"], result["current"], result["selected"]) == ("upgraded", current, A), result
    assert result["sha256"] == sha256(archive).hexdigest() and result["prefix"] == str(prefix)
    assert public_version(prefix) == A and snapshot(tree) == old_tree
    installed = receipt(prefix, A)
    assert installed["installed_by"] == "hirsel upgrade" and installed["prefix"] == str(prefix)
    assert installed["path"] == {"policy": "no-modify", "status": "skipped"}
    assert history(prefix)["tags"] == {"v" + A: sha256(archive).hexdigest()}
    assert history(prefix)["previous"] == "v" + current
    assert os.readlink(prefix / "current") == f"versions/{A}"
    assert os.readlink(prefix / "current/lib/libLLVM.so") == "libLLVM.so.23"
    assert_quiet(prefix)

    second = root / "second prefix"
    make_install(source, second, current, target)
    output = run(second / "bin/hirsel", "upgrade", "--version", A)
    assert output.returncode == 0 and not output.stderr, output
    assert output.stdout.decode() == f"Upgraded Hirsel {current} to {A}.\n"
    proxy.take_requests(hits)
    assert public_version(second) == A and public_version(prefix) == A


def fresh_laws(fx, home):
    """Fresh managed install, check, dry-run, apply/apply and pinned processes."""
    target = fx.target
    prefix = fx.root / "my 'quoted' hirsel"
    (home / ".bashrc").write_text("# user\n")
    env_file = "'" + str(prefix / "env").replace("'", "'\\''") + "'"
    out = fx.install(prefix, A, home=home)
    assert out == f"Installed Hirsel {A} in {prefix}.\n", out
    assert (home / ".bashrc").read_text() == f"# user\n. {env_file}\n"
    lookup = subprocess.run(["sh", "-c", '. "$1/env"; . "$1/env"; command -v hirsel; echo "$PATH"',
                             "sh", str(prefix)], capture_output=True, env={"PATH": "/usr/bin:/bin"})
    assert lookup.stdout.decode() == f"{prefix}/bin/hirsel\n{prefix}/bin:/usr/bin:/bin\n", lookup
    first = receipt(prefix, A)
    assert first["installed_by"] == "install.sh" and first["path"]["policy"] == "manage"

    directory, check = fx.prepare(prefix, B, "--check", home=home)
    assert (check.returncode, check.stdout.decode()) == (1, f"Hirsel {A} → {B} is available.\n"), check
    directory, dry = fx.prepare(prefix, B, "--dry-run", home=home)
    assert dry.returncode == 0 and dry.stdout.decode().startswith(f"Would install Hirsel {B} (was {A}).\n")
    directory, same = fx.prepare(prefix, A, home=home)
    assert (same.returncode, same.stdout.decode()) == (0, f"Hirsel {A} is up to date.\n"), same
    assert not (directory / "ready").exists()
    fresh_home = fx.root / "fresh check home"
    fresh_home.mkdir()
    _, fresh = fx.prepare(fx.root / "not yet", A, "--check", home=fresh_home)
    assert (fresh.returncode, fresh.stdout.decode()) == (1, f"Hirsel {A} is available to install.\n")
    assert not (fx.root / "not yet").exists()

    fx.install(prefix, B, home=home, expect=f"Upgraded Hirsel {A} to {B}.\n")
    assert (home / ".bashrc").read_text() == f"# user\n. {env_file}\n"
    pinned = subprocess.Popen([str(prefix / "bin/hirsel"), "synthetic-resource", "4"],
                              stdout=subprocess.PIPE, env={"PATH": "/usr/bin:/bin"})
    seen, stop = [], threading.Event()

    def readers():
        while not stop.is_set():
            output = subprocess.run([str(prefix / "bin/hirsel"), "synthetic-resource", "0.02"],
                                    capture_output=True, env={"PATH": "/usr/bin:/bin"})
            seen.append((output.returncode, output.stdout.decode()))
    thread = threading.Thread(target=readers)
    thread.start()
    try:
        fx.install(prefix, C, home=home, expect=f"Upgraded Hirsel {B} to {C}.\n")
        fx.install(prefix, A, home=home, expect=f"Installed Hirsel {A} (was {C}).\n")
    finally:
        stop.set()
        thread.join()
    assert pinned.communicate(timeout=30)[0].decode() == resource_line(B, target)
    allowed = {resource_line(version, target) for version in (B, C, A)}
    assert seen and all(code == 0 and line in allowed for code, line in seen), seen
    assert history(prefix)["tags"].keys() == {"v" + A, "v" + B, "v" + C}
    assert receipt(prefix, A) == first, "a retained generation is reused, not rewritten"
    assert (home / ".bashrc").read_text().count(". ") == 1
    return prefix


def tamper_laws(fx, prefix, home):
    """Tampered archives and releases leave the active install byte-identical."""
    target = fx.target
    other = next(item for item in TARGETS if item != target)

    def flip(directory):
        path = directory / "archive.tar.gz"
        data = bytearray(path.read_bytes())
        data[len(data) // 2] ^= 1
        path.write_bytes(bytes(data))
    fx.refused(prefix, T, 1, "IntegrityFailure", home=home, tamper=flip)
    for name, options, error in [
        ("missing-package", dict(omit=("products/std/SYNTHETIC",)), "IntegrityFailure"),
        ("missing-build", dict(omit=("hirsel-build.json",)), "IntegrityFailure"),
        ("missing-llvm", dict(omit=("lib/libLLVM.so.23",)), None),
        ("wrong-target", dict(reported_target=other), "SmokeFailed"),
        ("wrong-version", dict(reported_version="9.9.9"), "SmokeFailed"),
        ("smoke-failure", dict(smoke_failure=True), "SmokeFailed"),
    ]:
        base = fx.release(T, name, **options)
        if error is None:
            # A dangling internal link is refused at admission or by the loader check.
            _, output = fx.prepare(prefix, T, home=home, base=base)
            directory = fx.work / f"plan-{fx.serial}"
            applied = fx.call("apply", "--dir", directory, home=home)
            assert applied.returncode == 1 and applied.stderr.split(b":")[1].strip() in (
                b"IntegrityFailure", b"SmokeFailed"), applied
            continue
        fx.refused(prefix, T, 1, error, home=home, base=base)
    assert public_version(prefix) == A and "v" + T not in history(prefix)["tags"]


def raw(path, data=b"", kind=tarfile.REGTYPE, link=None, size=None):
    def add(archive):
        info = tarfile.TarInfo(path)
        info.type = kind
        if link is not None:
            info.linkname = link
        info.size = len(data) if size is None else size
        if size is None:
            archive.addfile(info, io.BytesIO(data) if kind == tarfile.REGTYPE else None)
        else:
            archive.fileobj.write(info.tobuf(archive.format, archive.encoding, archive.errors))
    return add


def shape_laws(fx, prefix, home):
    """Archive shapes the extractor must refuse before anything is published."""
    for name, extra, omit in [
        ("absolute", raw("/tmp/hirsel-absolute"), ()),
        ("traversal", raw("../outside"), ()),
        ("collision", raw("hirsel", b"again"), ()),
        ("file-dir-collision", raw("products", b"file"), ()),
        ("reserved", raw(".install/owner.json", b"{}"), ()),
        ("receipt", raw("install-receipt.json", b"{}"), ()),
        ("non-utf8", raw("bad-\udcff-name", b"x"), ()),
        ("escaping-link", raw("lib/escape", kind=tarfile.SYMTYPE, link="../../outside"), ()),
        ("absolute-link", raw("lib/absolute", kind=tarfile.SYMTYPE, link="/etc/passwd"), ()),
        ("over-limit", raw("zz-huge", size=(1 << 30) + 1), ()),
    ]:
        base = fx.release(T, f"shape-{name}", extra=extra, omit=omit)
        fx.refused(prefix, T, 1, "IntegrityFailure", home=home, base=base)

    before = visible(prefix)
    prefix.chmod(0o555)
    try:
        directory, prepared = fx.prepare(prefix, B, home=home)
        applied = fx.call("apply", "--dir", directory, home=home)
    finally:
        prefix.chmod(0o755)
    assert applied.returncode == 75 and applied.stderr.startswith(b"hirsel-install: Filesystem: "), applied
    assert b"effect" not in applied.stderr and visible(prefix) == before
    parent = fx.root / "locked parent"
    parent.mkdir(mode=0o555)
    try:
        _, output = fx.prepare(parent / "hirsel", A, home=home)
        output = fx.call("apply", "--dir", fx.work / f"plan-{fx.serial}", home=home)
    finally:
        parent.chmod(0o755)
    assert output.returncode == 75 and b"Filesystem" in output.stderr, output
    assert list(parent.iterdir()) == []


def large_inventory_law(fx, home):
    prefix = fx.root / "large inventory prefix"
    older, newer = "3.0.0", "3.1.0"
    fx.release(older, inventory_members=5000)
    fx.install(prefix, older, "--no-modify-path", home=home)
    archive = receipt(prefix, older)["archive_sha256"]
    inventory = prefix / ".install/inventories" / (archive + ".json")
    members = inventory.read_bytes()
    assert len(members) > 1024 * 1024
    assert history(prefix)["inventory_sha256"]["v" + older] == sha256(members).hexdigest()

    fx.install(prefix, newer, home=home)
    directory, prepared = fx.prepare(prefix, older, home=home)
    assert prepared.returncode == 0 and (directory / "ready").is_file(), prepared
    inventory.write_bytes(members + b"\n")
    refused = fx.call("apply", "--dir", directory, home=home)
    assert refused.returncode == 1 and b"missing or changed inventory" in refused.stderr, refused
    assert public_version(prefix) == newer
    inventory.write_bytes(members)

    pinned = fx.call("apply", "--dir", directory, home=home)
    assert pinned.returncode == 0 and not pinned.stderr, pinned
    assert pinned.stdout.decode() == f"Installed Hirsel {older} (was {newer}).\n"
    assert public_version(prefix) == older and inventory.read_bytes() == members


def kill_laws(fx):
    """SIGKILL the fault twin after each barrier; the real worker completes or rolls back."""
    for barrier in BARRIERS:
        home = fx.root / f"kill home {barrier}"
        home.mkdir()
        prefix = fx.root / f"kill {barrier}"
        fx.install(prefix, A, home=home)
        directory, prepared = fx.prepare(prefix, B, home=home)
        killed = fx.call("apply", "--dir", directory, home=home, fault=f"kill-after:{barrier}")
        assert killed.returncode == -9, (barrier, killed)
        committed = barrier in COMMITTED
        assert public_version(prefix) == (B if committed else A), barrier
        reader = subprocess.run([str(prefix / "bin/hirsel"), "synthetic-resource"], capture_output=True)
        assert reader.stdout.decode() == resource_line(B if committed else A, fx.target), barrier
        restarted = fx.call("apply", "--dir", directory, home=home)
        assert restarted.returncode == 0 and not restarted.stderr, (barrier, restarted)
        expected = (f"Recovered the interrupted installation of Hirsel {B}.\nHirsel {B} is up to date.\n"
                    if committed else f"Upgraded Hirsel {A} to {B}.\n")
        assert restarted.stdout.decode() == expected, (barrier, restarted)
        assert public_version(prefix) == B and history(prefix)["previous"] == "v" + A
        assert (home / ".bashrc").read_text().count(f"{prefix}/env") == 1, barrier
        assert_quiet(prefix)

    for barrier in ("extract", "commit", "path"):
        home = fx.root / f"fresh kill home {barrier}"
        home.mkdir()
        prefix = fx.root / f"fresh kill {barrier}"
        directory, _ = fx.prepare(prefix, A, home=home)
        killed = fx.call("apply", "--dir", directory, home=home, fault=f"kill-after:{barrier}")
        assert killed.returncode == -9, (barrier, killed)
        restarted = fx.call("apply", "--dir", directory, home=home)
        assert restarted.returncode == 0, (barrier, restarted)
        assert public_version(prefix) == A
        assert (home / ".bashrc").read_text().count(f"{prefix}/env") == 1, barrier
        assert_quiet(prefix)

    home = fx.root / "uninstall kill home"
    home.mkdir()
    prefix = fx.root / "uninstall kill"
    fx.install(prefix, A, home=home)
    killed = fx.call("uninstall", "--quiesced", "--prefix", prefix, home=home, fault="kill-after:commit")
    assert killed.returncode == -9, killed
    finished = fx.call("uninstall", "--quiesced", "--prefix", prefix, home=home)
    assert finished.stdout.decode() == f"Removed Hirsel from {prefix}.\n", finished
    assert sorted(path.name for path in prefix.iterdir()) == [".install"]
    assert not (home / ".bashrc").exists()


def fault_laws(fx):
    """Injected errnos fail cleanly before commit and report a commit after it."""
    home = fx.root / "fault home"
    home.mkdir()
    prefix = fx.root / "fault prefix"
    fx.install(prefix, A, home=home)
    for fault, error in [("fail:extract:ENOSPC", "NoSpace"), ("fail:publish:EXDEV", "Filesystem"),
                         ("fail:receipt:EIO", "Filesystem"), ("fail:commit:EACCES", "Filesystem")]:
        fx.refused(prefix, B, 75, error, home=home, fault=fault, published=fault.startswith("fail:commit"))
    assert public_version(prefix) == A
    directory, _ = fx.prepare(prefix, B, home=home)
    failed = fx.call("apply", "--dir", directory, home=home, fault="fail:sync:EIO")
    assert failed.returncode == 75 and b"\neffect committed\n" in failed.stderr, failed
    assert public_version(prefix) == B
    restarted = fx.call("apply", "--dir", directory, home=home)
    assert restarted.stdout.decode() == (
        f"Recovered the interrupted installation of Hirsel {B}.\nHirsel {B} is up to date.\n"), restarted
    assert_quiet(prefix)

    lock = os.open(prefix / ".install/lock", os.O_RDWR)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        directory, _ = fx.prepare(prefix, A, home=home)
        busy = fx.call("apply", "--dir", directory, home=home)
    finally:
        os.close(lock)
    assert busy.returncode == 75 and busy.stderr.startswith(b"hirsel-install: Busy: "), busy
    fx.install(prefix, A, home=home, expect=f"Installed Hirsel {A} (was {B}).\n")


def legacy_laws(fx):
    old = fx.release(A)
    old_installer = os.environ.get("HIRSEL_UPGRADE_TEST_V0_INSTALLER")

    def setup(label, umask=0o022):
        prefix = fx.root / label
        home = fx.root / f"{label} home"
        home.mkdir()
        if old_installer:
            args = ["/bin/sh", old_installer]
            env = fx.env(home, HIRSEL_INSTALL_DIR=str(prefix), HIRSEL_VERSION=A,
                         HIRSEL_DOWNLOAD_BASE=f"file://{old}")
            result = subprocess.run(args, env=env, input=b"", capture_output=True, umask=umask)
            assert result.returncode == 0, result
            tree = prefix / "versions" / A
        else:
            tree = write_v0_tree(prefix, old, A, fx.target, umask=umask)
            (home / ".bashrc").write_text(f'[ -f "{prefix}/env" ] && . "{prefix}/env"\n')
        return prefix, home, tree

    prefix, home, tree = setup("legacy 'prefix")
    before = snapshot(prefix)
    rc = snapshot(home)
    metadata = fx.root / "metadata only"
    metadata.mkdir()
    shutil.copyfile(old / "SHA256SUMS", metadata / "SHA256SUMS")
    directory, checked = fx.prepare(prefix, A, "--check", home=home, base=metadata)
    assert checked.returncode == 1 and not checked.stderr, checked
    assert checked.stdout.decode() == f"Hirsel {A} requires legacy enrollment.\n", checked
    assert not list(directory.iterdir()) and snapshot(prefix) == before

    enrolled = fx.install(prefix, A, home=home)
    assert enrolled.startswith(f"Enrolled legacy Hirsel {A} in {prefix}.\n"), enrolled
    assert "To change versions with a historical CLI, run curl" in enrolled
    assert {key: value for key, value in snapshot(prefix).items()
            if not key.startswith(".install") and not key.endswith("/install-receipt.json")} == before
    assert snapshot(home) == rc and public_version(prefix) == A
    record = receipt(prefix, A)
    ledger = history(prefix)
    archive = sha256((old / f"hirsel-v{A}-{fx.target}.tar.gz").read_bytes()).hexdigest()
    inventory = prefix / ".install/inventories" / (archive + ".json")
    assert record["path"] == dict(policy="preserve", status="preexisting")
    assert record["archive_sha256"] == archive and ledger["tags"] == {"v" + A: archive}
    assert ledger["inventory_sha256"] == {"v" + A: sha256(inventory.read_bytes()).hexdigest()}
    assert_quiet(prefix)
    _, current = fx.prepare(prefix, A, "--check", home=home, base=metadata)
    assert current.returncode == 0 and current.stdout.decode() == f"Hirsel {A} is up to date.\n", current

    removed = fx.call("uninstall", "--quiesced", "--prefix", prefix, home=home)
    assert removed.returncode == 0 and removed.stdout.decode() == f"Removed Hirsel from {prefix}.\n", removed
    assert snapshot(home) == rc and not (prefix / "env").exists()
    again = fx.call("uninstall", "--quiesced", "--prefix", prefix, home=home)
    assert again.returncode == 0 and "is not installed" in again.stdout.decode(), again

    prefix, home, tree = setup("legacy restrictive umask", umask=0o077)
    linker = tree / "bin/ld.lld"
    assert linker.stat().st_mode & 0o777 == 0o700
    before = snapshot(tree)
    enrolled = fx.install(prefix, A, home=home)
    assert enrolled.startswith(f"Enrolled legacy Hirsel {A} in {prefix}.\n"), enrolled
    assert {key: value for key, value in snapshot(tree).items()
            if key != "install-receipt.json"} == before
    fx.install(prefix, B, home=home)
    fx.install(prefix, A, home=home, expect=f"Installed Hirsel {A} (was {B}).\n")
    assert linker.stat().st_mode & 0o777 == 0o700 and public_version(prefix) == A
    fx.install(prefix, B, home=home)
    fx.install(prefix, C, home=home)
    pruned = fx.call("prune", "--quiesced", "--prefix", prefix, home=home)
    assert pruned.returncode == 0 and pruned.stdout.decode() == f"Pruned '{tree}'.\n", pruned
    fx.install(prefix, A, home=home)
    assert linker.stat().st_mode & 0o777 == 0o755 and "enrolled" not in history(prefix)
    linker.chmod(0o700)
    fx.install(prefix, B, home=home)
    fx.refused(prefix, A, 1, "IntegrityFailure", home=home)

    prefix, home, tree = setup("legacy archive group-write")
    resource = tree / "link/kit/SYNTHETIC"
    resource.chmod(0o664)
    fx.install(prefix, A, home=home)
    assert resource.stat().st_mode & 0o777 == 0o664 and public_version(prefix) == A

    def refused(label, modify, code, named):
        prefix, home, tree = setup(label)
        modify(prefix, tree)
        before = snapshot(prefix)
        directory, result = fx.prepare(prefix, A, home=home)
        if result.returncode == 0:
            result = fx.call("apply", "--dir", directory, home=home)
        assert result.returncode == code and named.encode() in result.stderr, result
        assert b"next curl -fsSL https://hirsel.ai/install.sh | env HIRSEL_INSTALL_DIR=" in result.stderr
        assert snapshot(prefix) == before and public_version(prefix) == A

    for permission in (0o775, 0o757):
        refused(f"legacy added write mode {permission:o}", lambda _, tree: (tree / "bin/ld.lld").chmod(permission),
                1, "bin/ld.lld")
    refused("legacy missing owner execute", lambda _, tree: (tree / "bin/ld.lld").chmod(0o655),
            1, "bin/ld.lld")
    refused("legacy modified", lambda _, tree: (tree / RESOURCE).write_text("tampered"), 1, RESOURCE)
    refused("legacy extra link", lambda _, tree: (tree / "extra").symlink_to("hirsel"), 1, "extra")
    refused("legacy extra bin link", lambda prefix, _: (prefix / "bin/extra").symlink_to("hirsel"),
            1, "bin/extra")
    refused("legacy foreign state", lambda prefix, _: (prefix / ".install").mkdir(), 1, "no Hirsel installer records")
    refused("legacy reserved receipt", lambda _, tree: (tree / "install-receipt.json").write_text("{}"),
            1, "reserved install-receipt.json")

    if os.geteuid() == 0 or os.environ.get("HIRSEL_UPGRADE_TEST_FOREIGN_UID"):
        prefix, home, tree = setup("legacy foreign uid")
        file = tree / RESOURCE
        owner = file.stat()
        use_sudo = [] if os.geteuid() == 0 else ["sudo", "-n"]
        def chown(uid):
            subprocess.run([*use_sudo, "chown", f"{uid}:{owner.st_gid}", str(file)], check=True)
        chown(65534)
        try:
            directory, prepared = fx.prepare(prefix, A, home=home)
            assert prepared.returncode == 0, prepared
            refused_uid = fx.call("apply", "--dir", directory, home=home)
            assert refused_uid.returncode == 1 and RESOURCE.encode() in refused_uid.stderr, refused_uid
            assert not (tree / "install-receipt.json").exists() and public_version(prefix) == A
        finally:
            chown(owner.st_uid)

    prefix, home, tree = setup("legacy interrupted")
    directory, prepared = fx.prepare(prefix, A, home=home)
    assert prepared.returncode == 0, prepared
    killed = fx.call("apply", "--dir", directory, home=home, fault="kill-after:commit")
    assert killed.returncode == -9 and public_version(prefix) == A, killed
    assert (tree / "install-receipt.json").exists()
    resumed = fx.call("apply", "--dir", directory, home=home)
    assert resumed.returncode == 0 and not resumed.stderr, resumed
    assert_quiet(prefix)

    prefix, home, _ = setup("legacy uninstall interrupted")
    fx.install(prefix, A, home=home)
    env = prefix / "env"
    edited_script = env.read_bytes() + b"# user edit\n"
    env.write_bytes(edited_script)
    killed = fx.call("uninstall", "--quiesced", "--prefix", prefix, home=home,
                     fault="kill-after:path")
    assert killed.returncode == -9 and env.read_bytes() == edited_script, killed
    removed = fx.call("uninstall", "--quiesced", "--prefix", prefix, home=home)
    assert removed.returncode == 0 and env.read_bytes() == edited_script, removed

    prefix, home, _ = setup("legacy upgrade")
    combined = fx.root / "two local releases"
    sums_a = write_release(combined, A, (fx.target,))
    sums_b = write_release(combined, B, (fx.target,))
    (combined / "SHA256SUMS").write_bytes(sums_a + sums_b)
    directory, prepared = fx.prepare(prefix, B, home=home, base=combined)
    assert prepared.returncode == 0 and (directory / "legacy-archive.tar.gz").is_file(), prepared
    applied = fx.call("apply", "--dir", directory, home=home)
    assert applied.returncode == 0 and not applied.stderr, applied
    assert applied.stdout.decode().splitlines() == [
        f"Enrolled legacy Hirsel {A} in {prefix}.",
        f"Upgraded Hirsel {A} to {B}.",
    ], applied
    assert public_version(prefix) == B and history(prefix)["previous"] == "v" + A


def prune_laws(fx, home):
    prefix = fx.root / "prune prefix"
    for version in (A, B, C, T):
        fx.install(prefix, version, "--no-modify-path", home=home)
    versions = prefix / "versions"
    unowned = versions / "9.0.0"
    unowned.mkdir()
    (unowned / "user-file").write_text("unowned")
    changed = versions / B / "core-packages/synthetic.txt"
    changed.write_text("modified")
    before = snapshot(prefix)
    refused = fx.call("prune", "--prefix", prefix, home=home)
    assert refused.returncode == 2 and b"requires --quiesced" in refused.stderr, refused
    assert b"Running Hirsel processes can break" in refused.stderr and snapshot(prefix) == before
    result = fx.call("prune", "--quiesced", "--prefix", prefix, home=home)
    assert result.returncode == 0 and not result.stderr, result
    assert result.stdout.decode().splitlines() == [
        f"Pruned '{versions / A}'.",
        f"Kept '{changed}' (ownership or contents could not be verified).",
        f"Kept '{unowned}' (ownership or contents could not be verified).",
    ], result
    assert {path.name for path in versions.iterdir()} == {B, C, T, "9.0.0"}
    assert changed.read_text() == "modified" and (unowned / "user-file").read_text() == "unowned"
    assert public_version(prefix) == T and history(prefix)["previous"] == "v" + C
    ledger = history(prefix)
    for tag, digest in ledger["tags"].items():
        inventory = prefix / ".install/inventories" / (digest + ".json")
        assert sha256(inventory.read_bytes()).hexdigest() == ledger["inventory_sha256"][tag]
    wrong = fx.release(A, name="pruned tag changed", extra=raw("changed", b"changed"))
    _, result = fx.prepare(prefix, A, home=home, base=wrong)
    assert result.returncode == 1 and b"archive checksum changed" in result.stderr, result


def fresh_path_laws(fx):
    home = fx.root / "PATH ownership home"
    home.mkdir()
    keg = fx.root / "brew root/Cellar/hirsel-tools/1.2.3_1"
    executable = keg / "bin/hirsel"
    executable.parent.mkdir(parents=True)
    ran = fx.root / "external Hirsel ran"
    executable.write_text('#!/bin/sh\n: > "$HIRSEL_TEST_EXTERNAL_RAN"\n')
    executable.chmod(0o755)
    (keg / "INSTALL_RECEIPT.json").write_text(json.dumps(dict(source=dict(
        path="/custom/tap/Formula/hirsel-tools.rb", tap="fixture/tools",
        versions=dict(stable="1.2.3"),
    ))))
    public = fx.root / "brew bin"
    public.mkdir()
    (public / "hirsel").symlink_to(executable)
    env = dict(PATH=str(public), HIRSEL_TEST_EXTERNAL_RAN=str(ran))
    diagnostic = (
        f"hirsel-install: ExternallyManaged: Homebrew formula fixture/tools/hirsel-tools owns {executable}\n"
        "next brew upgrade fixture/tools/hirsel-tools\n"
    )

    def refused(result):
        assert result.returncode == 1 and not result.stdout, result
        assert result.stderr.decode() == diagnostic, result
        assert not list(home.iterdir()) and not ran.exists()

    directory, checked = fx.prepare(None, A, "--check", home=home, base=fx.root / "missing release", **env)
    refused(checked)
    assert not list(directory.iterdir())

    directory, prepared = fx.prepare(None, A, home=home, PATH=str(fx.root / "empty PATH"))
    assert prepared.returncode == 0 and (directory / "ready").is_file(), prepared
    refused(fx.call("apply", "--dir", directory, home=home, **env))

    separate = fx.root / "explicit separate prefix"
    fx.install(separate, A, "--no-modify-path", home=home, **env)
    assert public_version(separate) == A and not ran.exists() and not list(home.iterdir())
    _, checked = fx.prepare(None, A, "--check", home=home, PATH=f"{separate}/bin:{public}")
    assert checked.returncode == 1 and not checked.stderr, checked
    assert checked.stdout.decode() == f"Hirsel {A} is available to install.\n", checked


def ownership_laws(fx, prefix, home):
    """Foreign files, moved and unowned prefixes, uninstall/apply and PATH policies."""
    other = fx.root / "user's files"
    other.mkdir()
    (other / "notes.txt").write_text("mine")
    _, refused = fx.prepare(other, A, home=home)
    assert refused.returncode == 1 and refused.stderr.startswith(b"hirsel-install: UnownedPrefix: ")
    assert [path.name for path in other.iterdir()] == ["notes.txt"]

    quiet_home = fx.root / "no-modify home"
    quiet_home.mkdir()
    second = fx.root / "second worker prefix"
    fx.install(second, A, "--no-modify-path", home=quiet_home)
    assert list(quiet_home.iterdir()) == [] and receipt(second, A)["path"]["policy"] == "no-modify"
    ci_home = fx.root / "ci home"
    ci_home.mkdir()
    github_path = fx.root / "github-path"
    github_path.write_text("")
    third = fx.root / "third prefix"
    fx.install(third, A, home=ci_home, GITHUB_PATH=str(github_path))
    assert github_path.read_text() == f"{third}/bin\n" and list(ci_home.iterdir()) == []

    before = snapshot(third)
    refused = fx.call("uninstall", "--prefix", third, home=ci_home)
    assert refused.returncode == 2 and b"requires --quiesced" in refused.stderr, refused
    assert b"Running Hirsel processes can break" in refused.stderr and snapshot(third) == before
    help_text = fx.call("--help", home=ci_home)
    assert help_text.returncode == 0 and b"writer lock does not stop readers" in help_text.stdout

    removed = fx.call("uninstall", "--quiesced", "--prefix", third, home=ci_home, GITHUB_PATH=str(github_path))
    assert removed.stdout.decode() == f"Removed Hirsel from {third}.\n", removed
    assert github_path.read_text() == f"{third}/bin\n"
    again = fx.call("uninstall", "--quiesced", "--prefix", third, home=ci_home)
    assert again.stdout.decode() == f"Hirsel is not installed in {third}.\n", again
    fx.install(third, B, home=ci_home, expect=f"Installed Hirsel {B} in {third}.\n")
    assert public_version(second) == A and public_version(third) == B

    moved = fx.root / "moved prefix"
    os.rename(second, moved)
    _, output = fx.prepare(moved, B, home=quiet_home)
    assert output.returncode == 1 and output.stderr.startswith(b"hirsel-install: UnownedPrefix: "), output

    (prefix / "notes.txt").write_text("user file")
    (prefix / "versions" / A / "user-file").write_text("user file")
    rc = (home / ".bashrc").read_text()
    (home / ".bashrc").write_text("# before\n" + rc + "# after\n")
    removed = fx.call("uninstall", "--quiesced", "--prefix", prefix, home=home)
    assert removed.returncode == 0, removed
    lines = removed.stdout.decode().splitlines()
    assert lines[0] == f"Removed Hirsel from {prefix}." and any("user-file" in line for line in lines[1:])
    assert (home / ".bashrc").read_text() == "# before\n# user\n# after\n"
    assert (prefix / "notes.txt").read_text() == "user file"
    assert (prefix / "versions" / A / "user-file").read_text() == "user file"
    assert not (prefix / "bin").exists() and not (prefix / "current").exists()
    assert not (prefix / "env").exists() and not (prefix / "versions" / B).exists()
    assert sorted(path.name for path in (prefix / ".install").iterdir()) == ["lock"]


def main():
    os.umask(0o022)
    worker = Path(os.environ["HIRSEL_UPGRADE_TEST_WORKER"]).resolve()
    fault = Path(os.environ["HIRSEL_UPGRADE_TEST_FAULT_WORKER"]).resolve()
    with tempfile.TemporaryDirectory(prefix="hirsel-upgrade-apply-") as temp:
        root = Path(temp).resolve()
        if sys.argv[1:] == ["--signed-launcher"]:
            import platform
            target = {"Linux": TARGETS[0], "Darwin": TARGETS[1]}[platform.system()]
            signed_launcher_law(root,target,Path(os.environ["HIRSEL_UPGRADE_TEST_LAUNCHER"]).resolve(),fault,worker,(A,B,C))
            return
        source = Path(os.environ["HIRSEL_UPGRADE_TEST_DRIVER"]).resolve()
        home = root / "isolated-home"
        home.mkdir()
        with serving(ReleaseProxy(openssl_ca(root))) as proxy:
            def run(executable, *args, **env):
                env = {"HOME": str(home), "PATH": "/does-not-exist", "LC_ALL": "C",
                       "SSL_CERT_FILE": str(root / "ca.pem"), "HTTPS_PROXY": proxy.url,
                       "TMPDIR": os.environ.get("TMPDIR", "/tmp"), **env}
                return subprocess.run([str(executable), *args], cwd=root, env=env,
                                      input=b"", capture_output=True, timeout=120)
            initial = json.loads(run(source, "version", "--json").stdout)["result"]
            target = initial["target"]
            cli_laws(run, proxy, source, root, target, initial["version"])
        signed_root = root / "signed"
        signed_root.mkdir()
        signed_launcher_law(signed_root,target,Path(os.environ["HIRSEL_UPGRADE_TEST_LAUNCHER"]).resolve(),fault,worker,(A,B,C))
        fx = Fixture(root, worker, fault, target)
        worker_home = root / "worker home"
        worker_home.mkdir()
        prefix = fresh_laws(fx, worker_home)
        tamper_laws(fx, prefix, worker_home)
        shape_laws(fx, prefix, worker_home)
        large_inventory_law(fx, worker_home)
        kill_laws(fx)
        fault_laws(fx)
        legacy_laws(fx)
        prune_laws(fx, worker_home)
        fresh_path_laws(fx)
        ownership_laws(fx, prefix, worker_home)
        shutil.rmtree(root / "work")
    print("upgrade apply laws passed")


if __name__ == "__main__":
    main()
