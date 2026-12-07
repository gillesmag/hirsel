"""Exercise the production boundary check with fixture packages."""

from contextlib import redirect_stderr
from io import StringIO
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import check_boundaries
from check_boundaries import hcfg


def write_projections(root, packages):
    records = {}
    for directory, (name, sources, tests) in packages.items():
        schema = 'pkg_v1.Package'
        manifest = root / 'core/programs' / directory / 'hirsel.hcfg'
        key = hcfg.projection_key('--auto', manifest.read_bytes())
        data = {'version': 1, 'root': schema, 'value': {
            'name': name, 'sources': sources,
            'tests': {'case': 'Some', 'fields': [{'sources': tests}]} if tests else {'case': 'None'},
        }}
        records[key] = {'status': 0, 'stdout': json.dumps(data), 'stderr': ''}
    output = root / hcfg.PROJECTIONS
    output.parent.mkdir(exist_ok=True)
    output.write_text(json.dumps(records))


class ProductionBoundaries(unittest.TestCase):
    def test_hook_refuses_without_a_projection(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            repo = Path(__file__).resolve().parents[1]
            for name in ('.githooks/pre-commit', 'tools/check_file_lengths.py',
                         'tools/check_workflows.py', 'tools/check_boundaries.py',
                         'tools/lib/__init__.py', 'tools/lib/hcfg.py'):
                destination = root / name
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(repo / name, destination)
            subprocess.run(['git', 'init', '-q'], cwd=root, check=True)
            manifest = root / 'core/programs/fixture/hirsel.hcfg'
            manifest.parent.mkdir(parents=True)
            manifest.write_text('pkg_v1.Package(name: "fixture", version: "1.0.0", charge: ChargeV1, sources: [], dependencies: [])\n')
            subprocess.run(['git', 'add', 'core/programs'], cwd=root, check=True)

            exporter = root / 'exporter'
            exporter.write_text('#!/bin/sh\ntouch exporter-started\nexit 97\n')
            exporter.chmod(0o755)
            env = dict(os.environ, HIRSEL_CONFIG_EXPORTER=str(exporter))
            env.pop('HIRSEL_CONFIG_PROJECTIONS', None)

            def run_hook():
                hook = subprocess.run(['/bin/sh', '.githooks/pre-commit'], cwd=root, env=env,
                                      capture_output=True, text=True)
                self.assertFalse((root / 'exporter-started').exists(), hook.stderr)
                return hook

            hook = run_hook()
            self.assertEqual(hook.returncode, 1, hook.stderr)
            self.assertIn('.buck2/config-projections.json: cannot read', hook.stderr)
            self.assertIn('Run `python3 tools/buck2/project_config.py`.', hook.stderr)
            self.assertNotIn('hirsel.hcfg', hook.stderr)

            write_projections(root, {'fixture': ('fixture', [], [])})
            hook = run_hook()
            # This fixture has none of the repository's allow-listed exceptions.
            self.assertIn('no longer violates the boundary', hook.stderr)
            manifest.write_text(manifest.read_text() + '\n')
            hook = run_hook()
            self.assertIn('no longer violates the boundary', hook.stderr)
            subprocess.run(['git', 'add', 'core/programs'], cwd=root, check=True)
            hook = run_hook()
            self.assertEqual(hook.returncode, 1, hook.stderr)
            self.assertIn('.buck2/config-projections.json: stale config projections', hook.stderr)
            self.assertNotIn('hirsel.hcfg', hook.stderr)
            self.assertIn('Run `python3 tools/buck2/project_config.py`.', hook.stderr)

    def test_manifest_boundaries(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)

            def write(path, text):
                file = root / 'core/programs' / path
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_text(text)

            def git(*args):
                subprocess.run(['git', *args], cwd=root, check=True)

            def check(allow_list=None, *, staged=False):
                errors = StringIO()
                with patch.object(check_boundaries, 'ALLOW_LIST', allow_list or {}), redirect_stderr(errors):
                    ok = check_boundaries.check(root, staged=staged)
                return ok, errors.getvalue()

            write('laws/hirsel.hcfg', '''pkg_v1.Package(
    name: "laws",
    version: "1.0.0",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [],
    tests: Some(Tests(
        sources: [("tools.hirsel", "helpers.extra"), ("tests.hirsel", "main")],
        root_limit: Some(1024),
        grants: [],
        runs: [],
    )),
)
''')
            write('laws/tools.hirsel', 'pub fn law_extra() {}\n')
            write('laws/tests.hirsel', '@test fn law_valid() {}\n')
            clean = '''// @test fn law_comment() { store.fixture.setup() }
const normal: String = "escaped \\" @test fn law_string() { store.fixture.setup() }"
const raw: String = r#"quoted " @test fn law_raw() { store.fixture.setup() }"#
fn main() { main.shared(); value. store.fixture.setup() }
'''
            write('laws/main.hirsel', clean)
            write('consumer/hirsel.hcfg', '''pkg_v1.Package(
    name: "consumer",
    version: "1.0.0",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [],
)
''')
            write('consumer/main.hirsel', 'fn main() {}\n')
            write('store-crash/hirsel.hcfg', '''pkg_v1.Package(
    name: "store_crash",
    version: "1.0.0",
    charge: ChargeV1,
    sources: [("cut.hirsel", "cut")],
    dependencies: [],
)
''')
            write('store-crash/cut.hirsel', 'pub fn run() {}\n')
            write_projections(root, {
                'laws': ('laws', [('main.hirsel', 'main')], [('tools.hirsel', 'helpers.extra'), ('tests.hirsel', 'main')]),
                'consumer': ('consumer', [('main.hirsel', 'main')], []),
                'store-crash': ('store_crash', [('cut.hirsel', 'cut')], []),
            })
            git('init', '-q')
            git('add', '.')

            write('laws/main.hirsel', clean + '''@test
pub fn law_crosses() { helpers.extra.law_extra() }
''')
            write('consumer/main.hirsel', '''fn main() {
    store // path continues after the comment
        .fixture.setup()
    store.signup.create()
    laws.helpers.extra.law_extra()
    store_crash.cut.run()
}
''')
            self.assertEqual(check(staged=True), (True, ''))
            expected = [
                'consumer/main.hirsel:2: test-only-module: store.fixture',
                'consumer/main.hirsel:4: test-only-module: store.signup',
                'consumer/main.hirsel:5: test-only-module: laws.helpers.extra',
                'consumer/main.hirsel:6: test-only-module: store_crash.cut',
                'laws/main.hirsel:5: test-attribute: law_crosses',
                'laws/main.hirsel:6: test-function: law_crosses',
                'laws/main.hirsel:6: test-only-module: helpers.extra',
            ]
            git('add', '.')
            for staged in (False, True):
                ok, errors = check(staged=staged)
                self.assertFalse(ok)
                self.assertEqual(errors.splitlines(), [
                    f'core/programs/{item} in [sources]. Move to [tests.sources].' for item in expected
                ])

            allowed = {('laws/main.hirsel', 'test-function'): 'law_crosses'}
            self.assertNotIn('test-function', check(allowed)[1])
            write('laws/main.hirsel', clean)
            write('consumer/main.hirsel', 'fn main() {}\n')
            ok, errors = check(allowed)
            self.assertFalse(ok)
            self.assertIn('law_crosses no longer violates the boundary', errors)
            self.assertEqual(check(), (True, ''))


if __name__ == '__main__':
    unittest.main()
