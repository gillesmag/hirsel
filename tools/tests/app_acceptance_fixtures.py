#!/usr/bin/env python3
"""Isolated, deterministic, G-150-clean fixtures and harness helpers for G-160 App acceptance.

Provides reusable Verification building blocks ready to bind against Compiler's checked
`app.hirsel` integration candidate without depending on unreleased syntax or schemas:
  - Synthetic `app.hirsel` reference workspaces (`notes` mixed app, `render` local-only CLI,
    and negative/mutation case generators aligned with HIRSEL-APP-SPEC.md).
  - Isolated loopback frontend tool fixture (HTTP + RFC 6455 WebSocket, ephemeral port restart,
    session/generation-fenced readiness announcements, stale-event rejection).
  - Isolated loopback peer fixtures (non-HTTP cyclic TCP peer pair and an independently owned
    shared daemon that survives client attachment and exit).
  - Real CLI byte-piping, PTY terminal ownership, and movable installed-bundle verification
    helpers (install-root-relative digest manifest, relocation, tamper and escape refusal).
  - Non-destructive legacy public author-input removal-sweep scanner for APP-9 cutover checks.
"""

from __future__ import annotations

import base64
from dataclasses import dataclass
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
import threading
import time
from typing import Callable


WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

NOTES_APP_HIRSEL = """\
pub fn compose() -> app.App {
    let editor = app.program("editor", "desktop")
    let importer = app.program("import", "tools/importer")
    let sync = app.place("sync", "services/sync")
    let api = http.site("sync.example", sync)

    app.new("notes", [
        app.entry(editor),
        app.entry(importer),
        app.default(editor),
        app.host(sync),
        http.publish(api),

        app.assets(editor, "themes", "art/themes"),
        app.bundle(editor, "index", "tools/indexer"),
        app.optional(editor, "NOTES_SYNC", api),
        app.require(importer, "NOTES_SYNC", api),
    ])
}
"""

RENDER_APP_HIRSEL = """\
pub fn compose() -> app.App {
    let render = app.program("render", "cli")
    app.new("render", [
        app.entry(render),
        app.assets(render, "fonts", "assets/fonts"),
    ])
}
"""

# Mutation descriptors mirroring the 14 model cases + discovery/type negative cases.
NOTES_MUTATIONS: dict[str, tuple[tuple[str, str], ...]] = {
    "no_default": (('        app.default(editor),\n', ''),),
    "wrong_package_same_name": (
        ('app.default(editor),', 'app.default(app.program("editor", "other")),'),
    ),
    "double_default": (
        ('app.default(editor),', 'app.default(editor),\n        app.default(importer),'),
    ),
    "duplicate_key": (
        ('app.entry(importer),', 'app.entry(importer),\n        app.entry(editor),'),
    ),
    "missing_publication": (('        http.publish(api),\n', ''),),
    "missing_provider": (('        app.host(sync),\n', ''),),
    "two_instances_same_package": (
        (
            'app.host(sync),',
            'app.host(sync),\n        app.host(app.place("secondary", "services/sync")),',
        ),
    ),
    "helper_extraction": (
        (
            'pub fn compose() -> app.App {',
            'fn sync_place() -> app.Place { app.place("sync", "services/sync") }\n'
            'pub fn compose() -> app.App {',
        ),
        ('let sync = app.place("sync", "services/sync")', 'let sync = sync_place()'),
    ),
    "reordered_grouped": (
        (
            '    app.new("notes", [\n'
            '        app.entry(editor),\n'
            '        app.entry(importer),\n'
            '        app.default(editor),\n'
            '        app.host(sync),\n'
            '        http.publish(api),\n'
            '\n'
            '        app.assets(editor, "themes", "art/themes"),\n'
            '        app.bundle(editor, "index", "tools/indexer"),\n'
            '        app.optional(editor, "NOTES_SYNC", api),\n'
            '        app.require(importer, "NOTES_SYNC", api),\n'
            '    ])',
            '    app.new("notes", [\n'
            '        app.require(importer, "NOTES_SYNC", api),\n'
            '        app.group([\n'
            '            app.optional(editor, "NOTES_SYNC", api),\n'
            '            app.bundle(editor, "index", "tools/indexer"),\n'
            '            app.assets(editor, "themes", "art/themes"),\n'
            '        ]),\n'
            '        http.publish(api),\n'
            '        app.host(sync),\n'
            '        app.default(editor),\n'
            '        app.entry(importer),\n'
            '        app.entry(editor),\n'
            '    ])',
        ),
    ),
    "private_tool_change": (('"tools/indexer"', '"tools/indexer_v2"'),),
    "type_wrong_role": (('app.host(sync),', 'app.host(editor),'),),
    "type_wrong_endpoint": (
        ('app.optional(editor, "NOTES_SYNC", api)', 'app.optional(editor, "NOTES_SYNC", sync)'),
    ),
    "type_heterogeneous_list": (('app.entry(editor),', 'editor,'),),
}


def render_notes_variant(variant: str) -> str:
    """Return the `notes` app.hirsel source with a named spec mutation applied."""
    if variant == "baseline":
        return NOTES_APP_HIRSEL
    if variant not in NOTES_MUTATIONS:
        raise KeyError(f"unknown notes variant: {variant}")
    text = NOTES_APP_HIRSEL
    for old, new in NOTES_MUTATIONS[variant]:
        if text.count(old) != 1:
            raise ValueError(f"mutation {variant!r} expected 1 occurrence of {old!r}")
        text = text.replace(old, new, 1)
    return text


def stage_notes_workspace(root: Path, *, variant: str = "baseline") -> Path:
    """Create a synthetic G-150-clean `notes` workspace layout on disk."""
    root = Path(root)
    root.mkdir(parents=True, exist_ok=True)
    (root / "app.hirsel").write_text(render_notes_variant(variant), encoding="utf-8")
    (root / "hirsel.hcfg").write_text(
        'pkg_v1.Workspace(members: ["desktop", "tools/importer", "tools/indexer", "services/sync"])\n',
        encoding="utf-8",
    )
    packages = (
        ("desktop", "local/notes_editor"),
        ("tools/importer", "local/notes_importer"),
        ("tools/indexer", "local/notes_indexer"),
        ("services/sync", "local/notes_sync"),
    )
    for rel, pkg_name in packages:
        pkg_dir = root / rel
        pkg_dir.mkdir(parents=True, exist_ok=True)
        (pkg_dir / "hirsel.hcfg").write_text(
            f'pkg_v1.Package(\n'
            f'    name: "{pkg_name}",\n'
            f'    version: "0.1.0",\n'
            f'    min_hirsel: "0.5.0",\n'
            f'    charge: ChargeV1,\n'
            f'    sources: [("main.hirsel", "main")],\n'
            f'    dependencies: [],\n'
            f')\n',
            encoding="utf-8",
        )
        (pkg_dir / "main.hirsel").write_text(
            'pub fn main() -> Result[(), Exit] { Ok(()) }\n',
            encoding="utf-8",
        )
    themes = root / "art/themes"
    themes.mkdir(parents=True, exist_ok=True)
    (themes / "default.json").write_text('{"name":"neutral"}\n', encoding="utf-8")
    return root


def stage_render_workspace(root: Path) -> Path:
    """Create a synthetic G-150-clean local-only `render` workspace layout on disk."""
    root = Path(root)
    root.mkdir(parents=True, exist_ok=True)
    (root / "app.hirsel").write_text(RENDER_APP_HIRSEL, encoding="utf-8")
    (root / "hirsel.hcfg").write_text('pkg_v1.Workspace(members: ["cli"])\n', encoding="utf-8")
    cli_dir = root / "cli"
    cli_dir.mkdir(parents=True, exist_ok=True)
    (cli_dir / "hirsel.hcfg").write_text(
        'pkg_v1.Package(\n'
        '    name: "local/render_cli",\n'
        '    version: "0.1.0",\n'
        '    min_hirsel: "0.5.0",\n'
        '    charge: ChargeV1,\n'
        '    sources: [("main.hirsel", "main")],\n'
        '    dependencies: [],\n'
        ')\n',
        encoding="utf-8",
    )
    (cli_dir / "main.hirsel").write_text(
        'pub fn main() -> Result[(), Exit] { Ok(()) }\n',
        encoding="utf-8",
    )
    fonts = root / "assets/fonts"
    fonts.mkdir(parents=True, exist_ok=True)
    (fonts / "mono.txt").write_text("synthetic-font-metrics\n", encoding="utf-8")
    return root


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


def run_in_pty(
    command: list[str],
    *,
    send_bytes: bytes = b"",
    env: dict[str, str] | None = None,
    cwd: Path | None = None,
    timeout: float = 15.0,
) -> tuple[int, bytes]:
    """Run a command attached to a real Linux PTY to verify interactive terminal ownership."""
    master_fd, slave_fd = pty.openpty()
    output = bytearray()
    try:
        proc = subprocess.Popen(
            command,
            stdin=slave_fd,
            stdout=slave_fd,
            stderr=slave_fd,
            env=env,
            cwd=cwd,
            close_fds=True,
            start_new_session=True,
        )
        os.close(slave_fd)
        slave_fd = -1
        if send_bytes:
            os.write(master_fd, send_bytes)
        deadline = time.monotonic() + timeout
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                proc.kill()
                raise TimeoutError(f"PTY command timed out: {command}")
            ready, _, _ = select.select([master_fd], [], [], min(0.1, remaining))
            if ready:
                try:
                    chunk = os.read(master_fd, 4096)
                except OSError:
                    break
                if not chunk:
                    break
                output.extend(chunk)
            elif proc.poll() is not None:
                break
        return proc.wait(timeout=5.0), bytes(output)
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
    ("Workspace.dev_edges", re.compile(r"\bdev_edges\b")),
    ("DevPlace", re.compile(r"\bDevPlace\b")),
    ("DevArgument", re.compile(r"\bDevArgument\b")),
    ("DevSdk", re.compile(r"\bDevSdk\b")),
    ("hirsel_stack_bind", re.compile(r"\bstack\s+bind\b")),
    ("Deploy.serve", re.compile(r"\bDeploy\s*\([^)]*\bserve\s*:")),
)

LEGACY_FILES_TO_REMOVE: tuple[str, ...] = (
    "crates/hirsel-config-schema/rules/pkg_v1.Stack.witness",
    "crates/hirsel-config-schema/fixtures/stack.hcfg",
    "crates/hirsel-config-schema/fixtures/front-stack.hcfg",
    "crates/hirsel-cli-operator/src/operator_cli/stack_bind.rs",
    "crates/hirsel-cli-operator/src/operator_cli/stack_bind_law.rs",
)


def scan_removal_sweep(
    repo_root: Path,
    *,
    scan_paths: tuple[str, ...] = ("bench", "tools", "core/tools", "crates", "editors", "docs/spec"),
    exclude_files: frozenset[str] = frozenset({
        "tools/tests/app_acceptance_fixtures.py",
        "tools/tests/test_app_acceptance_fixtures.py",
    }),
) -> dict[str, object]:
    """Return a structured report of remaining legacy public author inputs and files."""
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
            if file.suffix not in (".rs", ".py", ".hirsel", ".hcfg", ".md", ".json", ".mjs", ".sh"):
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
