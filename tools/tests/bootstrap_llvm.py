#!/usr/bin/env python3
"""The pinned LLVM wrappers run without discovering tools through PATH."""
import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
from llvm_projection_fixture import install

SCRIPTS = Path(__file__).resolve().parents[1] / 'buck2'
sys.path.insert(0, str(SCRIPTS))
SPEC = importlib.util.spec_from_file_location('bootstrap_llvm', SCRIPTS / 'bootstrap_llvm.py')


def setUpModule():
    install()
    global llvm, ASSETS
    llvm = importlib.util.module_from_spec(SPEC)
    SPEC.loader.exec_module(llvm)
    from llvm_lock import ASSETS


class LlvmWrappers(unittest.TestCase):
    def test_wrappers_preserve_arguments_without_path(self):
        with tempfile.TemporaryDirectory(prefix='hirsel wrapper ') as raw:
            tree = Path(raw) / 'tree with spaces'
            (tree / 'bin').mkdir(parents=True)
            for name in ('clang', 'clang++', 'llvm-ar'):
                with self.subTest(tool=name):
                    tool = tree / 'bin' / name
                    tool.write_text('#!/bin/sh\nprintf \'%s\\n\' "$LD_LIBRARY_PATH" "$@"\n')
                    tool.chmod(0o755)
                    wrapper = tree / 'bin' / f'hirsel-{name}'
                    wrapper.write_text(llvm.WRAPPER % name)
                    wrapper.chmod(0o755)
                    result = subprocess.run([str(wrapper.relative_to(raw)), 'one argument', 'two'],
                                            cwd=raw, env={'PATH': ''},
                                            capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(result.stdout, '\none argument\ntwo\n')


class LlvmLock(unittest.TestCase):
    def test_refuses_unknown_records_and_unverified_assets_before_fetch(self):
        lock = llvm.LOCK.read_text()
        assets = [fields for fields in map(str.split, lock.splitlines()) if fields and fields[0] in ASSETS]
        with tempfile.TemporaryDirectory() as raw:
            path = Path(raw) / 'llvm-23.lock'
            cases = {'unknown': lock + 'wasm_linker unknown\n'}
            for name, digest, size, location in assets:
                row = f'{name} {digest} {size} {location}'
                cases[f'{name} digest'] = lock.replace(row, f'{name} invalid {size} {location}')
                cases[f'{name} size'] = lock.replace(row, f'{name} {digest} 0 {location}')
            with patch.object(llvm, 'LOCK', path), patch.object(llvm, 'fetch') as fetch:
                for name, invalid in cases.items():
                    with self.subTest(name=name):
                        path.write_text(invalid)
                        with self.assertRaises(SystemExit):
                            llvm.fetch_built('static_lld', path.parent)
                fetch.assert_not_called()


if __name__ == '__main__':
    unittest.main()
