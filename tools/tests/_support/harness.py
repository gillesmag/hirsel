"""Shared network, TLS, embed-header, and Hirsel CLI helpers for tools/tests/."""

from __future__ import annotations

import json
from pathlib import Path
import re
import socket
import ssl
import subprocess
import time


ROOT = Path(__file__).resolve().parents[3]


def free_port(host: str = "127.0.0.1") -> int:
    """Reserve and release an ephemeral loopback TCP port."""
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind((host, 0))
        return sock.getsockname()[1]


def free_address(host: str = "127.0.0.1") -> str:
    """Return an ephemeral `host:port` string on loopback."""
    return f"{host}:{free_port(host)}"


def wait_tcp(host: str, port: int, timeout: float = 10.0, interval: float = 0.05) -> None:
    """Wait until a TCP listener accepts connections on `(host, port)`."""
    deadline = time.monotonic() + timeout
    while True:
        try:
            with socket.create_connection((host, port), timeout=1.0):
                return
        except OSError:
            if time.monotonic() >= deadline:
                raise
            time.sleep(interval)


def run_openssl(*args: str | Path, cwd: Path | None = None, data: bytes | None = None) -> bytes:
    """Invoke `openssl` with captured output and raise on non-zero exit."""
    return subprocess.run(
        ["openssl", *args],
        cwd=cwd,
        input=data,
        capture_output=True,
        check=True,
    ).stdout


def make_tls_ca(
    directory: Path,
    *,
    cn: str = "hirsel.ai",
    ca_cn: str = "Hirsel synthetic release root",
    sans: tuple[str, ...] = ("DNS:hirsel.ai", "DNS:github.com", "DNS:localhost", "IP:127.0.0.1"),
    days: int = 2,
) -> ssl.SSLContext:
    """Generate a throwaway RSA CA + server cert in `directory` and return a server SSLContext."""
    directory = Path(directory)
    run_openssl("req", "-new", "-x509", "-nodes", "-newkey", "rsa:2048", "-days", str(days),
                "-subj", f"/CN={ca_cn}", "-keyout", "ca.key", "-out", "ca.pem", cwd=directory)
    run_openssl("req", "-new", "-nodes", "-newkey", "rsa:2048", "-subj", f"/CN={cn}",
                "-keyout", "fixture.key", "-out", "fixture.csr", cwd=directory)
    (directory / "extensions").write_text(
        "basicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n"
        f"subjectAltName={','.join(sans)}\n"
    )
    run_openssl("x509", "-req", "-in", "fixture.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
                "-CAcreateserial", "-days", str(days), "-extfile", "extensions",
                "-out", "fixture.pem", cwd=directory)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(directory / "fixture.pem", directory / "fixture.key")
    return context


def extract_header_v2(root: Path | None = None) -> str:
    """Extract the canonical C11 `HEADER_V2` constant from `crates/hirsel-core-ids/src/embed.rs`."""
    base = ROOT if root is None else Path(root)
    src = (base / "crates/hirsel-core-ids/src/embed.rs").read_text()
    match = re.search(r'pub const HEADER_V2: &str = r#"([\s\S]*?)"#;', src)
    if not match:
        raise AssertionError("HEADER_V2 not found in crates/hirsel-core-ids/src/embed.rs")
    return match.group(1)


def run_hirsel_json(
    hirsel,
    *args,
    cwd=None,
    env=None,
    stdin=None,
    code: int = 0,
    fault: str | None = None,
    context=None,
):
    """Run a Hirsel CLI command, asserting exit code, optional fault substring, and JSON v2 envelope."""
    result = subprocess.run(
        [hirsel, *args],
        cwd=cwd,
        env=env,
        input=stdin,
        text=True,
        capture_output=True,
        check=False,
    )
    if result.returncode != code:
        detail = (args, result.returncode, result.stdout, result.stderr)
        if context is not None:
            detail = (*detail, context)
        raise AssertionError(detail)
    if fault:
        assert fault in result.stderr or fault in result.stdout, (args, result.stdout, result.stderr)
    if "--json" in args:
        reply = json.loads(result.stdout)
        assert (reply["v"], reply["exit"]) == (2, code), reply
        return reply
    return result.stdout
