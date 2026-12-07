#!/usr/bin/env python3
"""The public test Depot has no host credentials or writable mounts."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

BUCK = Path(__file__).resolve().parents[1] / "buck2"
LAUNCHER = Path(os.environ.get("HIRSEL_TEST_LAUNCHER", BUCK / "test_launcher.sh")).resolve()


class LeafDepot(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.env = os.environ | dict(HIRSEL_TEST_CWD=str(self.root), HIRSEL_TEST_TMPDIR=str(self.root / "tmp"),
                                     HIRSEL_SCRATCH_OWNER=str(BUCK / "scratch.py"))

    def test_depot_requires_a_read_only_mount_and_keeps_action_homes_empty(self):
        mirror = self.root / 'mirror'
        (mirror / 'depot').mkdir(parents=True)
        config = mirror / 'trust.hcfg'
        config.write_text('public trust')
        probe = self.root / 'probe'
        probe.write_text("""#!/usr/bin/python3
import errno, os
from pathlib import Path
for name in ('HOME', 'XDG_CONFIG_HOME', 'XDG_STATE_HOME'):
    path = Path(os.environ[name])
    assert not path.exists() or not list(path.iterdir())
for name in ('SENTINEL_SECRET', 'HIRSEL_CACHE_DIR', 'CARGO_HOME', 'HIRSEL_DEPOT_TOKEN'):
    assert name not in os.environ
trust = Path(os.environ['HIRSEL_DEPOT_CONFIG'])
assert trust.read_text() == 'public trust'
try:
    (trust.parent / 'depot' / 'unauthorized').touch()
except OSError as error:
    assert error.errno == errno.EROFS
else:
    raise AssertionError('mirror was writable')
""")
        probe.chmod(0o755)
        env = self.env | dict(HIRSEL_DEPOT_CONFIG=str(config), HIRSEL_TEST_NATIVE_EXEC='1',
                              HIRSEL_TEST_ACTION_ENV='HIRSEL_TEST_CWD HIRSEL_TEST_TMPDIR HIRSEL_SCRATCH_OWNER HIRSEL_TEST_NATIVE_EXEC',
                              SENTINEL_SECRET='private', HIRSEL_DEPOT_TOKEN='private',
                              HIRSEL_CACHE_DIR=str(self.root), CARGO_HOME=str(self.root))
        cmd = ['sh', str(LAUNCHER), 'probe']
        refused = subprocess.run(cmd, cwd=self.root, env=env, capture_output=True, text=True)
        self.assertIn('read-only Depot mount', refused.stderr)
        self.assertNotEqual(refused.returncode, 0)
        run = subprocess.run(['bwrap', '--dev-bind', '/', '/', '--ro-bind', mirror, mirror, *cmd],
                             cwd=self.root, env=env, capture_output=True, text=True)
        self.assertEqual(run.returncode, 0, run.stderr)

if __name__ == "__main__":
    unittest.main()
