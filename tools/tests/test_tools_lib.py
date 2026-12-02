#!/usr/bin/env python3
"""Unit tests for shared `tools/lib/` and `tools/tests/_support/harness.py` utilities."""

import hashlib
import json
from pathlib import Path
import socket
import sys
import tempfile
import unittest
from unittest.mock import patch

from tools.lib import atomic, hashutil, hcfg
from tools.tests._support import harness


ROOT = Path(__file__).resolve().parents[2]


class ToolsLibTests(unittest.TestCase):
    def test_atomic_write_bytes_and_json_and_utc(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            target = directory / "nested" / "state.json"
            payload = {"b": 1, "a": [2, 3]}
            atomic.atomic_write_json(target, payload)
            self.assertEqual(json.loads(target.read_text()), payload)

            raw = directory / "blob.bin"
            raw.write_bytes(b"old")
            raw.chmod(0o640)
            atomic.atomic_write_bytes(raw, b"new", preserve_mode=True)
            self.assertEqual(raw.read_bytes(), b"new")
            self.assertEqual(raw.stat().st_mode & 0o777, 0o640)

        self.assertEqual(atomic.canonical_json({"b": 1, "a": 2}), b'{"a":2,"b":1}')
        self.assertTrue(atomic.utc_now().endswith("Z"))
        self.assertEqual(atomic.utc_from_timestamp(0), "1970-01-01T00:00:00.000000+00:00")

    def test_hashutil_sha256_and_reindeer_single_read(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            sample = directory / "sample.bin"
            data = b"hirsel-sha256-test"
            sample.write_bytes(data)
            expected = hashlib.sha256(data).hexdigest()
            self.assertEqual(hashutil.sha256_file(sample), expected)
            self.assertEqual(hashutil.sha256_bytes(data), expected)
            self.assertEqual(hashutil.sha256_json({"x": 1}, compact=True),
                             hashlib.sha256(b'{"x":1}').hexdigest())

            sys.path.insert(0, str(ROOT / "tools/buck2"))
            import bootstrap_reindeer

            binary = directory / "reindeer"
            binary.write_bytes(data)
            digest_file = binary.with_suffix(".sha256")
            digest_file.write_text(expected + "\n", encoding="ascii")
            lock = {"asset": {"executable_sha256": expected}}
            reads = []
            orig_read_text = Path.read_text

            def counting_read_text(path_self, *args, **kwargs):
                if path_self == digest_file:
                    reads.append(path_self)
                return orig_read_text(path_self, *args, **kwargs)

            with patch.object(Path, "read_text", counting_read_text):
                self.assertTrue(bootstrap_reindeer.current(binary, lock))
            self.assertEqual(len(reads), 1, "digest file must be read once, not twice")

    def test_hcfg_option_and_workspace(self):
        self.assertEqual(hcfg.option({"case": "Some", "fields": [42]}), 42)
        self.assertIsNone(hcfg.option({"case": "None", "fields": []}))
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            hcfg.workspace(directory, ["a", "b"])
            self.assertEqual((directory / "hirsel.hcfg").read_text(),
                             'pkg_v1.Workspace(members: ["a", "b"])\n')

    def test_harness_free_port_wait_tcp_and_extract_header_v2(self):
        port = harness.free_port()
        self.assertIsInstance(port, int)
        self.assertGreater(port, 0)
        addr = harness.free_address()
        self.assertTrue(addr.startswith("127.0.0.1:"))

        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen(1)
            harness.wait_tcp("127.0.0.1", listener.getsockname()[1], timeout=2.0)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            embed = root / "crates/hirsel-core-ids/src/embed.rs"
            embed.parent.mkdir(parents=True)
            embed.write_text('pub const HEADER_V2: &str = r#"#define HIRSEL_EMBED_ABI 2\n"#;\n')
            self.assertEqual(harness.extract_header_v2(root), "#define HIRSEL_EMBED_ABI 2\n")


if __name__ == "__main__":
    unittest.main()
