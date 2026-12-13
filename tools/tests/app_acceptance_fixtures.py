#!/usr/bin/env python3
"""Isolated, deterministic, G-150-clean fixtures and harness helpers for G-160 App acceptance.

IMPORTANT — Harness Self-Tests vs. Product Acceptance Checks:
  This module provides reusable Verification building blocks and staged workspaces ready to
  bind against Compiler's integrated `app.hirsel` candidate binary once available. Unit tests
  in `test_app_acceptance_fixtures.py` are strictly **harness self-tests** validating these
  helpers in isolation; they are NOT product acceptance checks and do NOT prove compiler,
  runtime, deployment, or installation behavior on the `hirsel` binary.

Provides:
  - Staged `app.hirsel` reference workspaces (`notes` mixed app with typed consumers, real
    `Place` member, real `Program.grants`, and `tools/indexer_v2` for `private_tool_change`;
    `render` local-only CLI with `ReadOnlyDir` + `Stdout` and no `Net`; plus mutation cases).
  - Isolated loopback frontend tool fixture (HTTP + RFC 6455 WebSocket, ephemeral port restart,
    session/generation-fenced readiness announcements, stale-event rejection).
  - Isolated loopback peer fixtures (non-HTTP cyclic TCP peer pair and an independently owned
    shared daemon that survives client attachment and exit).
  - Real CLI byte-piping, Linux PTY controlling-terminal ownership (`TIOCSCTTY`, foreground
    `tcgetpgrp`, and `CTRL-C`/`SIGINT` delivery), and movable installed-bundle helpers.
  - Non-destructive legacy public author-input removal-sweep scanner for APP-9 cutover checks.
"""

from __future__ import annotations

import base64
from dataclasses import dataclass
import fcntl
import hashlib
import http.server
import json
import os
from pathlib import Path
import pty
import re
import select
import shutil
import signal
import socket
import struct
import subprocess
import termios
import threading
import time
from typing import Callable


WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

try:
    from .app_acceptance_workspaces import (
        NOTES_APP_HIRSEL,
        NOTES_MUTATIONS,
        RENDER_APP_HIRSEL,
        render_notes_variant,
        stage_notes_workspace,
        stage_render_workspace,
    )
except ImportError:
    from app_acceptance_workspaces import (  # type: ignore[no-redef]
        NOTES_APP_HIRSEL,
        NOTES_MUTATIONS,
        RENDER_APP_HIRSEL,
        render_notes_variant,
        stage_notes_workspace,
        stage_render_workspace,
    )


# ---- Isolated loopback frontend tool fixture (Case 6) ----


@dataclass(frozen=True)
class ReadyAnnouncement:
    session_id: str
    generation: int
    declared_input: str
    endpoint: str


class ReadyChannelGate:
    """Session- and generation-fenced readiness registry matching APP-6."""

    def __init__(self, session_id: str, declared_input: str):
        self.session_id = session_id
        self.declared_input = declared_input
        self.active_generation = 0
        self.active_endpoint: str | None = None

    def begin_generation(self) -> int:
        self.active_generation += 1
        self.active_endpoint = None
        return self.active_generation

    def announce(self, event: ReadyAnnouncement) -> bool:
        if event.session_id != self.session_id:
            return False
        if event.declared_input != self.declared_input:
            return False
        if event.generation != self.active_generation:
            return False
        self.active_endpoint = event.endpoint
        return True


def _ws_accept_header(key: str) -> str:
    digest = hashlib.sha1((key.strip() + WS_GUID).encode("ascii")).digest()
    return base64.b64encode(digest).decode("ascii")


def _encode_ws_text(payload: bytes) -> bytes:
    length = len(payload)
    if length >= 126:
        raise ValueError("fixture supports small WebSocket frames (< 126 bytes)")
    return bytes([0x81, length]) + payload


class IsolatedFrontendTool:
    """Loopback HTTP + RFC 6455 WebSocket server supporting restart on a new port."""

    def __init__(self, session_id: str, declared_input: str = "frontend:/"):
        self.gate = ReadyChannelGate(session_id, declared_input)
        self._server: http.server.ThreadingHTTPServer | None = None
        self._thread: threading.Thread | None = None
        self.generation = 0
        self.port: int | None = None

    @property
    def origin(self) -> str:
        if self.port is None:
            raise RuntimeError("frontend tool is not running")
        return f"http://127.0.0.1:{self.port}"

    def start(self) -> ReadyAnnouncement:
        self.stop()
        gen = self.gate.begin_generation()
        self.generation = gen

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, format, *args):  # noqa: A002
                return

            def do_GET(self):  # noqa: N802
                if self.headers.get("Upgrade", "").lower() == "websocket":
                    key = self.headers.get("Sec-WebSocket-Key", "")
                    accept = _ws_accept_header(key)
                    reply = (
                        "HTTP/1.1 101 Switching Protocols\r\n"
                        "Upgrade: websocket\r\n"
                        "Connection: Upgrade\r\n"
                        f"Sec-WebSocket-Accept: {accept}\r\n\r\n"
                    ).encode("ascii")
                    self.connection.sendall(reply)
                    self.connection.sendall(_encode_ws_text(f"gen:{gen}".encode("ascii")))
                    return
                body = json.dumps({"generation": gen, "path": self.path}).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        server.daemon_threads = True
        self._server = server
        self.port = server.server_address[1]
        self._thread = threading.Thread(target=server.serve_forever, daemon=True)
        self._thread.start()
        event = ReadyAnnouncement(
            session_id=self.gate.session_id,
            generation=gen,
            declared_input=self.gate.declared_input,
            endpoint=self.origin,
        )
        assert self.gate.announce(event)
        return event

    def stop(self) -> None:
        if self._server is not None:
            self._server.shutdown()
            self._server.server_close()
            self._server = None
        if self._thread is not None:
            self._thread.join(timeout=5.0)
            self._thread = None
        self.port = None
        self.gate.active_endpoint = None


def ws_connect_and_read_text(host: str, port: int, path: str = "/ws") -> str:
    """Minimal RFC 6455 client handshake and single small text frame read on loopback."""
    key = base64.b64encode(b"0123456789abcdef").decode("ascii")
    expected_accept = _ws_accept_header(key)
    request = (
        f"GET {path} HTTP/1.1\r\n"
        f"Host: {host}:{port}\r\n"
        "Upgrade: websocket\r\n"
        "Connection: Upgrade\r\n"
        f"Sec-WebSocket-Key: {key}\r\n"
        "Sec-WebSocket-Version: 13\r\n\r\n"
    ).encode("ascii")
    with socket.create_connection((host, port), timeout=5.0) as sock:
        sock.sendall(request)
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = sock.recv(4096)
            if not chunk:
                raise EOFError("closed during WebSocket handshake")
            buf += chunk
        header, rest = buf.split(b"\r\n\r\n", 1)
        header_text = header.decode("ascii")
        if "101 Switching Protocols" not in header_text or expected_accept not in header_text:
            raise ValueError(f"unexpected WebSocket handshake: {header_text!r}")
        while len(rest) < 2:
            rest += sock.recv(4096)
        opcode = rest[0] & 0x0F
        length = rest[1] & 0x7F
        if opcode != 0x1:
            raise ValueError(f"expected text frame opcode 1, got {opcode}")
        while len(rest) < 2 + length:
            rest += sock.recv(4096)
        return rest[2 : 2 + length].decode("utf-8")


# ---- Isolated loopback peer & independent daemon fixtures (Case 5) ----


class IsolatedTcpPeer:
    """Private non-HTTP length-prefixed TCP peer with optional cyclic peer reference."""

    def __init__(self, name: str):
        self.name = name
        self.peer_address: tuple[str, int] | None = None
        self._sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self._sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._sock.bind(("127.0.0.1", 0))
        self._sock.listen(16)
        self._sock.settimeout(0.2)
        self.address: tuple[str, int] = self._sock.getsockname()
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self.handled = 0

    def start(self) -> None:
        self._thread.start()

    def _serve(self) -> None:
        while not self._stop.is_set():
            try:
                conn, _ = self._sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            with conn:
                header = conn.recv(4)
                if len(header) != 4:
                    continue
                (size,) = struct.unpack(">I", header)
                payload = conn.recv(size).decode("utf-8", errors="replace")
                self.handled += 1
                peer_str = f"{self.peer_address[0]}:{self.peer_address[1]}" if self.peer_address else "none"
                reply = f"{self.name}:ack:{payload}:peer={peer_str}".encode("utf-8")
                conn.sendall(struct.pack(">I", len(reply)) + reply)

    def send_to(self, target: tuple[str, int], message: str) -> str:
        raw = message.encode("utf-8")
        with socket.create_connection(target, timeout=5.0) as sock:
            sock.sendall(struct.pack(">I", len(raw)) + raw)
            header = sock.recv(4)
            (size,) = struct.unpack(">I", header)
            return sock.recv(size).decode("utf-8")

    def stop(self) -> None:
        self._stop.set()
        try:
            self._sock.close()
        except OSError:
            pass
        self._thread.join(timeout=5.0)


def create_cyclic_peer_pair() -> tuple[IsolatedTcpPeer, IsolatedTcpPeer]:
    """Allocate two non-HTTP private TCP peers with pre-bound cyclic addresses."""
    alpha = IsolatedTcpPeer("peer-alpha")
    beta = IsolatedTcpPeer("peer-beta")
    alpha.peer_address = beta.address
    beta.peer_address = alpha.address
    alpha.start()
    beta.start()
    return alpha, beta


# ---- Real CLI byte-piping, PTY terminal, and movable bundle helpers (Cases 2 & 4) ----


@dataclass(frozen=True)
class CliResult:
    returncode: int
    stdout: bytes
    stderr: bytes


def run_cli_bytes(
    command: list[str],
    *,
    stdin_bytes: bytes = b"",
    env: dict[str, str] | None = None,
    cwd: Path | None = None,
    timeout: float = 30.0,
) -> CliResult:
    """Execute a real process piping raw bytes through stdin/stdout/stderr."""
    proc = subprocess.run(
        command,
        input=stdin_bytes,
        capture_output=True,
        env=env,
        cwd=cwd,
        timeout=timeout,
    )
    return CliResult(returncode=proc.returncode, stdout=proc.stdout, stderr=proc.stderr)


@dataclass(frozen=True)
class PtyResult:
    returncode: int
    output: bytes
    child_pid: int
    child_pgid: int
    foreground_pgrp: int | None


def run_in_pty(
    command: list[str],
    *,
    send_bytes: bytes = b"",
    wait_for_output_before_send: bytes | None = None,
    env: dict[str, str] | None = None,
    cwd: Path | None = None,
    timeout: float = 15.0,
) -> PtyResult:
    """Run a command attached to a real Linux PTY with controlling-terminal ownership.

    Creates a new session and acquires the slave PTY as the child's controlling terminal
    via `TIOCSCTTY`, records the PTY foreground process group (`os.tcgetpgrp`), and
    optionally writes `send_bytes` (e.g., `b"\\x03"` CTRL-C for real `SIGINT` delivery)
    after `wait_for_output_before_send` is observed.
    """
    master_fd, slave_fd = pty.openpty()
    output = bytearray()
    sent = False
    observed_fg_pgrp: int | None = None

    def _acquire_ctty() -> None:
        os.setsid()
        fcntl.ioctl(slave_fd, termios.TIOCSCTTY, 0)

    try:
        proc = subprocess.Popen(
            command,
            stdin=slave_fd,
            stdout=slave_fd,
            stderr=slave_fd,
            env=env,
            cwd=cwd,
            close_fds=True,
            preexec_fn=_acquire_ctty,
        )
        os.close(slave_fd)
        slave_fd = -1
        child_pgid = proc.pid
        if send_bytes and wait_for_output_before_send is None:
            try:
                observed_fg_pgrp = os.tcgetpgrp(master_fd)
            except OSError:
                pass
            os.write(master_fd, send_bytes)
            sent = True
        deadline = time.monotonic() + timeout
        while True:
            if observed_fg_pgrp is None:
                try:
                    fg = os.tcgetpgrp(master_fd)
                    if fg > 0:
                        observed_fg_pgrp = fg
                except OSError:
                    pass
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                proc.kill()
                raise TimeoutError(f"PTY command timed out: {command}")
            ready, _, _ = select.select([master_fd], [], [], min(0.05, remaining))
            if ready:
                try:
                    chunk = os.read(master_fd, 4096)
                except OSError:
                    break
                if not chunk:
                    break
                output.extend(chunk)
                if (
                    send_bytes
                    and not sent
                    and wait_for_output_before_send is not None
                    and wait_for_output_before_send in output
                ):
                    try:
                        observed_fg_pgrp = os.tcgetpgrp(master_fd)
                    except OSError:
                        pass
                    os.write(master_fd, send_bytes)
                    sent = True
            elif proc.poll() is not None:
                break
        rc = proc.wait(timeout=5.0)
        return PtyResult(
            returncode=rc,
            output=bytes(output),
            child_pid=proc.pid,
            child_pgid=child_pgid,
            foreground_pgrp=observed_fg_pgrp,
        )
    finally:
        if slave_fd >= 0:
            os.close(slave_fd)
        os.close(master_fd)


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def stage_movable_bundle(
    install_root: Path,
    *,
    helper_script: str = "#!/bin/sh\necho helper-ok:$1\n",
    asset_files: dict[str, bytes] | None = None,
) -> dict[str, object]:
    """Stage a movable installed bundle with install-root-relative helper & asset digests."""
    install_root = Path(install_root)
    (install_root / "bin").mkdir(parents=True, exist_ok=True)
    (install_root / "assets/themes").mkdir(parents=True, exist_ok=True)

    helper_rel = "bin/indexer-helper"
    helper_path = install_root / helper_rel
    helper_path.write_text(helper_script, encoding="utf-8")
    helper_path.chmod(0o755)

    assets = asset_files or {"assets/themes/default.json": b'{"theme":"neutral"}\n'}
    asset_digests: dict[str, str] = {}
    for rel, content in sorted(assets.items()):
        dest = install_root / rel
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(content)
        dest.chmod(0o444)
        asset_digests[rel] = sha256_file(dest)

    manifest = {
        "schema": "hirsel-movable-bundle-v1",
        "helpers": {
            "index": {
                "relative_image": helper_rel,
                "sha256": sha256_file(helper_path),
            }
        },
        "assets": asset_digests,
    }
    (install_root / "bundle-manifest.json").write_text(
        json.dumps(manifest, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    return manifest


def verify_movable_bundle(install_root: Path) -> tuple[bool, list[str]]:
    """Verify install-root-relative paths, no symlink/traversal escapes, and exact digests."""
    install_root = Path(install_root).resolve()
    manifest_path = install_root / "bundle-manifest.json"
    errors: list[str] = []
    if not manifest_path.is_file():
        return False, ["missing bundle-manifest.json"]
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))

    def check_entry(label: str, rel: str, expected_digest: str) -> None:
        rel_path = Path(rel)
        if rel_path.is_absolute() or ".." in rel_path.parts:
            errors.append(f"{label}: invalid relative path {rel!r}")
            return
        candidate = install_root / rel_path
        if candidate.is_symlink():
            errors.append(f"{label}: symlink escape refused for {rel!r}")
            return
        resolved = candidate.resolve()
        try:
            resolved.relative_to(install_root)
        except ValueError:
            errors.append(f"{label}: resolved path escapes install root for {rel!r}")
            return
        if not resolved.is_file():
            errors.append(f"{label}: missing file {rel!r}")
            return
        actual = sha256_file(resolved)
        if actual != expected_digest:
            errors.append(f"{label}: digest drift ({actual} != {expected_digest})")

    for profile, spec in sorted(manifest.get("helpers", {}).items()):
        check_entry(f"helper:{profile}", spec["relative_image"], spec["sha256"])
    for rel, expected in sorted(manifest.get("assets", {}).items()):
        check_entry(f"asset:{rel}", rel, expected)

    return not errors, errors


# ---- APP-9 removal-sweep scanner (non-destructive inventory helper) ----

LEGACY_AUTHOR_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("pkg_v1.Stack", re.compile(r"\bpkg_v1\.Stack\b")),
    ("StackMember", re.compile(r"\bStackMember\b")),
    ("StackRole", re.compile(r"\bStackRole\b")),
    (
        "Workspace.dev",
        re.compile(r"(?:\bWorkspace\s*\((?:[^()]|\([^()]*\))*\bdev\s*:|\bWorkspace\.dev\b)"),
    ),
    ("Workspace.dev_edges", re.compile(r"\bdev_edges\b")),
    ("DevPlace", re.compile(r"\bDevPlace\b")),
    ("DevArgument", re.compile(r"\bDevArgument\b")),
    ("DevSdk", re.compile(r"\bDevSdk\b")),
    ("hirsel_stack_bind", re.compile(r"\bstack\s+bind\b")),
    ("Deploy.serve", re.compile(r"\bDeploy\s*\((?:[^()]|\([^()]*\))*\bserve\s*:")),
    (
        "Package.deploy_places",
        re.compile(r"\bdeploy\s*:\s*Some\s*\(\s*Deploy\s*\((?:[^()]|\([^()]*\))*\bplaces\s*:"),
    ),
)

LEGACY_FILES_TO_REMOVE: tuple[str, ...] = (
    "crates/hirsel-config-schema/rules/pkg_v1.Stack.witness",
    "crates/hirsel-config-schema/fixtures/stack.hcfg",
    "crates/hirsel-config-schema/fixtures/front-stack.hcfg",
    "crates/hirsel-cli-operator/src/operator_cli/stack_bind.rs",
    "crates/hirsel-cli-operator/src/operator_cli/stack_bind_law.rs",
)

DEFAULT_REMOVAL_SCAN_PATHS: tuple[str, ...] = (
    "bench",
    "tools",
    "core/tools",
    "core/programs",
    "crates",
    "editors",
    "docs",
)


def scan_removal_sweep(
    repo_root: Path,
    *,
    scan_paths: tuple[str, ...] = DEFAULT_REMOVAL_SCAN_PATHS,
    exclude_files: frozenset[str] = frozenset({
        "tools/tests/app_acceptance_fixtures.py",
        "tools/tests/app_acceptance_workspaces.py",
        "tools/tests/test_app_acceptance_fixtures.py",
    }),
) -> dict[str, object]:
    """Return a structured report of remaining legacy public author inputs and files.

    Covers `bench`, `tools`, `core/tools`, `core/programs`, `crates` (including generated
    help text such as `crates/hirsel-cli-args/src/help_text.rs`), `editors`, and `docs`
    (including `docs/` top-level guides, specs, and generated `.txt`/`.json` help files).
    """
    repo_root = Path(repo_root)
    existing_legacy_files = [
        rel for rel in LEGACY_FILES_TO_REMOVE if (repo_root / rel).exists()
    ]
    pattern_hits: dict[str, list[str]] = {name: [] for name, _ in LEGACY_AUTHOR_PATTERNS}
    for rel_root in scan_paths:
        base = repo_root / rel_root
        if not base.exists():
            continue
        for file in sorted(base.rglob("*")):
            if not file.is_file() or file.is_symlink():
                continue
            rel = file.relative_to(repo_root).as_posix()
            if rel in exclude_files:
                continue
            if file.suffix not in (
                ".rs",
                ".py",
                ".hirsel",
                ".hcfg",
                ".md",
                ".txt",
                ".json",
                ".mjs",
                ".sh",
            ):
                continue
            try:
                text = file.read_text(encoding="utf-8", errors="ignore")
            except OSError:
                continue
            for name, regex in LEGACY_AUTHOR_PATTERNS:
                if regex.search(text):
                    pattern_hits[name].append(rel)
    return {
        "existing_legacy_files": existing_legacy_files,
        "pattern_hits": {k: sorted(set(v)) for k, v in pattern_hits.items()},
    }
