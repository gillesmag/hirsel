#!/usr/bin/env python3
"""Unit tests for G-160 Verification reference fixtures and harness helpers."""

from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from urllib.request import urlopen

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/tests"))

import app_acceptance_fixtures as fx  # noqa: E402


class AppAcceptanceFixturesTests(unittest.TestCase):
    def test_synthetic_notes_and_render_workspaces_and_mutations(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            notes = fx.stage_notes_workspace(base / "notes")
            self.assertTrue((notes / "app.hirsel").is_file())
            self.assertTrue((notes / "art/themes/default.json").is_file())
            self.assertIn('app.new("notes"', (notes / "app.hirsel").read_text())

            render = fx.stage_render_workspace(base / "render")
            self.assertTrue((render / "app.hirsel").is_file())
            self.assertTrue((render / "assets/fonts/mono.txt").is_file())
            self.assertIn('app.new("render"', (render / "app.hirsel").read_text())

            for variant in fx.NOTES_MUTATIONS:
                mutated = fx.render_notes_variant(variant)
                self.assertNotEqual(mutated, fx.NOTES_APP_HIRSEL, variant)

    def test_isolated_frontend_tool_restart_websocket_and_stale_ready_rejection(self):
        tool = fx.IsolatedFrontendTool(session_id="sess-42", declared_input="frontend:/")
        try:
            ev1 = tool.start()
            port1 = tool.port
            self.assertIsNotNone(port1)
            with urlopen(f"{tool.origin}/status", timeout=5.0) as resp:
                self.assertEqual(json.loads(resp.read().decode())["generation"], 1)
            self.assertEqual(fx.ws_connect_and_read_text("127.0.0.1", port1), "gen:1")

            # Restart on a fresh ephemeral port; stale gen-1 event and wrong paths must be rejected.
            ev2 = tool.start()
            port2 = tool.port
            self.assertIsNotNone(port2)
            self.assertEqual(ev2.generation, 2)
            self.assertFalse(tool.gate.announce(ev1))
            self.assertFalse(
                tool.gate.announce(
                    fx.ReadyAnnouncement("sess-42", 2, "frontend:/outside", ev2.endpoint)
                )
            )
            self.assertFalse(
                tool.gate.announce(
                    fx.ReadyAnnouncement("wrong-session", 2, "frontend:/", ev2.endpoint)
                )
            )
            self.assertEqual(tool.gate.active_endpoint, ev2.endpoint)
            self.assertEqual(fx.ws_connect_and_read_text("127.0.0.1", port2), "gen:2")
        finally:
            tool.stop()

    def test_isolated_cyclic_peer_pair_and_independent_daemon_survival(self):
        alpha, beta = fx.create_cyclic_peer_pair()
        try:
            reply_ab = alpha.send_to(beta.address, "ping-ab")
            reply_ba = beta.send_to(alpha.address, "ping-ba")
            self.assertIn("peer-beta:ack:ping-ab", reply_ab)
            self.assertIn(f"peer={alpha.address[0]}:{alpha.address[1]}", reply_ab)
            self.assertIn("peer-alpha:ack:ping-ba", reply_ba)
            self.assertIn(f"peer={beta.address[0]}:{beta.address[1]}", reply_ba)

            # Simulate two attached short-lived client processes querying alpha and exiting;
            # alpha must stay alive and keep serving subsequent clients.
            probe = (
                "import socket, struct, sys\n"
                "host, port, msg = sys.argv[1], int(sys.argv[2]), sys.argv[3].encode()\n"
                "with socket.create_connection((host, port), timeout=5) as s:\n"
                "    s.sendall(struct.pack('>I', len(msg)) + msg)\n"
                "    (n,) = struct.unpack('>I', s.recv(4))\n"
                "    sys.stdout.write(s.recv(n).decode())\n"
            )
            for client_id in ("client-1", "client-2"):
                res = fx.run_cli_bytes([
                    sys.executable,
                    "-c",
                    probe,
                    alpha.address[0],
                    str(alpha.address[1]),
                    client_id,
                ])
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertIn(f"peer-alpha:ack:{client_id}", res.stdout.decode())

            after = beta.send_to(alpha.address, "still-alive")
            self.assertIn("peer-alpha:ack:still-alive", after)
        finally:
            alpha.stop()
            beta.stop()

    def test_cli_byte_piping_and_real_pty_terminal_harness(self):
        raw = b"\x00hello\xff\nworld\x01"
        res = fx.run_cli_bytes(
            [
                sys.executable,
                "-c",
                "import sys; data = sys.stdin.buffer.read(); "
                "sys.stdout.buffer.write(data); "
                "sys.stderr.write('arg0=' + sys.argv[1]); "
                "sys.exit(7)",
                "data.csv",
            ],
            stdin_bytes=raw,
        )
        self.assertEqual(res.returncode, 7)
        self.assertEqual(res.stdout, raw)
        self.assertEqual(res.stderr, b"arg0=data.csv")

        rc, out = fx.run_in_pty(
            [
                sys.executable,
                "-c",
                "import sys; print('tty', sys.stdin.isatty(), sys.stdout.isatty(), flush=True)",
            ]
        )
        self.assertEqual(rc, 0)
        self.assertIn(b"tty True True", out)

    def test_movable_bundle_relocation_digest_and_escape_checks(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            original = base / "install-a"
            moved = base / "relocated/install-b"
            fx.stage_movable_bundle(original)

            ok, errors = fx.verify_movable_bundle(original)
            self.assertTrue(ok, errors)

            shutil.move(str(original), str(moved))
            ok, errors = fx.verify_movable_bundle(moved)
            self.assertTrue(ok, errors)

            # Execute the relocated private helper from the new location.
            res = fx.run_cli_bytes([str(moved / "bin/indexer-helper"), "ok"])
            self.assertEqual(res.returncode, 0)
            self.assertEqual(res.stdout.strip(), b"helper-ok:ok")

            # Tamper with helper image bytes -> digest drift must fail.
            helper = moved / "bin/indexer-helper"
            helper.write_text("#!/bin/sh\necho tampered\n", encoding="utf-8")
            ok, errors = fx.verify_movable_bundle(moved)
            self.assertFalse(ok)
            self.assertTrue(any("digest drift" in e for e in errors), errors)

            # Symlink escape in assets -> must fail.
            escape_target = base / "outside.txt"
            escape_target.write_text("secret", encoding="utf-8")
            asset = moved / "assets/themes/default.json"
            asset.chmod(0o644)
            asset.unlink()
            os.symlink(escape_target, asset)
            ok, errors = fx.verify_movable_bundle(moved)
            self.assertFalse(ok)
            self.assertTrue(any("symlink escape" in e for e in errors), errors)

    def test_removal_sweep_scanner_detects_legacy_inputs_in_synthetic_tree(self):
        with tempfile.TemporaryDirectory() as tmp:
            fake_repo = Path(tmp)
            (fake_repo / "tools/tests").mkdir(parents=True)
            (fake_repo / "tools/tests/sample.py").write_text(
                'x = "pkg_v1.Stack(members: [(\\"a\\", StackMember(role: Root))])"\n',
                encoding="utf-8",
            )
            report = fx.scan_removal_sweep(fake_repo, scan_paths=("tools",))
            self.assertIn("tools/tests/sample.py", report["pattern_hits"]["pkg_v1.Stack"])
            self.assertIn("tools/tests/sample.py", report["pattern_hits"]["StackMember"])
            self.assertEqual(report["existing_legacy_files"], [])


if __name__ == "__main__":
    unittest.main()
