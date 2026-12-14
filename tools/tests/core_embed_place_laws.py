#!/usr/bin/env python3
"""Slice 2 real compiled Hirsel runner place laws:
- M2 durability (immediate stop->start, SIGKILL crash harness, corrupt store refused)
- M11 real host n_place refusal (PlaceCapacity(Room) -> subsequent valid start)
- M4 real dir_bases persistence & isolation, bogus XDG_DATA_HOME/HOME ignored, Secret env vs file
- M3 SubEnd.ClientCapacity on real subscription image
- m2 Welcome.target equals compiled target triple
- Differential: exact same call sequence through Embed ABI vs Standalone WebSocket yields identical Outcome bytes
"""
import argparse
import base64
import http.client
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import unittest

from tools.lib import hcfg
from tools.tests._support.harness import extract_header_v4, free_port as alloc_free_port

ROOT = Path(__file__).resolve().parents[2]
PLACE_DIR = ROOT / "crates/hirsel-core-rt/testdata/embed_place"
HOST_C = ROOT / "crates/hirsel-core-rt/testdata/embed_place_host.c"


def parse_kv(stdout: str) -> dict:
    res = {}
    for line in stdout.splitlines():
        if "=" in line:
            k, v = line.split("=", 1)
            res[k.strip()] = v.strip()
    return res


def ws_connect(port: int, timeout: float = 10.0) -> socket.socket:
    deadline = time.monotonic() + timeout
    while True:
        try:
            sock = socket.create_connection(("127.0.0.1", port), timeout=5.0)
            break
        except OSError:
            if time.monotonic() > deadline:
                raise
            time.sleep(0.05)
    key = base64.b64encode(os.urandom(16)).decode("ascii")
    req = (
        f"GET /hirsel HTTP/1.1\r\n"
        f"Host: 127.0.0.1:{port}\r\n"
        f"Upgrade: websocket\r\n"
        f"Connection: Upgrade\r\n"
        f"Sec-WebSocket-Key: {key}\r\n"
        f"Sec-WebSocket-Version: 13\r\n"
        f"Sec-WebSocket-Protocol: hirsel.16\r\n"
        f"Authorization: Bearer {bytes(range(1, 17)).hex()}\r\n\r\n"
    )
    sock.sendall(req.encode("ascii"))
    buf = b""
    while b"\r\n\r\n" not in buf:
        chunk = sock.recv(4096)
        if not chunk:
            raise RuntimeError("WS handshake EOF")
        buf += chunk
    assert b"101" in buf.split(b"\r\n", 1)[0], f"bad WS upgrade: {buf!r}"
    return sock


def ws_send_binary(sock: socket.socket, payload: bytes):
    mask = os.urandom(4)
    n = len(payload)
    hdr = bytearray([0x82])
    if n <= 125:
        hdr.append(0x80 | n)
    elif n <= 65535:
        hdr.append(0x80 | 126)
        hdr.extend(struct.pack(">H", n))
    else:
        hdr.append(0x80 | 127)
        hdr.extend(struct.pack(">Q", n))
    hdr.extend(mask)
    masked = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))
    sock.sendall(bytes(hdr) + masked)


def recv_exact(sock: socket.socket, n: int) -> bytes:
    out = bytearray()
    while len(out) < n:
        chunk = sock.recv(n - len(out))
        if not chunk:
            raise RuntimeError("WS EOF")
        out.extend(chunk)
    return bytes(out)


def ws_recv_binary(sock: socket.socket) -> bytes:
    while True:
        h = recv_exact(sock, 2)
        op = h[0] & 0x0F
        ln = h[1] & 0x7F
        if ln == 126:
            ln = struct.unpack(">H", recv_exact(sock, 2))[0]
        elif ln == 127:
            ln = struct.unpack(">Q", recv_exact(sock, 8))[0]
        body = recv_exact(sock, ln) if ln else b""
        if op == 2:
            return body
        if op == 9:
            ws_send_binary(sock, body)
        elif op == 8:
            raise RuntimeError(f"WS closed: {body!r}")


def enc_hello(manifest: dict, item_sizes: list[int]) -> bytes:
    # Frame::Hello includes the entry's recovery mode and the initial call demand.
    out = bytearray(struct.pack("<II", 0, len(manifest["entries"])))
    for e in manifest["entries"]:
        ident = bytes(e["identity"])
        out.extend(struct.pack("<I", len(ident)))
        out.extend(ident)
        out.extend(struct.pack("<QQ", int(e["args_fp"]), int(e["result_fp"])))
        recovery = e["recovery"]
        out.extend(struct.pack("<I", 0) if recovery is None else
                   struct.pack("<II", 1, {"recovered": 0, "unrecovered": 1}[recovery]))
    out.extend(struct.pack("<IQII", len(item_sizes), sum(item_sizes), item_sizes[0], 0))
    return bytes(out)


def enc_call(stream_t: int, stream_n: int, p: int, want: int, deadline_ms: int, args: bytes) -> bytes:
    return (
        struct.pack("<IIIIQQQIII", 1, 1, 0, len(args), stream_t, stream_n, p, want, deadline_ms, len(args))
        + args + struct.pack("<II", 0, 0)
    )


def parse_welcome_now_ms(payload: bytes) -> int:
    # Frame::Welcome (tag 4): caller, epoch, grant, frame limit, budget,
    # digest Bytes, target String, n_place u64, now_ms u64, retention_ms u64
    off = 0
    (tag,) = struct.unpack_from("<I", payload, off)
    assert tag == 4, f"expected Welcome tag 4, got {tag}"
    off += 4
    off += 1  # caller.issuer
    (subj_len,) = struct.unpack_from("<I", payload, off)
    off += 4 + subj_len
    off += struct.calcsize("<QQQIQIQ")  # epoch, grant (QQIQ), frame limit, budget
    (dig_len,) = struct.unpack_from("<I", payload, off)
    off += 4 + dig_len
    (tgt_len,) = struct.unpack_from("<I", payload, off)
    off += 4 + tgt_len
    off += 8  # n_place
    (now_ms,) = struct.unpack_from("<Q", payload, off)
    return now_ms


def extract_first_outcome_from_batch(payload: bytes) -> bytes:
    # Frame::Batch (tag 6): version u64, serving node, age_ms, groups list<Group>, outcomes list<Done>, local list<LocalDone>
    off = 0
    tag, version, by, age_ms, n_groups = struct.unpack_from("<IQIQI", payload, off)
    assert (by, age_ms) == (0, 0)
    assert tag == 6, f"expected Batch tag 6, got {tag}"
    off += 28
    for _ in range(n_groups):
        # Complete (0): sub, value, rows, covers. Delta (1): sub, Option[value], rows, events, covers.
        kind, _ = struct.unpack_from("<II", payload, off)
        off += 8
        if kind == 1:
            (present,) = struct.unpack_from("<I", payload, off)
            off += 4
        if kind == 0 or present == 1:
            (vlen,) = struct.unpack_from("<I", payload, off)
            off += 4 + vlen
        (n_rows,) = struct.unpack_from("<I", payload, off)
        off += 4
        for _ in range(n_rows):
            _, klen = struct.unpack_from("<HI", payload, off)
            off += 6 + klen
            (opt,) = struct.unpack_from("<I", payload, off)
            off += 4
            if opt == 1:
                (rlen,) = struct.unpack_from("<I", payload, off)
                off += 4 + rlen
        if kind == 1:
            (n_events,) = struct.unpack_from("<I", payload, off)
            off += 4
            for _ in range(n_events):
                _, plen = struct.unpack_from("<II", payload, off)
                off += 8 + plen
        off = skip_covers(payload, off)
    (n_out,) = struct.unpack_from("<I", payload, off)
    assert n_out == 1, "expected one outcome in Batch"
    off += 4
    # Done carries the stream and position, then the outcome: Returned (0) is its result bytes.
    off += 24
    kind, length = struct.unpack_from("<II", payload, off)
    assert kind == 0, f"expected a Returned outcome, got {kind}"
    end = off + 8 + length
    # The empty local and ordered outcome lists follow, then Option[CallCredit] and Option[Round].
    assert payload[end:end + 8] == bytes(8), "expected empty local and ordered outcome lists"
    return payload[off:end]


def skip_covers(payload: bytes, off: int) -> int:
    # List[SlotCover]: slot u16, then Coverage Opaque (0) or Covered (1) spans and Option[u64] tail.
    def bound(off):
        (present,) = struct.unpack_from("<I", payload, off)
        return off + 4 + (4 + struct.unpack_from("<I", payload, off + 4)[0] if present else 0)
    (n_covers,) = struct.unpack_from("<I", payload, off)
    off += 4
    for _ in range(n_covers):
        _, kind = struct.unpack_from("<HI", payload, off)
        off += 6
        if kind == 1:
            (n_spans,) = struct.unpack_from("<I", payload, off)
            off += 4
            for _ in range(n_spans):
                off = bound(bound(off))
            (tail,) = struct.unpack_from("<I", payload, off)
            off += 4 + (8 if tail else 0)
    return off


def recv_batch_outcome(sock: socket.socket) -> str:
    while True:
        payload = ws_recv_binary(sock)
        (tag,) = struct.unpack_from("<I", payload)
        if tag != 13:  # Credit may be written before the Batch.
            return extract_first_outcome_from_batch(payload).hex()


COMPILER = None


class EmbedRealPlaceLaws(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.compiler = Path(COMPILER).resolve()
        cls.standalone_rt = Path(os.environ["HIRSEL_CORE_RT_ARCHIVE"]).resolve()
        cls.embed_rt = Path(os.environ["HIRSEL_EMBED_RT_ARCHIVE"]).resolve()
        cls.cc = Path(os.environ["LLVM_SYS_231_PREFIX"]) / "bin/clang"
        cls.scratch = tempfile.TemporaryDirectory(prefix="hirsel-embed-place-laws-")
        cls.dir = Path(cls.scratch.name)
        (cls.dir / "hirsel_embed.h").write_text(extract_header_v4())

        # Stage a workspace of `embed_place` and every package its path dependencies reach, and a
        # `--libraries` root whose `programs/<name>` points at each of those workspace members
        # (same layout as `dev_fixture.sh`) so `is_toolchain_runner` is true, binding
        # `launch_word`/`launch_emit` and the place bit!
        ws = cls.dir / "ws"
        ws.mkdir()
        members = hcfg.path_closure({"embed_place": PLACE_DIR}, ROOT / "core/programs", cls.compiler)
        hcfg.workspace(ws, sorted(members))
        cls.libraries = ws / "libraries"
        (cls.libraries / "programs").mkdir(parents=True)
        os.symlink(ROOT / "core/core", cls.libraries / "core")
        os.symlink(ROOT / "core/std", cls.libraries / "std")
        for name, source in members.items():
            shutil.copytree(source, ws / name, ignore=shutil.ignore_patterns(".hirsel-*"))
            if name != "embed_place":
                os.symlink(ws / name, cls.libraries / "programs" / name)
        cls.place_dir = ws / "embed_place"

        cls.secret_file = cls.dir / "api.secret"
        cls.secret_file.write_text("top-secret-token")

        cls.standalone_store = cls.dir / "standalone_store"
        cls.standalone_data = cls.dir / "standalone_data"
        cls.standalone_cache = cls.dir / "standalone_cache"
        cls.standalone_store.mkdir()
        cls.standalone_data.mkdir()
        cls.standalone_cache.mkdir()
        cls.standalone_exe = cls.dir / "embed_place_standalone"
        cache = Path(os.environ.get("XDG_CACHE_HOME", Path.home() / ".cache"))
        cls.cas_dir = Path(os.environ.get("HIRSEL_CACHE_DIR", cache / "hirsel/store"))
        entry_grants = [
            "--dir",
            str(cls.standalone_store),
            "--dir",
            str(cls.standalone_data),
            "--dir",
            str(cls.standalone_cache),
            "--grant", "Env=SELECTED",
            "--grant",
            f"Secret:api_key=file:{cls.secret_file} verify",
            "--grant",
            "Net=Listen 127.0.0.1/32 0-65535",
            "--grant",
            "Clock",
            "--grant",
            "Random",
            "--grant",
            "Telemetry",
            "--grant",
            "Tasks",
            "--grant",
            "Process",
            "--grant",
            "Stderr",
        ]
        subprocess.run(
            [
                str(cls.compiler),
                "build",
                str(cls.place_dir),
                "--libraries",
                str(cls.libraries),
                "--runtime",
                str(cls.standalone_rt),
                "--store",
                str(cls.cas_dir),
                *entry_grants,
                '--set', f"build.root_limit={1 << 30}",
                "-o",
                str(cls.standalone_exe),
            ],
            check=True,
        )

        manifest_run = subprocess.run(
            [str(cls.compiler), "sdk", "json", str(cls.standalone_exe)],
            capture_output=True,
            text=True,
        )
        if manifest_run.returncode != 0:
            raise AssertionError(
                f"hirsel sdk manifest failed ({manifest_run.returncode}):\n"
                f"stdout:\n{manifest_run.stdout}\nstderr:\n{manifest_run.stderr}"
            )
        cls.manifest_path = cls.dir / "manifest.json"
        cls.manifest = json.loads(manifest_run.stdout)["result"]
        cls.manifest_path.write_text(json.dumps(cls.manifest))

        host_obj = cls.dir / "embed_place_host.o"
        subprocess.run(
            [
                str(cls.cc),
                "-O2",
                "-fPIC",
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                f"-I{cls.dir}",
                f"-I{ROOT / 'crates/hirsel-core-rt/include'}",
                "-c",
                str(HOST_C),
                "-o",
                str(host_obj),
            ],
            check=True,
        )
        cc_wrap = cls.dir / "cc-embed"
        cc_wrap.write_text(
            f"#!/bin/sh\nexec {shlex.quote(str(cls.cc))} \"$@\" {shlex.quote(str(host_obj))} "
            "-Wl,--wrap=hirsel_core_os_run_with_sources,--wrap=hirsel_core_os_run_with_units,"
            "--wrap=hirsel_core_host_at\n"
        )
        cc_wrap.chmod(0o755)

        cls.embed_exe = cls.dir / "embed_place_host"
        subprocess.run(
            [
                str(cls.compiler),
                "build",
                str(cls.place_dir),
                "--libraries",
                str(cls.libraries),
                "--runtime",
                str(cls.embed_rt),
                "--cc",
                str(cc_wrap),
                "--store",
                str(cls.cas_dir),
                # The executable build checks the entry grants. The wrapped
                # host supplies the grants used by each embed law at runtime.
                *entry_grants,
                '--set', f"build.root_limit={1 << 30}",
                "-o",
                str(cls.embed_exe),
            ],
            check=True,
        )

    @classmethod
    def tearDownClass(cls):
        cls.scratch.cleanup()

    def _run_host(self, mode: str, store_dir: Path, grants: str, dir_bases: str, extra_env=None) -> str:
        env = dict(os.environ)
        env["HIRSEL_EMBED_MANIFEST"] = str(self.manifest_path)
        hello = self.dir / "hello.frame"
        hello.write_bytes(enc_hello(self.manifest, [128]))
        env["HIRSEL_FIXTURE_HELLO"] = str(hello)
        env["HIRSEL_EMBED_MODE"] = mode
        env["HIRSEL_EMBED_STORE"] = str(store_dir)
        env["HIRSEL_EMBED_GRANTS"] = grants
        env["HIRSEL_EMBED_DIR_BASES"] = dir_bases
        if extra_env:
            env.update(extra_env)
        try:
            run = subprocess.run([str(self.embed_exe)], capture_output=True, text=True, env=env, timeout=30)
        except subprocess.TimeoutExpired as exc:
            self.fail(
                f"mode {mode} timed out after 30s\nstdout:\n{exc.stdout}\nstderr:\n{exc.stderr}"
            )
        self.assertEqual(
            run.returncode,
            0,
            f"mode {mode} exited {run.returncode}\nstdout:\n{run.stdout}\nstderr:\n{run.stderr}",
        )
        return run.stdout

    def _default_grants(self, data_spec: str, cache_spec: str, secret_spec: str = None) -> str:
        sec = secret_spec or f"Secret:api_key=file:{self.secret_file} verify"
        return (
            f"Dir={data_spec}\n"
            f"Dir={cache_spec}\n"
            f"{sec}\n"
            "Net\nClock\nRandom\nTelemetry\nTasks\nProcess\nStderr\n"
        )

    def test_host_inputs_are_owned_by_the_generation(self):
        base = self.dir / "v4"
        store, data, cache = [base / name for name in ("store", "data", "cache")]
        for path in (store, data, cache):
            path.mkdir(parents=True)
        (data / "state.bin").write_bytes(b"pinned-root")
        result = self._run_host("v4-inputs", store, f"Dir={cache}\nNet\nClock\nRandom\nTelemetry\nTasks\nProcess\nStderr\n", "",
                                {"EMBED_DATA": str(data), "EMBED_CACHE": str(cache), "AMBIENT": "hidden"})
        self.assertIn(b"pinned-root".hex(), parse_kv(result)["snapshot"])
        self.assertIn(b"replacement confirmed".hex(), parse_kv(result)["restart"])
        self.assertEqual((data / "state.bin").read_bytes(), b"pinned-root")
        self.assertEqual((cache / "tmp.bin").read_bytes(), b"write")
        self.assertFalse((cache / "state.bin").exists())

    def test_m2_durability_crash_corrupt_and_m2_target(self):
        base = self.dir / "m2"
        store = base / "store"
        data_b = base / "data"
        cache_b = base / "cache"
        store.mkdir(parents=True)
        data_b.mkdir()
        cache_b.mkdir()
        grants = self._default_grants("xdg-data:app", "xdg-cache:app")
        bases = f"data={data_b}\ncache={cache_b}\n"

        out = self._run_host("m2-and-m2-target", store, grants, bases)
        kv = parse_kv(out)
        self.assertEqual(kv["welcome_target"], "x86_64-unknown-linux-gnu")
        # Returned(Some(b"alpha")) contains ascii "alpha" hex (616c706861)
        self.assertIn("616c706861", kv["get1"])
        self.assertIn("62657461", kv["get2"])
        # get(999) returns Outcome::Returned(encode(Ok(None))) = tag 0 (4B) + len 8 (4B) + Ok 0 (4B) + None 0 (4B)
        self.assertEqual(kv["get999"], "00000000080000000000000000000000")

        crash_store = base / "crash_store"
        crash_store.mkdir()
        out_c = self._run_host("m2-crash-and-reopen", crash_store, grants, bases)
        kvc = parse_kv(out_c)
        # Key 10 ("before-kill" = 6265666f72652d6b696c6c) MUST survive SIGKILL
        self.assertIn("6265666f72652d6b696c6c", kvc["crash_get10"])
        # Key 11 must be either Ok(None) or wholly "maybe-after" (6d617962652d6166746572)
        self.assertTrue(
            kvc["crash_get11"] == "00000000080000000000000000000000"
            or "6d617962652d6166746572" in kvc["crash_get11"],
            f"unexpected crash_get11: {kvc['crash_get11']}",
        )

        corrupt_store = base / "corrupt_store"
        corrupt_store.mkdir()
        out_p = self._run_host("m2-transient-poison", corrupt_store, grants, bases)
        kvp = parse_kv(out_p)
        self.assertIn("64757261626c65", kvp["poison_get20"])  # "durable"
        corrupted = False
        for p in corrupt_store.rglob("*"):
            if p.is_file() and p.stat().st_size > 0:
                p.write_bytes(b"\xff" * p.stat().st_size)
                corrupted = True
        self.assertTrue(corrupted, "expected store files to corrupt")
        self._run_host("m2-corrupt-refused", corrupt_store, grants, bases)

    def test_m11_real_host_n_place_capacity_refusal(self):
        base = self.dir / "m11"
        store = base / "store"
        data_b = base / "data"
        cache_b = base / "cache"
        store.mkdir(parents=True)
        data_b.mkdir()
        cache_b.mkdir()
        grants = self._default_grants("xdg-data:app", "xdg-cache:app")
        bases = f"data={data_b}\ncache={cache_b}\n"
        self._run_host("m11-real-capacity", store, grants, bases)

    def test_m4_real_dir_bases_isolation_bogus_env_and_secret(self):
        base = self.dir / "m4"
        store = base / "store"
        data_a = base / "data_a"
        cache_a = base / "cache_a"
        cache_b = base / "cache_b"
        store.mkdir(parents=True)
        data_a.mkdir()
        cache_a.mkdir()
        cache_b.mkdir()

        bogus_env = {
            "XDG_DATA_HOME": "/nonexistent/bogus_xdg_data",
            "XDG_CACHE_HOME": "/nonexistent/bogus_xdg_cache",
            "HOME": "/nonexistent/bogus_home",
            "TEST_ENV_SECRET": "must-never-be-read",
        }
        grants = self._default_grants("xdg-data:embedapp", "xdg-cache:embedapp")
        bases_a = f"data={data_a}\ncache={cache_a}\n"

        self._run_host("m4-dirs-write", store, grants, bases_a, extra_env=bogus_env)
        self.assertEqual((data_a / "embedapp/state.bin").read_bytes(), b"persisted-v1")
        self.assertEqual((cache_a / "embedapp/tmp.bin").read_bytes(), b"persisted-v1")

        bases_b = f"data={data_a}\ncache={cache_b}\n"
        out = self._run_host("m4-dirs-read", store, grants, bases_b, extra_env=bogus_env)
        kv = parse_kv(out)
        self.assertIn("7065727369737465642d7631", kv["read_data"])  # "persisted-v1"
        self.assertFalse((cache_b / "embedapp/tmp.bin").exists())

        bad_env_grants = self._default_grants(
            "xdg-data:embedapp", "xdg-cache:embedapp", "Secret:api_key=env:TEST_ENV_SECRET verify"
        )
        out_ref = self._run_host("m4-refused", store, bad_env_grants, bases_a, extra_env=bogus_env)
        self.assertIn("SecretSource", out_ref)

        bad_rel_grants = self._default_grants(
            "xdg-data:embedapp", "xdg-cache:embedapp", "Secret:api_key=file:relative.secret verify"
        )
        out_rel = self._run_host("m4-refused", store, bad_rel_grants, bases_a, extra_env=bogus_env)
        self.assertIn("SecretSource", out_rel)

    def test_differential_embed_abi_vs_standalone_websocket_outcome_bytes(self):
        base = self.dir / "diff"
        embed_store = base / "embed_store"
        ws_store = base / "ws_store"
        data_b = base / "data"
        cache_b = base / "cache"
        embed_store.mkdir(parents=True)
        ws_store.mkdir()
        data_b.mkdir()
        cache_b.mkdir()
        grants = self._default_grants("xdg-data:app", "xdg-cache:app")
        bases = f"data={data_b}\ncache={cache_b}\n"

        out_embed = self._run_host("diff-embed", embed_store, grants, bases)
        kv_embed = parse_kv(out_embed)

        port = alloc_free_port()
        proc = subprocess.Popen(
            [str(self.standalone_exe), str(port)],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            sock = ws_connect(port, timeout=15.0)
            try:
                args_put = struct.pack("<QI", 100, 10) + b"diff-hello"
                args_get100 = struct.pack("<Q", 100)
                args_get999 = struct.pack("<Q", 999)
                item_sizes = [48 + len(arg) for arg in (args_put, args_get100, args_get999)]
                ws_send_binary(sock, enc_hello(self.manifest, item_sizes))
                welcome = ws_recv_binary(sock)
                now_ms = parse_welcome_now_ms(welcome)
                for _ in range(len(self.manifest["entries"])):
                    placed = ws_recv_binary(sock)
                    self.assertEqual(struct.unpack_from("<I", placed, 0)[0], 5)  # Placed

                ws_send_binary(sock, enc_call(now_ms, 1, 0, 0, 5000, args_put))
                ws_put = recv_batch_outcome(sock)

                ws_send_binary(sock, enc_call(now_ms, 1, 1, 1, 5000, args_get100))
                ws_get100 = recv_batch_outcome(sock)

                ws_send_binary(sock, enc_call(now_ms, 1, 2, 1, 5000, args_get999))
                ws_get999 = recv_batch_outcome(sock)

                self.assertTrue(ws_put.startswith("00000000"), f"put not Returned: {ws_put}")
                self.assertIn("646966662d68656c6c6f", ws_get100)  # "diff-hello"
                self.assertEqual(ws_get999, "00000000080000000000000000000000")
                self.assertEqual(kv_embed["diff_put100"], ws_put)
                self.assertEqual(kv_embed["diff_get100"], ws_get100)
                self.assertEqual(kv_embed["diff_get999"], ws_get999)
            finally:
                sock.close()
            # The Front's manifest, Room slots included, is `hirsel sdk json` of the same release.
            front = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
            try:
                front.request("GET", "/hirsel/manifest.json")
                served = front.getresponse()
                self.assertEqual(served.status, 200)
                self.assertEqual(json.loads(served.read()), self.manifest)
            finally:
                front.close()
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
            if proc.stdout:
                proc.stdout.close()
            if proc.stderr:
                proc.stderr.close()


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--compiler", required=True)
    args, rest = p.parse_known_args()
    COMPILER = args.compiler
    unittest.main(argv=[sys.argv[0], *rest])
