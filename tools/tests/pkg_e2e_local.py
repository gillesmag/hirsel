#!/usr/bin/env python3
"""pkg-e2e-local: the shipped CLI against a real registry on loopback (plan Tier A, §3.3).

The registry is `hirsel-lang/registry`'s local-boot release tarball (the writer and Front with the
toolchain the writer compiles uploads with), pinned by sha256 as //tools/buck2:registry-local-boot;
Buck verifies the digest before it unpacks the archive. Its `boot` serves HTTPS on 127.0.0.1 at an
ephemeral port with a CA, signing keys and a state directory made for the run, prints one JSON line
(`url`, `ca`, `release_key`, `status_key`, `legal_key`, `state`), and on SIGTERM stops both
processes and removes the state directory. Each client is a separate user (HOME, ssh key, config,
caches) whose config routes every scope to that registry, trusting its keys and CA.

Each step names the bug it catches:
- A1 pack: the dry-run root differs from the root the registry accepts.
- A2 publish: a second publish of the same version moves its release, a changed source under the
  same version is accepted, or a key the scope never granted publishes into it.
- A3 cooldown: a floating `add` takes a release younger than the client's wait (the 72 h default,
  in human output naming the exact add that works, or `host.registry.min_age_s`), a refusal
  writes files, or the wait never ends against the real checkpoint's publication time.
- A4 transitive: an exact add pins its dependency's dependency with a root other than the one
  published.
- A7 remove: rows only the removed binding reached stay in the lock.
- A8 fetch, offline and tamper: a cold store under --offline is not refused by name, `fetch` does not
  fill it from the registry, a byte flipped in a fetched archive passes, or an edited lock root is
  accepted.
- A10 use: a resolved dependency does not check in its consumer.
Last, SIGTERM must stop the registry with exit 0, remove its state directory and close its port.
"""
import argparse
import json
import os
from pathlib import Path
import platform
import re
import selectors
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time

VERSION = "1.0.0"
# A3: the client wait for the floating add that succeeds, in seconds. Steps between the alpha publish
# and that add overlap most of it.
AGE = 15
BOOT_SECONDS = 120
STEP_SECONDS = 180
STOP_SECONDS = 30
BOOT_KEYS = ("url", "ca", "release_key", "status_key", "legal_key", "state")
DIGEST = re.compile(r"sha256:[0-9a-f]{64}")


class Failure(AssertionError):
    pass


def require(condition, message):
    if not condition:
        raise Failure(message)


def read_boot_line(process, deadline):
    """The boot's one JSON line, or a Failure naming why it never came."""
    selector = selectors.DefaultSelector()
    selector.register(process.stdout, selectors.EVENT_READ)
    line = b""
    while not line.endswith(b"\n"):
        left = deadline - time.monotonic()
        require(left > 0, f"boot printed no JSON line within {BOOT_SECONDS} s")
        if not selector.select(timeout=min(left, 1)):
            require(process.poll() is None, f"boot exited {process.returncode} before it served")
            continue
        chunk = os.read(process.stdout.fileno(), 4096)
        require(chunk, f"boot closed stdout before it served (exit {process.poll()})")
        line += chunk
    selector.close()
    ready = json.loads(line)
    require(isinstance(ready, dict) and set(BOOT_KEYS) <= ready.keys(), f"boot line lacks {BOOT_KEYS}: {line!r}")
    match = re.fullmatch(r"https://127\.0\.0\.1:([0-9]+)", ready["url"])
    require(match is not None, f"boot url is not https on 127.0.0.1: {ready['url']}")
    ready["port"] = int(match[1])
    return ready


def config_text(registry, age=None):
    client = f"host:Some(ClientHost(registry:Some(RegistryClient(min_age_s:Some({age}))))), " if age is not None else ""
    route = (f"Route(prefix: Global, url: {json.dumps(registry['url'])}, release_key: {json.dumps(registry['release_key'])}, "
             f"status_key: {json.dumps(registry['status_key'])}, legal_key: {json.dumps(registry['legal_key'])}, quorum: Preview)")
    return f"user_v1.Config({client}routes: [{route}])\n"


class User:
    """One client: its own HOME and ssh key, config routing every scope to the local registry, and
    caches."""

    def __init__(self, hirsel, work, name, registry, age=None):
        self.hirsel = hirsel
        self.dir = work / name
        self.env = dict(os.environ)
        for variable, sub in (("HOME", "home"), ("XDG_CONFIG_HOME", "config"), ("XDG_CACHE_HOME", "cache"),
                              ("XDG_STATE_HOME", "state"), ("XDG_DATA_HOME", "data")):
            (self.dir / sub).mkdir(parents=True, mode=0o700)
            self.env[variable] = str(self.dir / sub)
        self.env["SSL_CERT_FILE"] = registry["ca"]
        (self.dir / "config/hirsel").mkdir()
        (self.dir / "config/hirsel/config.hcfg").write_text(config_text(registry, age))
        ssh = self.dir / "home/.ssh"
        ssh.mkdir(mode=0o700)
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", ssh / "id_ed25519"],
                       check=True, timeout=STEP_SECONDS, stdin=subprocess.DEVNULL)

    def run(self, step, *argv, cwd=None, status=0):
        """Run `hirsel ARGV`; the parsed JSON object with --json, else stdout and stderr together."""
        result = subprocess.run([self.hirsel, *argv], cwd=cwd or self.dir, env=self.env, stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=STEP_SECONDS)
        text = result.stdout.decode(errors="replace") + result.stderr.decode(errors="replace")
        require(result.returncode == status,
                f"{step}: `hirsel {' '.join(map(str, argv))}` exited {result.returncode}, expected {status}\n{text}")
        print(f"ok {step}", flush=True)
        return json.loads(result.stdout) if "--json" in argv else text

    def library(self, name, package):
        """The starter library (`lib.answer()` is 42), renamed to PACKAGE."""
        self.run(f"new {name}", "new", name, "--lib")
        path = self.dir / name
        manifest = path / "hirsel.hcfg"
        text, count = re.subn(r'name: "local/app"', f'name: "{package}"', manifest.read_text())
        require(count == 1, f"the starter manifest no longer names local/app once: {manifest}")
        manifest.write_text(text)
        return path

    def application(self, name):
        self.run(f"new {name}", "new", name)
        return self.dir / name


def lock_rows(path):
    """{package id: root} of the published rows in PATH's hirsel.lock."""
    text = (path / "hirsel.lock").read_text()
    return dict(re.findall(r'\("([^"]+)", LockRow\(\s*kind: Published\(\s*version: "[^"]*",\s*root: "(sha256:[0-9a-f]{64})"', text))


def files(path):
    return {name: (path / name).read_bytes() for name in ("hirsel.hcfg", "hirsel.lock")}


def published(report, package):
    require(report.get("ok") is True and report.get("name") == package and report.get("version") == VERSION
            and DIGEST.fullmatch(report.get("root", "")), f"publish of {package} did not return a release: {report}")
    return report


def flow(hirsel, work, registry):
    alice = User(hirsel, work, "alice", registry)
    enrolled = alice.run("A2 enroll", "registry", "enroll", "--self-certified", "--json")
    scope = enrolled["scope"]["name"]
    require(re.fullmatch(r"k\.hirsel\.ai/[a-z2-7]{26}", scope), f"enrolled scope is not self-certified: {scope}")
    alpha, beta = f"{scope}/alpha", f"{scope}/beta"

    # A1 and A2 on alpha.
    alpha_dir = alice.library("alpha", alpha)
    plan = alice.run("A1 dry run", "publish", "--dry-run", "--json", cwd=alpha_dir)
    require(plan.get("dry_run") is True and DIGEST.fullmatch(plan.get("root", "")), f"dry run planned no root: {plan}")
    first = published(alice.run("A2 publish", "publish", "--json", cwd=alpha_dir), alpha)
    published_at = time.monotonic()
    require(first["root"] == plan["root"], f"published root {first['root']} differs from the dry run's {plan['root']}")
    again = published(alice.run("A2 publish again", "publish", "--json", cwd=alpha_dir), alpha)
    require((again["root"], again["release"]) == (first["root"], first["release"]),
            f"publishing the same content again moved the release: {first} then {again}")
    source = alpha_dir / "lib.hirsel"
    kept = source.read_bytes()
    source.write_bytes(kept + b"\npub fn another() -> u64 {\n    43\n}\n")
    conflict = alice.run("A2 changed content", "publish", "--json", cwd=alpha_dir, status=3)
    require(conflict.get("code") == "label-conflict", f"changed content under {VERSION} was not a label conflict: {conflict}")
    source.write_bytes(kept)

    mallory = User(hirsel, work, "mallory", registry)
    mallory.library("evil", f"{scope}/evil")
    foreign = mallory.run("A2 foreign key", "publish", "--json", cwd=mallory.dir / "evil", status=3)
    require(foreign.get("code") == "role" and foreign.get("scope") == scope,
            f"a key the scope never granted was not refused by role: {foreign}")

    # A3 with a short client wait: refused now, admitted once alpha is AGE seconds old.
    carol = User(hirsel, work, "carol", registry, age=AGE)
    carol_app = carol.application("app")
    early = carol.run("A3 floating add inside min_age_s", "add", f"{alpha}@1", "--json", cwd=carol_app, status=75)
    require(early["error"]["code"] == "RegistryCooldown", f"early floating add was not a cooldown: {early}")

    # A4: beta depends on alpha.
    beta_dir = alice.library("beta", beta)
    alice.run("A4 beta binds alpha", "add", f"{alpha}@{VERSION}", "--json", cwd=beta_dir)
    with (beta_dir / "lib.hirsel").open("a") as lib:
        lib.write("\npub fn doubled() -> u64 {\n    alpha.lib.answer() + alpha.lib.answer()\n}\n")
    beta_release = published(alice.run("A4 publish beta", "publish", "--json", cwd=beta_dir), beta)

    # A3 with the default wait, in human and JSON form; a refusal writes nothing.
    bob = User(hirsel, work, "bob", registry)
    app = bob.application("app")
    before = files(app)
    human = bob.run("A3 floating add, default wait", "add", f"{beta}@1", cwd=app, status=75)
    require("72 h" in human and f"hirsel add {beta}@{VERSION}" in human,
            f"the cooldown refusal does not name the 72 h wait and the exact add:\n{human}")
    require(files(app) == before, "a refused add changed hirsel.hcfg or hirsel.lock")
    added = bob.run("A3 exact add", "add", f"{beta}@{VERSION}", "--json", cwd=app)
    require(added["result"]["evidence"]["root"] == beta_release["root"], f"added beta root differs from the published one: {added}")
    rows = lock_rows(app)
    require(rows == {f"{alpha}@1": first["root"], f"{beta}@1": beta_release["root"]},
            f"the lock does not pin beta and its dependency alpha at their published roots: {rows}")

    # A10: the consumer uses the dependency.
    main = app / "main.hirsel"
    plain = main.read_bytes()
    main.write_bytes(plain + b"\npub fn borrowed() -> u64 {\n    beta.lib.doubled()\n}\n")
    bob.run("A10 check", "check", "--locked", cwd=app)

    # A8 on a cold store: offline is refused by name, fetch fills it, a flipped byte and an edited lock
    # root are refused.
    cold = dict(bob.env, XDG_CACHE_HOME=str(bob.dir / "cold-cache"), XDG_STATE_HOME=str(bob.dir / "cold-state"))
    warm = bob.env
    bob.env = cold
    offline = bob.run("A8 cold --frozen", "check", "--frozen", cwd=app, status=2)
    require("is not in the package store, and --offline does not fetch" in offline, f"cold offline check:\n{offline}")
    bob.run("A8 fetch", "fetch", "--locked", cwd=app)
    bob.run("A8 warm --frozen", "check", "--frozen", cwd=app)
    archive = bob.dir / "cold-cache/hirsel/packages" / first["root"][7:9] / first["root"][9:]
    require(archive.is_file(), f"fetch left no archive for alpha at {archive}")
    damaged = bytearray(archive.read_bytes())
    damaged[len(damaged) // 2] ^= 0xFF
    archive.chmod(0o600)
    archive.write_bytes(damaged)
    tampered = bob.run("A8 flipped byte", "check", "--frozen", cwd=app, status=2)
    require("is damaged in" in tampered and first["root"] in tampered, f"a damaged archive was not refused:\n{tampered}")
    bob.env = warm
    lock = app / "hirsel.lock"
    pinned = lock.read_bytes()
    lock.write_bytes(pinned.replace(first["root"].encode(), b"sha256:" + b"0" * 64))
    edited = bob.run("A8 edited lock root", "check", "--locked", cwd=app, status=2)
    require("stale under --locked" in edited, f"an edited lock root was not refused:\n{edited}")
    lock.write_bytes(pinned)

    # A7: removing beta prunes alpha too.
    main.write_bytes(plain)
    bob.run("A7 remove", "remove", "beta", "--json", cwd=app)
    require(lock_rows(app) == {}, f"remove left published rows: {lock_rows(app)}")
    require(beta not in (app / "hirsel.hcfg").read_text(), "remove left beta in hirsel.hcfg")
    bob.run("A7 check", "check", "--locked", cwd=app)

    # A3 once alpha is AGE seconds old.
    time.sleep(max(0.0, published_at + AGE + 2 - time.monotonic()))
    late = carol.run("A3 floating add past min_age_s", "add", f"{alpha}@1", "--json", cwd=carol_app)
    require(late["result"]["evidence"]["root"] == first["root"], f"the floating add resolved another root: {late}")


def port_closed(port):
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=1):
            return False
    except OSError:
        return True


def stop(boot, registry, deadline):
    """SIGTERM the boot; it must exit 0, remove its state and close its port."""
    boot.send_signal(signal.SIGTERM)
    try:
        status = boot.wait(timeout=max(1, deadline - time.monotonic()))
    except subprocess.TimeoutExpired:
        os.killpg(boot.pid, signal.SIGKILL)
        boot.wait()
        raise Failure(f"boot did not exit within {STOP_SECONDS} s of SIGTERM")
    require(status == 0, f"boot exited {status} on SIGTERM")
    require(not Path(registry["state"]).exists(), f"boot left its state directory {registry['state']}")
    require(port_closed(registry["port"]), f"127.0.0.1:{registry['port']} still accepts connections")
    print("ok stop", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--hirsel", type=Path, default=os.environ.get("HIRSEL_TOOLCHAIN_BUNDLE") and
                        Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel")
    parser.add_argument("--registry", type=Path, default=os.environ.get("HIRSEL_REGISTRY_BOOT"),
                        help="the unpacked local-boot tarball (//tools/buck2:registry-local-boot)")
    args = parser.parse_args()
    if not args.hirsel or not args.registry:
        parser.error("pass --hirsel and --registry, or set HIRSEL_TOOLCHAIN_BUNDLE and HIRSEL_REGISTRY_BOOT")
    # The release ships linux-x86_64 only; any other host is a red, never a silent pass.
    if (platform.system(), platform.machine()) != ("Linux", "x86_64"):
        sys.exit(f"pkg-e2e-local: the registry local-boot tarball is linux-x86_64 only, not {platform.system()} {platform.machine()}")
    hirsel = args.hirsel.resolve()
    work = Path(tempfile.mkdtemp(prefix="pkg-e2e-"))
    boot_tmp = work / "boot"
    boot_tmp.mkdir()
    # A minimal environment: nothing of the test's (HIRSEL_LAUNCH_COMPILER above all) reaches the
    # registry, which keeps its state and scratch in a directory of its own.
    boot = subprocess.Popen([args.registry.resolve() / "boot"], cwd=boot_tmp, start_new_session=True,
                            env={"PATH": os.defpath, "HOME": str(boot_tmp), "TMPDIR": str(boot_tmp), "LC_ALL": "C"},
                            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=(work / "boot.log").open("wb"))
    try:
        started = time.monotonic()
        registry = read_boot_line(boot, started + BOOT_SECONDS)
        require(Path(registry["state"]).parent == boot_tmp, f"boot kept its state outside its TMPDIR: {registry['state']}")
        print(f"ok boot {registry['url']} in {time.monotonic() - started:.1f} s", flush=True)
        flow(hirsel, work, registry)
        stop(boot, registry, time.monotonic() + STOP_SECONDS)
    except BaseException:
        if boot.poll() is None:
            os.killpg(boot.pid, signal.SIGKILL)
            boot.wait()
        sys.stderr.write((work / "boot.log").read_text(errors="replace")[-8000:])
        raise
    finally:
        shutil.rmtree(work, ignore_errors=True)
    print("pkg-e2e-local: pass", flush=True)


if __name__ == "__main__":
    try:
        main()
    except Failure as failure:
        sys.exit(f"pkg-e2e-local: {failure}")
