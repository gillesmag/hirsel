#!/usr/bin/env python3
"""Exercise exporter reuse across checkouts with a fixture Cargo command."""
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
EXPORTER = 'crates/hirsel-config-export'
SOURCE = Path('crates/leaf/value')
BUILD_INPUT = Path('core/programs/platform/host-settings.hirsel')
TOOLS = ('tools/buck2/bootstrap_config_exporter.py', 'tools/buck2/bootstrap_store.py',
         'tools/buck2/rust_environment.py', 'tools/buck2/build_script_inputs.py',
         'tools/buck2/compiler_source.py', 'tools/lib/__init__.py',
         'tools/lib/hashutil.py', 'tools/lib/hcfg.py')

CARGO = '''import json, os, pathlib, sys

assert {'build', '--offline', '--locked'} <= set(sys.argv[1:]), sys.argv
checkout = pathlib.Path.cwd()
target = pathlib.Path(os.environ.get('CARGO_TARGET_DIR', checkout / 'target'))
store = os.environ['HIRSEL_BUCK2_STORE']
if store != 'off':
    assert target.is_relative_to(pathlib.Path(store) / 'v1/tmp'), target
exe = target / 'debug/hirsel-config-export'
exe.parent.mkdir(parents=True, exist_ok=True)
value = (checkout / 'crates/leaf/value').read_text()
settings = checkout / 'core/programs/platform/host-settings.hirsel'
value += settings.read_text() if settings.is_file() else ''
data = json.dumps({'version': 1, 'root': 'fixture.Root', 'value': value})
exe.write_text('#!/bin/sh\\nprintf "%s\\\\n" ' + repr(data) + '\\n')
exe.chmod(0o755)
print(json.dumps({'executable': str(exe), 'target': {'name': exe.name}}))
'''


class ConfigExporterCache(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.scratch = Path(temporary.name).resolve()
        self.store = self.scratch / 'store'
        self.cargo = self.script('cargo', CARGO)
        self.disabled_cargo = self.script('disabled-cargo', 'raise SystemExit("unexpected Cargo invocation")\n')

    def script(self, name, body):
        path = self.scratch / name
        path.write_text(f'#!{sys.executable}\n{body}')
        path.chmod(0o755)
        return path

    def checkout(self, name):
        root = self.scratch / name
        files = {
            'Cargo.toml': '[workspace]\n[workspace.dependencies]\nrenamed = {path = "crates/bridge"}\n',
            'Cargo.lock': 'version = 4\n',
            'rust-toolchain.toml': '[toolchain]\nchannel = "1.99.0"\n',
            'tools/buck2/toolchain-lock.json': '{"rust_version": "1.99.0"}\n',
            'tools/buck2/toolchains/rust-files/bin/rustc': '#!/bin/sh\nexit 1\n',
            f'{EXPORTER}/Cargo.toml': '[dependencies]\nrenamed.workspace = true\n',
            'crates/bridge/Cargo.toml': "[target.'cfg(unix)'.build-dependencies]\nleaf = {path = '../leaf'}\n",
            'crates/leaf/Cargo.toml': '[package]\nname = "hirsel-config-schema"\n',
            SOURCE: 'old',
        }
        for path, content in files.items():
            output = root / path
            output.parent.mkdir(parents=True, exist_ok=True)
            output.write_text(content)
        (root / 'tools/buck2/toolchains/rust-files/bin/rustc').chmod(0o755)
        for path in TOOLS:
            (root / path).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / path, root / path)
        return root

    def projection(self, root, *, cargo=None, store=None):
        env = os.environ | {
            'CARGO': str(cargo or self.cargo),
            'HIRSEL_BUCK2_STORE': str(self.store if store is None else store),
            'HOME': str(self.scratch),
            'PYTHONPATH': str(root / 'tools/buck2'),
        }
        for name in ('HIRSEL_CONFIG_EXPORTER', 'CARGO_TARGET_DIR'):
            env.pop(name, None)
        return subprocess.run(
            [sys.executable, '-c', 'from bootstrap_config_exporter import bootstrap_exporter; '
             'import json, subprocess; print(json.loads(subprocess.check_output('
             '[bootstrap_exporter(), "fixture.Root", "fixture.hcfg"]))["value"])'],
            cwd=root, env=env, capture_output=True, text=True,
        )

    def assert_projection(self, result, value):
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, value + '\n')

    def test_shared_build_reuse_and_invalidation(self):
        first = self.checkout('first')
        second = self.checkout('second')
        self.assert_projection(self.projection(first), 'old')
        self.assertFalse((first / 'target').exists())
        with ThreadPoolExecutor(max_workers=2) as pool:
            runs = [pool.submit(self.projection, second, cargo=self.disabled_cargo) for _ in range(2)]
            for run in runs:
                self.assert_projection(run.result(), 'old')
        self.assertFalse((second / 'target').exists())
        (second / SOURCE).write_text('odd')
        self.assert_projection(self.projection(second), 'odd')
        self.assertFalse((second / 'target').exists())

    def test_build_script_input_outside_its_crate_invalidates(self):
        root = self.checkout('schema')
        self.assert_projection(self.projection(root), 'old')
        (root / BUILD_INPUT).parent.mkdir(parents=True)
        (root / BUILD_INPUT).write_text('new')
        self.assert_projection(self.projection(root), 'oldnew')

    def test_disabled_store_builds_locally(self):
        self.assert_projection(self.projection(self.checkout('local'), store='off'), 'old')


if __name__ == '__main__':
    unittest.main()
