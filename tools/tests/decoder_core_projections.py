#!/usr/bin/env python3
"""Check the reviewed projections owned by std and Store."""
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path('tools/decoder-fuzz').resolve()))
import fixtures


class Projections(unittest.TestCase):
    def test_rows_follow_the_documented_format(self):
        # Written out from the bundles by hand: a whole-input case, a streaming
        # case and a selected surface with two schedules.
        self.assertIn("refused-syntax-trailing-comma syntax 0 5b312c5d - -\n", fixtures.native_rows("json"))
        self.assertIn("partial-header-only partial 0 010000ed - 0004:1,00030004:2\n", fixtures.native_rows("quic-tls"))
        self.assertIn("partial-decoder-open-integer partial 1 447f 636f6e73756d65643d31 0002:1,00010002:1\n",
                      fixtures.native_rows("qpack"))
        self.assertIn("refused-two-fields-over-size-limit too-large 3 0000d1d7 - 0004:0\n",
                      fixtures.native_rows("qpack"))

    def test_owner_constants_are_current(self):
        for stem in ('json', 'jwt', 'store-format22'):
            with self.subTest(stem):
                fixtures.check_projection(stem, fixtures.ROOT / fixtures.NATIVE[stem]['source'])

    def test_byte_bound_reads_the_owner_constant(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / 'initial_laws.hirsel'
            source.write_text('')
            (root / 'space.hirsel').write_text('const CRYPTO_LIMIT: u64 = 65536\n')
            self.assertEqual(fixtures.byte_bound('quic-tls', source), ('CRYPTO_LIMIT', 65536))
            self.assertEqual(fixtures.byte_bound('json', source), (None, None))
            (root / 'space.hirsel').write_text('')
            with self.assertRaises(ValueError):
                fixtures.byte_bound('quic-tls', source)


if __name__ == "__main__":
    unittest.main()
