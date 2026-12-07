"""Run the external-user drill and retain separate stdout and stderr per step."""

import argparse
from contextlib import contextmanager
from http.client import HTTPConnection, HTTPException
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import uuid


ORIGIN = "https://pkg.hirsel.ai"
INSTALLER = "https://hirsel.ai/install.sh"
DIGEST = r"sha256:[0-9a-f]{64}"
HOSTS = {
    "A": ("Linux", "x86_64", "ubuntu", "24.04"),
    "B": ("Linux", "x86_64", "debian", "12"),
    "C": ("Linux", "aarch64", "ubuntu", "24.04"),
    "D": ("Darwin", "arm64", None, None),
}


class Failure(ValueError):
    pass


def require(condition, message):
    if not condition:
        raise Failure(message)


def json_object(raw):
    value = json.loads(raw)
    require(isinstance(value, dict), "stdout must be one JSON object")
    return value


def executed_tests(report):
    result = report["result"]
    rows = result["tests"]
    require(result.get("passed") is True
            and any(row.get("source") == "executed" for row in rows)
            and all(row.get("passed") is True and not row.get("not_run")
                    and not row.get("timed_out") for row in rows),
            "test did not execute a passing suite")


def installed_version(report, release, prefix):
    result = report["result"]
    require(result["version"] == release.removeprefix("v")
            and result["install_method"] == "standalone"
            and Path(result["install_prefix"]).resolve() == prefix.resolve()
            and result["receipt"] and result["toolchain_sha256"],
            "version did not identify the selected installed release and receipt")


def scoped_manifest(path, package):
    before = path.read_text()
    after, count = re.subn(r'(?m)^(\s*name\s*:\s*)"local/app"(?=\s*,)',
                           lambda match: f'{match[1]}"{package}"', before)
    require(count == 1, "starter no longer has one local/app package name")
    path.write_text(after)


class Drill:
    def __init__(self, output, work, release, fixture):
        self.home = Path.home()
        self.output = output
        self.release = release
        self.fixture = fixture
        self.start = time.monotonic()
        self.number = 0
        self.failed = False
        self.env = {
            "HOME": str(self.home),
            "PATH": os.defpath + ":/usr/local/bin",
            "LC_ALL": "C",
            "GIT_TERMINAL_PROMPT": "0",
            "GIT_CONFIG_NOSYSTEM": "1",
        }
        self.hirsel = self.home / ".hirsel/bin/hirsel"
        self.curl = fixture / "curl" if fixture else "curl"
        self.work = work
        (output / "summary.tsv").write_text("step\tname\tseconds\tbudget_seconds\texit\tverdict\n")

    def record(self, name, elapsed, budget, code, error, *, fatal=True):
        self.number += 1
        self.failed |= bool(error) or elapsed > budget
        verdict = "FAIL" if error else "OK"
        if elapsed > budget:
            verdict += " SLOW"
        row = f"{self.number}\t{name}\t{elapsed:.3f}\t{budget}\t{code}\t{verdict}"
        with (self.output / "summary.tsv").open("a") as summary:
            print(row, file=summary)
        print(row, flush=True)
        if error:
            if fatal:
                raise Failure(f"{name}: {error}")
            print(f"{name}: {error}", file=sys.stderr)

    def step(self, name, budget, *argv, cwd=None, status=0, validate=None, machine=False,
             env=None, fatal=True):
        base = self.output / f"{self.number + 1:02d}-{name}"
        start = time.monotonic()
        launch_error = None
        with base.with_suffix(".out").open("wb") as out, base.with_suffix(".err").open("wb") as err:
            try:
                code = subprocess.run(argv, cwd=cwd or self.work, env=env or self.env,
                                      stdin=subprocess.DEVNULL, stdout=out, stderr=err).returncode
            except OSError as problem:
                launch_error = str(problem)
                err.write(launch_error.encode() + b"\n")
                code = 127
        elapsed = time.monotonic() - start
        stdout = base.with_suffix(".out").read_bytes()
        stderr = base.with_suffix(".err").read_bytes()
        value = None
        error = None
        try:
            require(launch_error is None, launch_error)
            require(code == status, f"expected exit {status}, got {code}")
            if machine:
                value = json_object(stdout)
            if validate:
                validate(value if machine else stdout + stderr)
        except (ValueError, KeyError, TypeError, AttributeError) as problem:
            error = str(problem)
        self.record(name, elapsed, budget, code, error, fatal=fatal)
        return value

    def cli(self, name, budget, *argv, **kwargs):
        return self.step(name, budget, self.hirsel, *argv, machine="--json" in argv, **kwargs)

    def install(self):
        start = time.monotonic()
        installer = self.fixture / "install.sh" if self.fixture else self.output / "install.sh"
        if not self.fixture:
            self.step("fetch-installer", 60, self.curl, "--disable", "-fsSL",
                      "--proto", "=https", "--proto-redir", "=https", "-o", installer, INSTALLER)
        self.step("install", 60, "sh", installer, env=dict(self.env, HIRSEL_VERSION=self.release))
        self.record("install-total", time.monotonic() - start, 60, 0, None)
        require(self.hirsel.is_file() and os.access(self.hirsel, os.X_OK),
                "installer did not place hirsel in the default prefix")
        self.cli("version", 2, "version", "--json",
                 validate=lambda report: installed_version(report, self.release, self.hirsel.parent.parent))
        self.cli("upgrade-check", 15, "upgrade", "--check", "--json")

    def application(self):
        path = self.work / "app"
        start = time.monotonic()
        self.cli("new", 2, "new", path.name)
        self.cli("check", 5, "check", cwd=path)
        self.cli("test", 10, "test", "--json", cwd=path, validate=executed_tests)
        self.record("new-through-test", time.monotonic() - start, 20, 0, None)
        self.cli("run", 5, "run", cwd=path, validate=lambda text: require(
            b"Hello, Hirsel!" in text, "starter greeting missing"))
        self.cli("add-registry", 30, "add", "hirsel.ai/json@1", "--json", cwd=path)
        self.cli("add-git", 30, "add", "github:hirsel-lang/regex", "--json", cwd=path)
        self.cli("audit", 15, "audit", "--json", cwd=path)
        self.cli("test-deps", 60, "test", "--rerun", "--json", cwd=path, validate=executed_tests)

        source = path / "main.hirsel"
        saved = source.read_bytes()
        source.write_text("pub fn main() -> Result[(), Exit] {\n    prnt(1)\n    Ok(())\n}\n")
        try:
            self.cli("bad-check", 5, "check", cwd=path, status=1, fatal=False, validate=lambda text: require(
                b"LANG-7" in text and b"prnt" in text, "missing LANG-7 diagnostic for prnt"))
        finally:
            source.write_bytes(saved)
        self.cli("unknown-verb", 2, "publsh", status=2, fatal=False, validate=lambda text: require(
            re.search(rb"(?i)(did you mean|similar command|nearest).*\bpublish\b", text),
            "missing nearest-command hint for publish"))
        return path

    @contextmanager
    def dev(self, path, stdout, stderr):
        with stdout.open("wb") as out, stderr.open("wb") as err:
            child = subprocess.Popen(
                [self.hirsel, "dev", "--", "--origin", "{origin}"], cwd=path, env=self.env,
                stdin=subprocess.DEVNULL, stdout=out, stderr=err, start_new_session=True,
            )
            try:
                yield child
            finally:
                if child.poll() is None:
                    os.killpg(child.pid, signal.SIGTERM)
                    try:
                        child.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        os.killpg(child.pid, signal.SIGKILL)
                        child.wait()

    def place(self):
        path = self.work / "notes"
        self.cli("new-place", 2, "new", path.name, "--place")
        self.cli("place-check", 20, "check", cwd=path)
        self.cli("place-test", 30, "test", "--json", cwd=path, validate=executed_tests)
        self.cli("sdk", 30, "sdk", "ts", ".", "--output", "web/dist/sdk/main", cwd=path)
        out, err = self.output / "dev.out", self.output / "dev.err"
        start = time.monotonic()
        with self.dev(path, out, err) as child:
            def ready():
                match = re.search(rb"service=public address=(127\.0\.0\.1:[0-9]+)", out.read_bytes())
                if match is None:
                    return False
                client = HTTPConnection(match[1].decode(), timeout=1)
                try:
                    client.request("GET", "/")
                    with client.getresponse() as response:
                        return response.status == 200 and bool(response.read())
                except (OSError, HTTPException):
                    return False
                finally:
                    client.close()

            observed = wait_for(child, start + 30, ready)
            self.record("dev-ready", time.monotonic() - start, 30, child.poll() or 0,
                        None if observed else "dev did not serve HTTP")
            self.record("dev-startup-stderr", 0, 0, 0,
                        "dev startup wrote to stderr" if err.stat().st_size else None, fatal=False)
            self.cli("dev-token", 2, "dev", "token", cwd=path,
                     validate=lambda text: require(bool(text.strip()), "dev token was empty"))
            with (path / "main.hirsel").open("a") as source:
                source.write("\n// drill edit\n")
            start = time.monotonic()
            observed = wait_for(child, start + 20, lambda: b"serving generation 2" in
                                (out.read_bytes() + err.read_bytes()) and ready())
            self.record("dev-rebuild", time.monotonic() - start, 20, child.poll() or 0,
                        None if observed else "generation 2 did not serve HTTP")

    def publish(self, app):
        for verb in ("enroll", "whoami", "retire"):
            self.cli(f"{verb}-help", 2, "registry", verb, "--help", validate=lambda text: require(
                b"usage" in text.lower() and b"registry " + verb.encode() in text,
                f"registry {verb} is missing from help"))
        ssh = self.home / ".ssh"
        ssh.mkdir(exist_ok=True, mode=0o700)
        self.step("new-key", 5, "ssh-keygen", "-q", "-t", "ed25519", "-N", "",
                  "-f", ssh / "id_ed25519")
        enrolled = self.cli("enroll", 30, "registry", "enroll", "--self-certified", "--json",
                            validate=lambda report: registry_receipt(report, "enroll"))["result"]
        scope = enrolled["scope"]["name"]
        require(re.fullmatch(r"k\.hirsel\.ai/[a-z2-7]{26}", scope), "invalid enrolled scope")
        name = f"drill{uuid.uuid4().hex[:12]}"
        package = f"{scope}/{name}"
        version = "1.0.0"
        exact = f"{package}@{version}"
        path = self.work / name
        self.cli("new-library", 2, "new", name, "--lib")
        scoped_manifest(path / "hirsel.hcfg", package)
        self.cli("publish-plan", 30, "publish", "--dry-run", "--json", cwd=path,
                 validate=lambda report: publish_plan(report, package, version))
        try:
            published = self.cli("publish", 120, "publish", "--json", cwd=path,
                                 validate=lambda report: published_release(report, package, version))["result"]
            self.cli("whoami", 10, "registry", "whoami", "--json",
                     validate=lambda report: registry_receipt(report, "whoami"))
            self.cli("publish-again", 30, "publish", "--json", cwd=path,
                     validate=lambda report: same_publication(report, published))
            with (path / "lib.hirsel").open("a") as source:
                source.write("\npub fn another_answer() -> u64 {\n    43\n}\n")
            self.cli("publish-conflict", 30, "publish", "--json", cwd=path, status=3,
                     validate=lambda report: require(report.get("exit") == 3
                         and (report.get("error") or {}).get("code") == "registry_label_conflict",
                         "conflicting publication did not return registry_label_conflict"))
            self.cli("add-own", 60, "add", exact, "--json", cwd=app,
                     validate=lambda report: require(
                         report["result"]["evidence"]["root"] == published["root"],
                         "installed dependency root differs from verified publication"))
            self.cli("test-own", 60, "test", "--rerun", "--json", cwd=app, validate=executed_tests)
            for label, name, route in (("package-page", package, f"/p/{package}@1"),
                                       ("scope-page", scope, f"/s/{scope}")):
                self.step(label, 10, self.curl, "--disable", "-fsS", ORIGIN + route,
                          validate=lambda text: require(name.encode() in text, "missing Directory identity"))
            self.record("install-through-verified-publication", time.monotonic() - self.start, 600, 0, None)
        finally:
            retry = f"hirsel registry retire {exact} --reason other --json"
            try:
                self.cli("retire", 30, "registry", "retire", exact, "--reason", "other", "--json",
                         cwd=path, validate=lambda report: registry_receipt(report, "retire"))
            except Failure:
                print(f"Retirement unconfirmed. On this guest, inspect the logs and run {retry}",
                      file=sys.stderr)
                raise


def registry_receipt(report, verb):
    result = report.get("result") or {}
    require(report.get("exit") == 0 and report.get("error") is None
            and result.get("verb") == verb and result.get("origin") == ORIGIN,
            f"missing successful {verb} receipt from the public registry")
    return result


def published_release(report, package, version):
    result = registry_receipt(report, "publish")
    require(result["name"] == package and result["version"] == version
            and re.fullmatch(DIGEST, result["root"]) and result["release"].isdecimal(),
            "publish receipt did not identify a verified release entry")
    return result


def publish_plan(report, package, version):
    result = registry_receipt(report, "publish")
    require(result.get("dry_run") is True
            and result["scope"]["name"] == package.rsplit("/", 1)[0]
            and any(row["entry"] == "release" and row["identity"] == f"{package}@1"
                    and row["version"] == version for row in result["entries"]),
            "dry run did not plan the exact library release")


def same_publication(report, published):
    result = published_release(report, published["name"], published["version"])
    require(all(result[key] == published[key] for key in ("root", "release")),
            "same label and content changed the release entry")


def wait_for(child, deadline, probe):
    while child.poll() is None and time.monotonic() < deadline:
        if probe():
            return True
        time.sleep(0.1)
    return False


def check_host(arm):
    system, machine, distro, version = HOSTS[arm]
    require((platform.system(), platform.machine()) == (system, machine),
            f"arm {arm} requires {system} {machine}")
    if distro:
        actual = platform.freedesktop_os_release()
        require((actual.get("ID"), actual.get("VERSION_ID")) == (distro, version),
                f"arm {arm} requires {distro} {version}")
    require(os.geteuid() != 0, "use an unprivileged user on a disposable guest")
    home = Path.home()
    for path in (".hirsel", ".config/hirsel", ".local/share/hirsel", ".local/state/hirsel",
                 ".cache/hirsel", ".local/state/hirsel-boat", ".config/hirsel/buck2-remote-config",
                 ".ssh/id_ed25519"):
        require(not (home / path).exists(), f"clean guest required, found {home / path}")
    require(not shutil.which("hirsel"), "clean guest required, found hirsel on PATH")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arm", choices=HOSTS, required=True)
    parser.add_argument("--output", type=Path, required=True, help="new directory for transcripts")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--live", action="store_true", help="use the public installer and registry")
    mode.add_argument("--fixture", type=Path, help="local install.sh and curl fixture directory")
    parser.add_argument("--release", required=True, help="exact qualified v5 release tag")
    parser.add_argument("--registry-open", action="store_true",
                        help="confirm the public namespace is open after 5198r")
    args = parser.parse_args()
    fixture = args.fixture.resolve() if args.fixture else None
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?", args.release):
        parser.error("--release must be an exact release tag")
    if args.live and not args.registry_open:
        parser.error("--live requires --registry-open")
    try:
        if args.live:
            check_host(args.arm)
        else:
            require(not any(Path.home().iterdir()), "fixture mode needs an empty test home")
            require((fixture / "install.sh").is_file() and (fixture / "curl").is_file(),
                    "fixture directory needs install.sh and curl")
        output = args.output.resolve()
        output.mkdir(mode=0o700)
        (output / "run.json").write_text(json.dumps({
            "arm": args.arm, "mode": "fixture" if fixture else "live", "release": args.release,
            "system": platform.system(), "machine": platform.machine(),
        }) + "\n")
        with tempfile.TemporaryDirectory(prefix="hirsel-drill-", dir=Path.home()) as work:
            drill = Drill(output, Path(work), args.release, fixture)
            drill.install()
            app = drill.application()
            if args.arm in ("A", "D"):
                try:
                    drill.place()
                except (Failure, OSError) as error:
                    print(f"drill: {error}", file=sys.stderr)
                    drill.failed = True
            if args.arm == "A":
                drill.publish(app)
            return int(drill.failed)
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
        print(f"drill: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
