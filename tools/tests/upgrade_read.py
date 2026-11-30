#!/usr/bin/env python3
"""Public read-path laws with an isolated, counted TLS release fixture."""
from contextlib import contextmanager
from hashlib import file_digest, sha256
import json
import os
from pathlib import Path
import shutil
import socketserver
import ssl
import subprocess
import sys
import tempfile
import threading
from urllib.parse import quote

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "toolchain-dist/fixtures"))
from synthetic_releases import TARGETS, VERSIONS, write_release

ORIGIN = "hirsel.ai:443"
ASSETS = "github.com:443"
CATALOG = "/releases/v1/channels.json"
ASSET_PREFIX = "/hirsel-lang/hirsel/releases/download/"
INSTALL_ID = "a" * 32
CHECKSUM = "b" * 64


def sums_path(tag):
    return ASSET_PREFIX + quote("v" + tag, safe="") + "/SHA256SUMS"


def checksum_row(tag, target, digest=CHECKSUM):
    return f"{digest}  hirsel-v{tag}-{target}.tar.gz\n".encode()


def write_json(path, data):
    path.write_text(json.dumps(data) + "\n")


def openssl_ca(directory):
    def openssl(*args):
        subprocess.run(["openssl", *args], cwd=directory, capture_output=True, check=True)
    openssl("req", "-new", "-x509", "-nodes", "-newkey", "rsa:2048", "-days", "2",
            "-subj", "/CN=Hirsel synthetic release root", "-keyout", "ca.key", "-out", "ca.pem")
    openssl("req", "-new", "-nodes", "-newkey", "rsa:2048", "-subj", "/CN=hirsel.ai",
            "-keyout", "fixture.key", "-out", "fixture.csr")
    (directory / "extensions").write_text(
        "basicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n"
        "subjectAltName=DNS:hirsel.ai,DNS:github.com,DNS:localhost,IP:127.0.0.1\n"
    )
    openssl("x509", "-req", "-in", "fixture.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
            "-CAcreateserial", "-days", "2", "-extfile", "extensions", "-out", "fixture.pem")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(directory / "fixture.pem", directory / "fixture.key")
    return context


def read_headers(stream):
    method, path, _ = stream.readline().decode("ascii").split()
    headers = {}
    while line := stream.readline():
        if line == b"\r\n":
            break
        name, value = line.decode("ascii").split(":", 1)
        headers[name.lower()] = value.strip()
    return method, path, headers


class ReleaseProxy(socketserver.ThreadingTCPServer):
    daemon_threads = True

    def __init__(self, context):
        super().__init__(("127.0.0.1", 0), ProxyHandler)
        self.context = context
        self.routes = {}
        self.requests = []
        self.connects = []
        self.failures = []

    @property
    def url(self):
        return f"http://proxy-user:proxy-secret@127.0.0.1:{self.server_address[1]}"

    def response(self, host, path, body=b"", *, status=200, framing="length", location=None):
        self.routes[(host, path)] = (status, body, framing, location)

    def catalog(self, stable, latest, inventory):
        def pointer(tag):
            return None if tag is None else dict(tag="v" + tag, sums_sha256=sha256(inventory[tag]).hexdigest())
        self.response(ORIGIN, CATALOG, json.dumps(
            dict(v=1, stable=pointer(stable), latest=pointer(latest))
        ).encode())

    def take_requests(self, expected, connects=None):
        assert not self.failures, self.failures
        assert self.requests == expected, (self.requests, expected)
        assert self.connects == (connects if connects is not None else [host for host, _ in expected])
        self.requests.clear()
        self.connects.clear()


def answer(server, tls, host):
    with tls.makefile("rb") as stream:
        method, path, headers = read_headers(stream)
    server.requests.append((host, path))
    assert method == "GET"
    assert not {"authorization", "proxy-authorization", "cookie"} & headers.keys()
    assert headers["host"] + ("" if ":" in headers["host"] else ":443") == host
    status, body, framing, location = server.routes[host, path]
    parts = [f"HTTP/1.1 {status} Fixture\r\n", "Connection: close\r\n"]
    if location is not None:
        parts.append(f"Location: {location}\r\n")
    if framing == "chunked":
        parts.append("Transfer-Encoding: chunked\r\n")
        body = f"{len(body):x}\r\n".encode() + body + b"\r\n0\r\n\r\n"
    elif framing == "truncated":
        parts.append(f"Content-Length: {len(body) + 4}\r\n")
    elif framing == "oversized":
        parts.append(f"Content-Length: {3 << 30}\r\n")
    else:
        length = body.stat().st_size if isinstance(body, Path) else len(body)
        parts.append(f"Content-Length: {length}\r\n")
    tls.sendall("".join(parts).encode() + b"\r\n")
    if isinstance(body, Path):
        with body.open("rb") as archive:
            while block := archive.read(1 << 20):
                tls.sendall(block)
    else:
        tls.sendall(body)
    # Deliver a close_notify so a truncated HTTP body reaches the framing check.
    try:
        tls.unwrap()
    except (ssl.SSLError, OSError):
        pass


class DirectHandler(socketserver.BaseRequestHandler):
    """A loopback origin reached without the proxy, recorded in the proxy's ledger."""
    def handle(self):
        ledger = self.server.ledger
        try:
            self.request.settimeout(10)
            with ledger.context.wrap_socket(self.request, server_side=True) as tls:
                answer(ledger, tls, f"localhost:{self.server.server_address[1]}")
        except Exception as error:
            ledger.failures.append(repr(error))


class Direct(socketserver.ThreadingTCPServer):
    daemon_threads = True

    def __init__(self, ledger):
        super().__init__(("127.0.0.1", 0), DirectHandler)
        self.ledger = ledger


class ProxyHandler(socketserver.BaseRequestHandler):
    def handle(self):
        try:
            self.request.settimeout(10)
            with self.request.makefile("rb") as stream:
                method, host, headers = read_headers(stream)
            self.server.connects.append(host)
            assert method == "CONNECT" and host in (ORIGIN, ASSETS), (method, host)
            assert headers.get("proxy-authorization", "").startswith("Basic ")
            self.request.sendall(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            with self.server.context.wrap_socket(self.request, server_side=True) as tls:
                answer(self.server, tls, host)
        except ssl.SSLError as error:
            # A client refusing the certificate either alerts or closes the handshake.
            if not any(reason in str(error) for reason in ("UNKNOWN_CA", "UNEXPECTED_EOF")):
                self.server.failures.append(str(error))
        except Exception as error:
            self.server.failures.append(repr(error))


@contextmanager
def serving(proxy):
    thread = threading.Thread(target=proxy.serve_forever)
    thread.start()
    try:
        yield proxy
    finally:
        proxy.shutdown()
        proxy.server_close()
        thread.join()


def register(tree, target):
    targets = [
        ("x86_64-unknown-linux-gnu", "Linux", "X86_64"),
        ("aarch64-unknown-linux-gnu", "Linux", "Aarch64"),
        ("aarch64-apple-darwin", "Macos", "Aarch64"),
        ("aarch64-apple-ios", "Ios", "Aarch64"),
        ("aarch64-apple-ios-sim", "Ios", "Aarch64"),
        ("wasm32-unknown-unknown", "Freestanding", "Wasm32"),
    ]
    source_targets = [dict(triple=triple, os=os_, arch=arch,
                           layout="form-wasm32-v1" if arch == "Wasm32" else "form-le64-v1")
                      for triple, os_, arch in targets]
    runtimes = [dict(target=target, observation="none", record=False, embedded=False,
                     path="runtime/test-runtime-identity/libhirsel_core_rt.a")]
    write_json(tree / "hirsel-core-toolchain.json",
               dict(version=9, prepared={}, source_targets=source_targets, products={}, runtimes=runtimes,
                    exec_helpers={}, links={}))


def link_binary(driver, dest):
    driver = Path(driver).resolve()
    try:
        os.link(driver, dest)
    except OSError:
        shutil.copy2(driver, dest)


def make_install(driver, prefix, current, target):
    tree = prefix / "versions" / current
    tree.mkdir(parents=True)
    (prefix / "bin").mkdir()
    (prefix / ".install").mkdir(mode=0o700)
    link_binary(driver, tree / "hirsel")
    (prefix / "bin/hirsel").symlink_to("../current/hirsel")
    (prefix / "current").symlink_to(f"versions/{current}")
    write_json(prefix / ".install/owner.json", dict(v=1, install_id=INSTALL_ID))
    write_json(tree / "hirsel-build.json", dict(commit="1" * 40, hirsel_sha256="2" * 64))
    register(tree, target)
    receipt = dict(v=1, product="hirsel", install_id=INSTALL_ID, method="standalone",
                   installed_by="install.sh", version=current, target=target,
                   archive_sha256=CHECKSUM, prefix=str(prefix),
                   path=dict(policy="no-modify", status="skipped"))
    write_json(tree / "install-receipt.json", receipt)
    return tree, receipt


def snapshot(prefix):
    def entry(path):
        if path.is_symlink():
            return ("link", os.readlink(path))
        if path.is_dir():
            return ("dir", path.stat().st_mode)
        with path.open("rb") as stream:
            return ("file", path.stat().st_mode, file_digest(stream, "sha256").hexdigest())
    return {str(path.relative_to(prefix)): entry(path) for path in prefix.rglob("*")}


def parse_response(output, code, error=None, command="upgrade"):
    assert output.returncode == code, output
    assert not output.stderr, output
    assert output.stdout.endswith(b"\n") and output.stdout.count(b"\n") == 1
    envelope = json.loads(output.stdout)
    assert set(envelope) == {"v", "command", "contract", "exit", "target", "operation",
                             "outcome", "result", "error", "next"}
    assert envelope["v"] == 1 and envelope["command"] == command and envelope["exit"] == code
    assert envelope["operation"] is None and envelope["outcome"]["effect"] == "none"
    if error:
        assert envelope["result"] is None and envelope["error"]["code"] == error, envelope
        assert envelope["outcome"]["kind"] == {1: "Refused", 2: "Invalid", 75: "Blocked"}[code]
    else:
        assert envelope["error"] is None, envelope
    return envelope


def transport_laws(run, proxy, driver, root, target, current, prefix):
    stable, latest = VERSIONS
    inventory = {tag: write_release(root / "synthetic" / tag, tag) for tag in VERSIONS}
    for tag, sums in inventory.items():
        proxy.response(ASSETS, sums_path(tag), sums)
    before = snapshot(prefix)

    def result(args, code, status, selected, hits, channel="default", connects=None, **env):
        response = parse_response(run(driver, "upgrade", *args, "--json", **env), code)
        payload = response["result"]
        assert payload["status"] == status and payload["selected"] == selected, response
        assert payload["current"] == current and payload["channel"] == channel
        assert payload["prefix"] == str(prefix) and response["target"] == target
        assert payload["asset"] == f"hirsel-v{selected}-{target}.tar.gz"
        assert response["contract"] == ("plan" if "--dry-run" in args else "read")
        assert response["outcome"]["kind"] == ("Planned" if status == "planned" else "Observed")
        proxy.take_requests(hits, connects)
        return payload

    def rejected(args, code, error, hits, **env):
        response = parse_response(run(driver, "upgrade", *args, "--json", **env), code, error)
        assert "proxy-secret" not in str(response) and "redirect-secret" not in str(response)
        proxy.take_requests(hits)
        return response

    def hits(tag):
        return [(ORIGIN, CATALOG), (ASSETS, sums_path(tag))]

    proxy.catalog(None, latest, inventory)
    result(["--check"], 1, "available", latest, hits(latest))
    proxy.catalog(stable, latest, inventory)
    result(["--check"], 1, "available", stable, hits(stable))
    result(["--check", "--channel", "latest"], 1, "available", latest, hits(latest), "latest")

    selected = result(["--dry-run", "--version", latest], 0, "planned", latest,
                      [(ASSETS, sums_path(latest))], "exact")
    human = run(driver, "upgrade", "--dry-run", "--version", latest)
    assert not human.stderr and human.returncode == 0
    assert human.stdout.decode() == (
        f"Would install Hirsel {latest} (was {current}).\n"
        f"asset {selected['asset']}\nsha256 {selected['sha256']}\nprefix {prefix}\n"
    )
    proxy.take_requests([(ASSETS, sums_path(latest))])

    for tag, exact_status in [(current, "current"), ("0.1.0", "planned"),
                              (current + "+fixture", "planned")]:
        sums = checksum_row(tag, target)
        inventory[tag] = sums
        proxy.response(ASSETS, sums_path(tag), sums)
        result(["--dry-run", "--version", "v" + tag], 0, exact_status, tag,
               [(ASSETS, sums_path(tag))], "exact")
        proxy.catalog("0.1.0" if tag == "0.1.0" else None, tag, inventory)
        result(["--check"], 0, "current" if tag == current else "ahead", tag, hits(tag))

    other_target = next(item for item in TARGETS if item != target)
    proxy.response(ASSETS, sums_path(latest), checksum_row(latest, other_target))
    pin = ["--check", "--version", latest]
    exact_hits = [(ASSETS, sums_path(latest))]
    rejected(pin, 1, "UnsupportedHost", exact_hits)
    proxy.response(ASSETS, sums_path(latest), checksum_row(latest, target), framing="chunked")
    result(pin, 1, "available", latest, exact_hits, "exact")
    for body, framing in [(checksum_row(latest, target) * 2, "length"),
                          (checksum_row(latest, target)[:-1], "length"),
                          (checksum_row(latest, target), "truncated")]:
        proxy.response(ASSETS, sums_path(latest), body, framing=framing)
        rejected(pin, 1, "IntegrityFailure", exact_hits)
    for status, exit_, code in [(404, 1, "ReleaseMissing"), (429, 75, "Unavailable")]:
        proxy.response(ASSETS, sums_path(latest), status=status)
        rejected(pin, exit_, code, exact_hits)
    proxy.response(ASSETS, sums_path(latest), status=302,
                   location="http://hirsel.ai/path?redirect-secret")
    rejected(pin, 75, "Unavailable", exact_hits)
    loop = sums_path(latest) + "?redirect-secret"
    proxy.response(ASSETS, sums_path(latest), status=302, location=loop)
    proxy.response(ASSETS, loop, status=302, location=loop)
    rejected(pin, 75, "Unavailable", exact_hits + [(ASSETS, loop)] * 5)

    proxy.response(ASSETS, sums_path(latest), status=302,
                   location="https://hirsel.ai/sums?redirect-secret")
    proxy.response(ORIGIN, "/sums?redirect-secret", inventory[latest])
    result(pin, 1, "available", latest, exact_hits + [(ORIGIN, "/sums?redirect-secret")], "exact")

    with serving(Direct(proxy)) as direct:
        origin = f"localhost:{direct.server_address[1]}"
        proxy.response(ASSETS, sums_path(latest), status=302, location=f"https://{origin}/sums")
        proxy.response(origin, "/sums", inventory[latest])
        result(pin, 1, "available", latest, exact_hits + [(origin, "/sums")], "exact",
               connects=[ASSETS], NO_PROXY="localhost")
        proxy.take_requests([])

    proxy.response(ORIGIN, CATALOG, b'{"v":1,"stable":null}')
    rejected(["--check"], 1, "IntegrityFailure", [(ORIGIN, CATALOG)])
    proxy.catalog(stable, latest, inventory)
    proxy.response(ASSETS, sums_path(stable), checksum_row(stable, target))
    rejected(["--check"], 1, "IntegrityFailure", hits(stable))

    proxy.response(ASSETS, sums_path(current), checksum_row(current, target, "c" * 64))
    rejected(["--check", "--version", current], 1, "IntegrityFailure", [(ASSETS, sums_path(current))])
    assert snapshot(prefix) == before

    history_path = prefix / ".install/history.json"
    write_json(history_path, dict(v=1, install_id=INSTALL_ID, previous=None, tags={"v" + stable: "d" * 64},
                                  inventory_sha256={"v" + stable: "e" * 64}))
    retained_before = snapshot(prefix)
    rejected(["--check", "--version", stable], 1, "IntegrityFailure", [(ASSETS, sums_path(stable))])
    assert snapshot(prefix) == retained_before
    history_path.unlink()

    untrusted = run(driver, "upgrade", *pin, "--json", SSL_CERT_FILE=str(root / "invalid-ca"))
    parse_response(untrusted, 75, "Unavailable")
    proxy.take_requests([], connects=[ASSETS])


def ownership_laws(run, proxy, driver, root, source, target, current, prefix, tree, receipt):
    def observed(executable, method, **env):
        result = parse_response(run(executable, "version", "--json", **env), 0, command="version")["result"]
        assert result["install_method"] == method, result
        return result

    def refused(executable, code, error, next_text=None, **env):
        response = parse_response(run(executable, "upgrade", "--check", "--json", **env), code, error)
        if next_text is not None:
            assert response["next"] == [next_text], response
        assert response["contract"] == "read"
        return response

    registered = observed(driver, "standalone")
    assert registered == dict(version=current, commit="1" * 40, compiler=source,
                              toolchain_sha256=CHECKSUM, target=target, install_prefix=str(prefix),
                              install_method="standalone", receipt=str(tree / "install-receipt.json"))
    human = run(driver, "version")
    assert human.returncode == 0 and not human.stderr
    assert human.stdout.decode() == (
        f"hirsel {current}\ncommit {'1' * 40}\ncompiler {source}\n"
        f"toolchain sha256 {CHECKSUM}\ntarget {target}\nprefix {prefix}\n"
        f"install standalone\nreceipt {tree / 'install-receipt.json'}\n"
    )
    legacy = run(driver, "--version")
    assert legacy.returncode == 0 and not legacy.stderr
    assert legacy.stdout.decode() == (
        f"hirsel {current}\ncompiler {source}\ndocs https://hirsel.ai\n"
        f"runtime {target} test-runtime-identity\n"
    )
    # `env` reads user configuration by design; the poisoned one is for the updater laws.
    clean_home = root / "clean-home"
    clean_home.mkdir()
    env = run(driver, "env", "--json", HOME=str(clean_home))
    assert env.returncode == 0, env
    existing = json.loads(env.stdout)
    assert existing["installed_root"] == str(tree) and "toolchain_sha256" not in existing

    for field, value in [("prefix", str(root / "somewhere else")),
                         ("install_id", "1" * 32), ("target", "unsupported")]:
        write_json(tree / "install-receipt.json", {**receipt, field: value})
        result = observed(driver, "unknown")
        assert result["receipt"] is None and result["toolchain_sha256"] is None
        refused(driver, 1, "UnownedPrefix")
    (tree / "install-receipt.json").write_text("{")
    observed(driver, "unknown")
    refused(driver, 1, "UnownedPrefix")
    write_json(tree / "install-receipt.json", receipt)

    public = prefix / "current"
    active = prefix / "versions/0.0.1"
    active.mkdir()
    link_binary(driver, active / "hirsel")
    write_json(active / "install-receipt.json", dict(receipt, version="0.0.1"))
    public.unlink()
    public.symlink_to("versions/0.0.1")
    assert observed(tree / "hirsel", "standalone")["receipt"] == str(tree / "install-receipt.json")
    refused(tree / "hirsel", 2, "StaleInstall",
            "'" + str(driver).replace("'", "'\\''") + "' upgrade")
    public.unlink()
    public.symlink_to(f"versions/{current}")

    alias = prefix / "bin/hirsel"
    alias.unlink()
    alias.symlink_to(tree / "hirsel")
    refused(tree / "hirsel", 1, "UnownedPrefix")
    alias.unlink()
    alias.symlink_to("../current/hirsel")

    prefix.chmod(0o500)
    refused(driver, 75, "Filesystem")
    prefix.chmod(0o755)
    (prefix / "unrelated-file").write_text("owned by the user")

    legacy_prefix = root / "legacy prefix"
    legacy_tree, _ = make_install(driver, legacy_prefix, current, target)
    shutil.rmtree(legacy_prefix / ".install")
    (legacy_tree / "install-receipt.json").unlink()
    legacy_bin = legacy_prefix / "bin/hirsel"
    observed(legacy_bin, "legacy-standalone")
    refused(legacy_bin, 1, "UnownedPrefix",
            f"curl -fsSL https://hirsel.ai/install.sh | env HIRSEL_INSTALL_DIR='{legacy_prefix}' sh")

    loose = root / "copied-hirsel"
    link_binary(driver, loose)
    observed(loose, "unknown")
    refused(loose, 1, "UnownedPrefix")

    keg = root / "custom brew/Cellar/hirsel-tools/1.2.3_1"
    keg.mkdir(parents=True)
    brew_tree, _ = make_install(driver, keg / "toolchain", current, target)
    brew = brew_tree / "hirsel"
    write_json(keg / "INSTALL_RECEIPT.json", dict(source=dict(
        path="/custom/tap/Formula/hirsel-tools.rb", tap="fixture/tools",
        versions=dict(stable="1.2.3")
    )))
    observed(brew, "homebrew")
    for mode in ((), ("--check",), ("--dry-run",)):
        answer = parse_response(
            run(brew, "upgrade", *mode, "--json"), 1, "ExternallyManaged"
        )
        assert answer["next"] == ["brew upgrade fixture/tools/hirsel-tools"], answer

    pacman = root / "pacman"
    pacman.write_text(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$PACMAN_LOG\"\n"
        'case "$1" in -Qqo) printf \'%s\\n\' hirsel-exact-pkg;; '
        '-Qn) test "$SYNC_PACKAGE" = yes;; *) exit 15;; esac\n'
    )
    pacman.chmod(0o755)
    log = root / "pacman.log"
    env = dict(PATH=str(root), PACMAN_LOG=str(log))
    observed(loose, "unknown", **env)
    assert not log.exists()
    refused(loose, 1, "UnownedPrefix", **env, SYNC_PACKAGE="yes")
    observed(tree / "hirsel", "standalone", **env)
    proxy.response(ASSETS, sums_path(current), checksum_row(current, target))
    response = parse_response(
        run(tree / "hirsel", "upgrade", "--version", current, "--check", "--json", **env), 0
    )
    assert response["result"]["status"] == "current", response
    assert not log.exists(), "a non-pacman installation started pacman"
    proxy.take_requests([(ASSETS, sums_path(current))])


def zero_network_laws(run, proxy, driver, source):
    for args in [("version",), ("version", "--json"), ("--version",),
                 ("help",), ("help", "upgrade", "--json"), ("upgrade", "--help"),
                 ("lsp",), ("build",), ("test",), ("run",)]:
        output = run(driver, *args)
        if args[0] in ("build", "test", "run"):
            assert output.returncode != 0 and output.stderr, output
        else:
            assert output.returncode == 0, (args, output)
        proxy.take_requests([])
    for args in [
        ("--check", "--dry-run"), ("--check", "--check"),
        ("--version", "vv1.0.0"), ("--version", "1.0"), ("--version", "1.0.0 "),
        ("--version", "1.0.0/x"), ("--version", ""), ("--version", ">1.0.0"),
        ("--version", "1.0.0", "--channel", "latest"), ("--version",),
        ("--check", "operand"), ("--unknown",), ("--json",),
    ]:
        parse_response(run(driver, "upgrade", *args, "--json"), 2, "InvalidInput")
        proxy.take_requests([])
    help_ = json.loads(run(driver, "help", "upgrade", "--json").stdout)["result"]
    assert help_["usage"] == "upgrade [--check | --dry-run] [--version <ver> | --channel <name>] [--json]"
    assert {option["names"][0] for option in help_["options"]} == {
        "--check", "--dry-run", "--version", "--channel", "--json", "--help",
    }
    assert all(option["multiplicity"] == "once" for option in help_["options"]
               if option["names"][0] != "--help")
    parse_response(run(driver, "version", "--json", "--json"), 2, "InvalidInput", "version")
    response = parse_response(run(source, "version", "--json"), 0, command="version")
    legacy = run(source, "--version")
    assert legacy.stdout.splitlines()[0] == f"hirsel {response['result']['version']}".encode()
    assert response["result"]["toolchain_sha256"] is None
    proxy.take_requests([])


def main():
    os.umask(0o022)
    source = Path(os.environ["HIRSEL_UPGRADE_TEST_DRIVER"]).resolve()
    with tempfile.TemporaryDirectory(prefix="hirsel-upgrade-read-") as temp:
        root = Path(temp).resolve()
        cwd = root / "project"
        cwd.mkdir()
        (cwd / "hirsel.hcfg").write_text("poisoned project")
        home = root / "isolated-home"
        (home / ".config/hirsel").mkdir(parents=True)
        (home / ".config/hirsel/config.hcfg").write_text("poisoned user config")
        with serving(ReleaseProxy(openssl_ca(root))) as proxy:
            def run(executable, *args, **env):
                env = {"HOME": str(home), "PATH": "/does-not-exist", "LC_ALL": "C",
                       "SSL_CERT_FILE": str(root / "ca.pem"), "HTTPS_PROXY": proxy.url, **env}
                return subprocess.run([str(executable), *args], cwd=cwd, env=env,
                                      input=b"", capture_output=True, timeout=30)
            initial = parse_response(run(source, "version", "--json"), 0, command="version")["result"]
            current, target = initial["version"], initial["target"]
            prefix = root / "quoted ' prefix"
            tree, receipt = make_install(source, prefix, current, target)
            driver = prefix / "bin/hirsel"
            zero_network_laws(run, proxy, driver, source)
            ownership_laws(run, proxy, driver, root, initial["compiler"], target, current, prefix, tree, receipt)
            transport_laws(run, proxy, driver, root, target, current, prefix)
    print("upgrade read laws passed")


if __name__ == "__main__":
    main()
