#!/usr/bin/env python3
"""The public test Depot has no host credentials or writable mounts."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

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
        cmd = ['sh', str(LAUNCHER), '--buck-action', 'probe']
        refused = subprocess.run(cmd, cwd=self.root, env=env, capture_output=True, text=True)
        self.assertIn('read-only Depot mount', refused.stderr)
        self.assertNotEqual(refused.returncode, 0)
        run = subprocess.run(['bwrap', '--dev-bind', '/', '/', '--ro-bind', mirror, mirror, *cmd],
                             cwd=self.root, env=env, capture_output=True, text=True)
        self.assertEqual(run.returncode, 0, run.stderr)

        probe.write_text(probe.read_text().split("trust = Path", 1)[0] + "assert 'HIRSEL_DEPOT_CONFIG' not in os.environ\n")
        env.update(TEST_TARGET="root//:rot", HIRSEL_TEST_DEPOT_SPOT_CHECKS="//:rot")
        fresh = subprocess.run(['bwrap', '--dev-bind', '/', '/', '--ro-bind', mirror, mirror, *cmd],
                               cwd=self.root, env=env, capture_output=True, text=True)
        self.assertEqual(fresh.returncode, 0, fresh.stderr)


class SignedLeafAdmission(unittest.TestCase):
    def test_release_reopens_the_signed_pack_and_rechecks_epoch_tier_and_evidence(self):
        sys.path.insert(0, str(BUCK))
        import sentinel_depot as signed
        from test_qualification import may_count

        temp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        cli = str(Path(os.environ["HIRSEL_TEST_DEPOT_HIRSEL"]).resolve())
        cfg = temp / "config/hirsel/config.hcfg"
        cfg.parent.mkdir(parents=True)
        mirror = temp / "mirror"
        (mirror / "depot").mkdir(parents=True)
        key = temp / "signer"
        subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-outform", "DER", "-out", key], check=True)
        der = subprocess.check_output(["openssl", "pkey", "-in", key, "-inform", "DER", "-pubout", "-outform", "DER"])
        trust = mirror / "trust.hcfg"
        # Only the writer's private config names the PKCS8 key.
        public = (f'user_v1.Config(routes: [], cache: Some(Remote(url: "file://{mirror}/depot", trusted: [], '
                  f'trusted_checkers: [], trusted_testers: [Tester(key: "{der[-32:].hex()}", tier: Sentinel)], '
                  'verdict_epochs: [VerdictEpoch(domain: "tool:buck-leaf-v1", epoch: 5)], '
                  'signing_key: None, settings: Some(RemoteSettings(record_bytes: Some(16777216), '
                  'blob_bytes: Some(268435456), work_bytes: Some(1073741824))))))')
        trust.write_text(public)
        cfg.write_text(public.replace("signing_key: None", f'signing_key: Some("{key}")'))
        self.enterContext(patch.dict(os.environ, XDG_CONFIG_HOME=str(cfg.parents[1]),
                                     XDG_STATE_HOME=str(temp / "state"), XDG_CACHE_HOME=str(temp / "cache"),
                                     HIRSEL_CACHE_DIR=str(temp / "store"),
                                     HIRSEL_DEPOT_CONFIG=str(trust)))
        label = "//:hirsel-zstd-unittest"
        today = signed.utc_day()
        claim = dict(domain=signed.DOMAIN, key="1" * 64, config="2" * 64, outcome="Passed", label=label,
                     platform="checked#1234", rotation=signed.rot_day(label, today))
        witness = dict(sha="a" * 40, day=today, epoch=5, claim=claim,
                       result=dict(status=1, details="three bodies passed", provenance=dict(
                           suite=label[3:], configuration=dict(full_name=claim["platform"]),
                           execution="fresh", command_kind="RemoteCommand", command_succeeded=True,
                           signed_exit_code=0, digest="7" * 64 + ":123")))

        def policy():
            reader = signed.Depot()
            reader.binary = cli
            return reader

        writer = policy()
        self.assertIsNone(writer.read(claim))
        writer.publish(claim, witness)
        cfg.unlink()
        key.unlink()
        reader = policy()
        row = reader.read(claim)
        self.assertTrue(may_count(row, "sentinel", claim, reader))
        self.assertTrue(may_count(row, "release", claim, reader))
        self.assertEqual(row["producer"], witness)
        self.assertFalse(may_count(row, "release", dict(claim, config="3" * 64), policy()))
        for description, text in (("epoch", public.replace("epoch: 5", "epoch: 6")),
                                  ("tier", public.replace("tier: Sentinel", "tier: Ephemeral")),
                                  ("basis", public.replace(der[-32:].hex(), "00" * 32))):
            with self.subTest(description):
                trust.write_text(text)
                self.assertFalse(may_count(row, "release", claim, policy()))
        trust.write_text(public)
        files = [path for path in (mirror / "depot").rglob("*") if path.is_file()]
        self.assertTrue(files)
        for path in files:
            path.write_bytes(b"unsigned replacement")
        self.assertFalse(may_count(row, "release", claim, policy()))


if __name__ == "__main__":
    unittest.main()
