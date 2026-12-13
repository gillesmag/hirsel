#!/usr/bin/env python3
"""Harness self-tests for G-160 Verification reference fixtures and helpers.

NOTE — Honest Accounting:
  Every test in this file is a **synthetic harness self-test** verifying the Python
  fixtures, PTY helper, loopback peers/frontend, movable-bundle helper, and APP-9
  removal-sweep scanner in isolation. These tests are NEVER counted as product
  acceptance checks against Compiler's `hirsel` candidate binary.
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import signal
import sys
import tempfile
import unittest
from urllib.request import urlopen

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/tests"))

import app_acceptance_fixtures as fx  # noqa: E402


class AppAcceptanceFixturesTests(unittest.TestCase):
    def test_notes_and_render_workspaces_have_typed_members_place_grants_and_indexer_v2(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            notes = fx.stage_notes_workspace(base / "notes")
            self.assertTrue((notes / "app.hirsel").is_file())
            self.assertTrue((notes / "art/themes/default.json").is_file())
            self.assertIn('app.new("notes"', (notes / "app.hirsel").read_text())

            ws_hcfg = (notes / "hirsel.hcfg").read_text()
            for member in ("desktop", "tools/importer", "tools/indexer", "tools/indexer_v2", "services/sync"):
                self.assertIn(f'"{member}"', ws_hcfg)
                self.assertTrue((notes / member / "hirsel.hcfg").is_file(), member)
                self.assertTrue((notes / member / "main.hirsel").is_file(), member)

            editor_hcfg = (notes / "desktop/hirsel.hcfg").read_text()
            editor_main = (notes / "desktop/main.hirsel").read_text()
            self.assertIn('ReadOnlyDir("../art/themes")', editor_hcfg)
            self.assertIn('Exec(policy: "profiles.hcfg", profiles: ["index"])', editor_hcfg)
            self.assertIn('Env(["NOTES_SYNC"])', editor_hcfg)
            self.assertTrue((notes / "desktop/profiles.hcfg").is_file())
            self.assertIn("_themes: Dir", editor_main)
            self.assertIn("_index: Exec", editor_main)
            self.assertIn('env.get(e, "NOTES_SYNC")', editor_main)

            importer_hcfg = (notes / "tools/importer/hirsel.hcfg").read_text()
            importer_main = (notes / "tools/importer/main.hirsel").read_text()
            self.assertIn('Env(["NOTES_SYNC"])', importer_hcfg)
            self.assertIn("a: Args", importer_main)
            self.assertIn('env.get(e, "NOTES_SYNC")', importer_main)

            sync_hcfg = (notes / "services/sync/hirsel.hcfg").read_text()
            sync_main = (notes / "services/sync/main.hirsel").read_text()
            self.assertIn("place: Some(Place(", sync_hcfg)
            self.assertIn('Export(role: Replay, function: "replay")', sync_hcfg)
            self.assertNotIn("deploy: Some(Deploy(", sync_hcfg)
            self.assertIn("runner.launch_factory", sync_main)
            self.assertIn("runner.store_place", sync_main)

            # private_tool_change resolves against a real staged tools/indexer_v2 package.
            notes_v2 = fx.stage_notes_workspace(base / "notes_v2", variant="private_tool_change")
            self.assertIn('"tools/indexer_v2"', (notes_v2 / "app.hirsel").read_text())
            self.assertIn("indexer-v1:", (notes_v2 / "tools/indexer/main.hirsel").read_text())
            self.assertIn("indexer-v2:", (notes_v2 / "tools/indexer_v2/main.hirsel").read_text())

            render = fx.stage_render_workspace(base / "render")
            self.assertTrue((render / "app.hirsel").is_file())
            self.assertTrue((render / "assets/fonts/mono.txt").is_file())
            self.assertIn('app.new("render"', (render / "app.hirsel").read_text())
            render_hcfg = (render / "cli/hirsel.hcfg").read_text()
            self.assertIn('ReadOnlyDir("../assets/fonts")', render_hcfg)
            self.assertNotIn("Net(", render_hcfg)
            self.assertIn("_fonts: Dir", (render / "cli/main.hirsel").read_text())

            for variant in fx.NOTES_MUTATIONS:
                mutated = fx.render_notes_variant(variant)
                self.assertNotEqual(mutated, fx.NOTES_APP_HIRSEL, variant)
            self.assertIn("-> app.PlaceRef", fx.render_notes_variant("helper_extraction"))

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

        # Verify real controlling-terminal ownership (TIOCSCTTY -> /dev/tty openable)
        # and foreground process group ownership (os.tcgetpgrp == child pgid).
        ctty_probe = (
            "import os, sys\n"
            "fd = os.open('/dev/tty', os.O_RDWR)\n"
            "try:\n"
            "    fg = os.tcgetpgrp(fd)\n"
            "finally:\n"
            "    os.close(fd)\n"
            "pg = os.getpgrp()\n"
            "print(f'tty={sys.stdin.isatty()},{sys.stdout.isatty()} fg==pg:{fg == pg} pg={pg}', flush=True)\n"
        )
        pty_res = fx.run_in_pty([sys.executable, "-c", ctty_probe])
        self.assertEqual(pty_res.returncode, 0, pty_res.output)
        self.assertIn(b"tty=True,True fg==pg:True", pty_res.output)
        self.assertEqual(pty_res.foreground_pgrp, pty_res.child_pgid)

        # Verify real signal delivery through the PTY master (CTRL-C -> SIGINT caught).
        sigint_catch_probe = (
            "import os, signal, sys, time\n"
            "caught = []\n"
            "def on_int(signum, _frame):\n"
            "    caught.append(signum)\n"
            "signal.signal(signal.SIGINT, on_int)\n"
            "print(f'READY:{os.tcgetpgrp(0) == os.getpgrp()}', flush=True)\n"
            "deadline = time.monotonic() + 5.0\n"
            "while not caught and time.monotonic() < deadline:\n"
            "    time.sleep(0.02)\n"
            "print(f'CAUGHT:{caught}', flush=True)\n"
            "sys.exit(0 if caught == [signal.SIGINT] else 9)\n"
        )
        caught_res = fx.run_in_pty(
            [sys.executable, "-c", sigint_catch_probe],
            send_bytes=b"\x03",
            wait_for_output_before_send=b"READY:True",
        )
        self.assertEqual(caught_res.returncode, 0, caught_res.output)
        self.assertEqual(caught_res.foreground_pgrp, caught_res.child_pgid)
        self.assertIn(f"CAUGHT:[{int(signal.SIGINT)}]".encode(), caught_res.output)

        # Verify default SIGINT termination via PTY master CTRL-C.
        sigint_default_probe = (
            "import signal, time\n"
            "signal.signal(signal.SIGINT, signal.SIG_DFL)\n"
            "print('WAIT_INT', flush=True)\n"
            "time.sleep(10.0)\n"
        )
        term_res = fx.run_in_pty(
            [sys.executable, "-c", sigint_default_probe],
            send_bytes=b"\x03",
            wait_for_output_before_send=b"WAIT_INT",
        )
        self.assertEqual(term_res.returncode, -int(signal.SIGINT), term_res.output)
        self.assertEqual(term_res.foreground_pgrp, term_res.child_pgid)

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

    def test_removal_sweep_scanner_detects_all_legacy_patterns_and_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            fake_repo = Path(tmp)
            files = {
                "tools/tests/sample.py": (
                    'x = "pkg_v1.Stack(members: [(\\"a\\", StackMember(role: Root))])"\n'
                ),
                "core/programs/runner/fixtures/sized_room/hirsel.hcfg": (
                    'pkg_v1.Package(\n'
                    '    name: "local/room",\n'
                    '    deploy: Some(Deploy(memory_bytes: Some(1024), places: [])),\n'
                    ')\n'
                ),
                "tools/tests/ws_dev_only.hcfg": (
                    'pkg_v1.Workspace(\n'
                    '    members: ["app"],\n'
                    '    dev: Some([]),\n'
                    ')\n'
                ),
                "tools/tests/ws_clean.hcfg": 'pkg_v1.Workspace(members: ["app"])\n',
                "docs/DEPLOY.md": "Legacy Workspace.dev and deploy: Some(Deploy(places: [])) notes.\n",
                "docs/generated-help.txt": "Usage: hirsel stack bind --manifest stack.hcfg\n",
                "crates/hirsel-cli-args/src/help_text.rs": (
                    'pub const HELP: &str = "hirsel stack bind";\n'
                ),
            }
            for rel, body in files.items():
                path = fake_repo / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(body, encoding="utf-8")

            report = fx.scan_removal_sweep(fake_repo)
            hits = report["pattern_hits"]
            self.assertIn("tools/tests/sample.py", hits["pkg_v1.Stack"])
            self.assertIn("tools/tests/sample.py", hits["StackMember"])
            self.assertIn(
                "core/programs/runner/fixtures/sized_room/hirsel.hcfg",
                hits["Package.deploy_places"],
            )
            self.assertIn("docs/DEPLOY.md", hits["Package.deploy_places"])
            self.assertIn("tools/tests/ws_dev_only.hcfg", hits["Workspace.dev"])
            self.assertIn("docs/DEPLOY.md", hits["Workspace.dev"])
            self.assertNotIn("tools/tests/ws_clean.hcfg", hits["Workspace.dev"])
            self.assertIn("docs/generated-help.txt", hits["hirsel_stack_bind"])
            self.assertIn("crates/hirsel-cli-args/src/help_text.rs", hits["hirsel_stack_bind"])
            self.assertEqual(report["existing_legacy_files"], [])


if __name__ == "__main__":
    unittest.main()
