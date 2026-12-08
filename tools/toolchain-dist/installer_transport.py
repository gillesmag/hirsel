"""Drive install.sh's real curl against loopback HTTPS servers.

check-installer puts a `curl` wrapper first on PATH. The wrapper runs the real
curl with the installer's arguments unchanged. It adds only `--cacert` for a CA
made here, and `--connect-to` routes to loopback. Nothing leaves the host.
Each refusal case would install if the installer's transport policy were
missing, because every server it could reach serves the correct worker bytes.
The oracle is the servers' request log and the real curl's exit status.

usage: installer_transport.py WORK SHELL
"""
import http.server
import os
from pathlib import Path
import ssl
import subprocess
import sys
import threading
import time
from urllib.parse import urlsplit

work, shell = Path(sys.argv[1]), sys.argv[2]
script = work / "install.sh"
trace = Path(os.environ["TRACE"])
prefix = Path(os.environ["HIRSEL_INSTALL_DIR"])
worker = (work / "release" / "hirsel-install-x86_64-unknown-linux-gnu").read_bytes()
bootstrap = urlsplit(os.environ["BOOTSTRAP_URL"])
assert bootstrap.hostname == "github.com", bootstrap
# GitHub answers the release path with one 302 to its asset host.
ASSET_HOST = "release-assets.githubusercontent.com"
CURL_EXIT = {"ok": 0, "untrusted": 60, "too-many-redirects": 47, "http-404": 22, "downgrade": 1}

pki = work / "pki"
pki.mkdir()


def openssl(*args):
    subprocess.run(["openssl", *map(str, args)], cwd=pki, check=True, capture_output=True)


def authority(name):
    """A throwaway CA, trusted only by the --cacert the wrapper passes."""
    openssl("ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", f"{name}.key")
    openssl("req", "-x509", "-new", "-key", f"{name}.key", "-sha256", "-days", "1",
            "-subj", f"/CN=Hirsel installer test {name}",
            "-addext", "basicConstraints=critical,CA:TRUE",
            "-addext", "keyUsage=critical,keyCertSign,cRLSign", "-out", f"{name}.pem")


def leaf(name, ca):
    (pki / f"{name}.ext").write_text(
        f"subjectAltName=DNS:github.com,DNS:{ASSET_HOST},DNS:objects.githubusercontent.com\n"
        "basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\n"
        "extendedKeyUsage=serverAuth\nsubjectKeyIdentifier=hash\n"
        "authorityKeyIdentifier=keyid,issuer\n")
    openssl("ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", f"{name}.key")
    openssl("req", "-new", "-key", f"{name}.key", "-subj", "/CN=github.com", "-out", f"{name}.csr")
    openssl("x509", "-req", "-in", f"{name}.csr", "-CA", f"{ca}.pem", "-CAkey", f"{ca}.key",
            "-set_serial", "1", "-sha256", "-days", "1", "-extfile", f"{name}.ext", "-out", f"{name}.pem")


authority("trusted")
leaf("server", "trusted")
# The same names and key usage, but signed by a CA the client was never given.
authority("stranger")
leaf("impostor", "stranger")

requests = []
lock = threading.Lock()
scenario = {"name": "ok", "ready": None}


class Release(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        listener = self.server.label
        host = self.headers.get("Host", "")
        with lock:
            requests.append((listener, host, self.path))
            name = scenario["name"]
        if listener != "trusted":
            # Reached only if curl trusts the stranger CA or follows http.
            return self.send_bytes(200, worker)
        if name == "stall":
            Path(scenario["ready"]).touch()
            time.sleep(1)
            return
        if host == "github.com" and self.path == bootstrap.path:
            hops = {"ok": 1, "max-redirects": 5, "too-many-redirects": 6, "downgrade": 1, "http-404": 0}[name]
            if name == "http-404":
                return self.send_bytes(404, b"<!DOCTYPE html><html><body>Not Found</body></html>\n", "text/html")
            scheme = "http" if name == "downgrade" else "https"
            return self.redirect(f"{scheme}://{ASSET_HOST}/hop/{hops}")
        if host == ASSET_HOST and self.path.startswith("/hop/"):
            left = int(self.path.removeprefix("/hop/")) - 1
            if left:
                return self.redirect(f"https://{ASSET_HOST}/hop/{left}")
            return self.send_bytes(200, worker)
        self.send_bytes(404, b"unexpected request\n")

    def redirect(self, location):
        self.send_response(302)
        self.send_header("Location", location)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def send_bytes(self, status, body, kind="application/octet-stream"):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def serve(label, cert=None):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Release)
    server.daemon_threads = True
    server.label = label
    if cert:
        context = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
        context.load_cert_chain(pki / f"{cert}.pem", pki / f"{cert}.key")
        server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server.server_address[1]


ports = {"trusted": serve("trusted", "server"), "stranger": serve("stranger", "impostor"),
         "plain": serve("plain")}
temp = work / "tmp"
temp.mkdir()
status = work / "curl-status"
seen_worker = work / "worker-seen"
base_env = {key: value for key, value in os.environ.items()
            if key.lower() not in ("http_proxy", "https_proxy", "all_proxy", "no_proxy", "curl_ca_bundle")}
base_env.pop("HIRSEL_DOWNLOAD_BASE", None)
base_env.update(TMPDIR=str(temp), TEST_CA=str(pki / "trusted.pem"),
                PLAIN_PORT=str(ports["plain"]), CURL_STATUS=str(status),
                WORKER_SEEN=str(seen_worker))


def install(name, tls="trusted"):
    with lock:
        requests.clear()
        scenario["name"] = name
    trace.write_bytes(b"")
    status.unlink(missing_ok=True)
    seen_worker.unlink(missing_ok=True)
    result = subprocess.run([shell, script, "--no-modify-path"], env=dict(base_env, TLS_PORT=str(ports[tls])),
                            capture_output=True, text=True, timeout=60)
    with lock:
        seen = list(requests)
    return result, seen, int(status.read_text())


def refused(name, tls, curl_exit):
    result, seen, code = install(name, tls)
    context = f"{name}: exit {result.returncode}, curl {code}, requests {seen}\n{result.stderr}"
    assert result.returncode == 1 and code == curl_exit, context
    assert "cannot download pinned bootstrap worker" in result.stderr, context
    assert "checksum mismatch" not in result.stderr, context
    assert not trace.read_bytes() and not seen_worker.exists(), f"{name}: the worker ran"
    assert not list(temp.iterdir()), f"{name}: a partial download was left behind"
    assert not prefix.exists(), f"{name}: the prefix was created"
    return seen


expected_path = bootstrap.path
for name, hops in (("ok", 1), ("max-redirects", 5)):
    result, seen, code = install(name)
    assert result.returncode == 0 and code == CURL_EXIT["ok"], (name, result.returncode, code, result.stderr)
    assert seen == [("trusted", "github.com", expected_path)] + [
        ("trusted", ASSET_HOST, f"/hop/{left}") for left in range(hops, 0, -1)], (name, seen)
    assert trace.read_text().splitlines()[0] == "install", (name, trace.read_text())
    assert seen_worker.read_bytes() == worker, f"{name}: the executed worker differs from the served bytes"
    assert not list(temp.iterdir()), f"{name}: the private download directory leaked"

# The stranger serves the correct worker, so only certificate verification refuses it.
assert refused("ok", "stranger", CURL_EXIT["untrusted"]) == []
seen = refused("too-many-redirects", "trusted", CURL_EXIT["too-many-redirects"])
assert len(seen) == 6 and seen[-1] == ("trusted", ASSET_HOST, "/hop/2"), seen
# The plain listener serves the correct worker, so only --proto-redir refuses it.
assert refused("downgrade", "trusted", CURL_EXIT["downgrade"]) == [("trusted", "github.com", expected_path)]
assert refused("http-404", "trusted", CURL_EXIT["http-404"]) == [("trusted", "github.com", expected_path)]

# Cancelling during the download leaves no private directory behind.
ready = work / "fetching"
with lock:
    scenario.update(name="stall", ready=str(ready))
trace.write_bytes(b"")
with subprocess.Popen([shell, script], env=dict(base_env, TLS_PORT=str(ports["trusted"])),
                      stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
    deadline = time.monotonic() + 10
    while not ready.exists() and process.poll() is None and time.monotonic() < deadline:
        time.sleep(0.02)
    assert ready.is_file(), "worker fetch did not start"
    process.terminate()
    process.communicate(timeout=10)
    assert process.returncode == 1, process.returncode
assert not list(temp.iterdir()), "cancellation leaked the private directory"
assert not trace.read_bytes() and not prefix.exists()
