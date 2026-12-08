#!/usr/bin/env python3
"""Focused checks for the Figments kit producer."""

from contextlib import nullcontext
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import verified_kit as kit


class VerifiedKitTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.output = self.root / 'out'
        self.sha = '1' * 40
        self.figments_sha = '2' * 40
        self.final = self.output / self.sha
        self.stage_source = patch.object(kit, 'source_at', return_value=nullcontext(self.root))
        self.stage_source.start()
        self.addCleanup(self.stage_source.stop)

    def publish(self, figments_sha=None):
        return kit.publish(self.root, self.sha, self.root, figments_sha or self.figments_sha,
                           self.output, self.root / 'cache')

    def fake_build(self, _source, destination, _scratch, _cache):
        self.assertFalse(self.final.exists())
        packages = destination / 'core-packages'
        packages.mkdir(parents=True)
        for name in kit.PACKAGES.values():
            (packages / name).write_bytes(name.encode())
        compiler = destination / 'hirsel'
        compiler.write_bytes(b'compiler')
        compiler.chmod(0o755)
        (destination / 'bin').mkdir()
        (destination / 'bin/hirsel').symlink_to('../hirsel')

    def fake_verify(self, _source, _sha, staged, *_args):
        self.assertFalse(self.final.exists())
        self.assertTrue(staged.is_dir())
        kit.kit_tree(staged)
        return {'compiler': 'fixture', 'checks': {'packages': kit.installed_packages(staged)}}

    def test_publishes_read_only_tree_and_receipt_together_and_reuses_them(self):
        with patch.object(kit, 'build_kit', side_effect=self.fake_build) as build:
            with patch.object(kit, 'verify', side_effect=self.fake_verify) as verify:
                first = self.publish()
                self.assertEqual(self.publish(), first)
                build.assert_called_once()
                verify.assert_called_once()
        self.assertEqual(Path(first['path']), self.final / 'kit/hirsel')
        self.assertTrue(os.access(first['path'], os.X_OK))
        self.assertEqual(Path(first['receipt_path']), self.final / kit.RECEIPT)
        self.assertEqual(json.loads(Path(first['receipt_path']).read_text()), first)
        self.assertEqual(self.final.stat().st_mode & 0o222, 0)
        self.assertEqual(Path(first['receipt_path']).stat().st_mode & 0o222, 0)
        self.assertEqual(list(self.output.glob(f'.{self.sha[:12]}-*')), [])

    def test_refuses_changed_bytes_even_with_read_only_modes(self):
        with patch.object(kit, 'build_kit', side_effect=self.fake_build):
            with patch.object(kit, 'verify', side_effect=self.fake_verify):
                record = self.publish()
        compiler = Path(record['path'])
        compiler.chmod(0o755)
        compiler.write_bytes(b'changed')
        compiler.chmod(0o555)
        with self.assertRaisesRegex(ValueError, 'contents differ'):
            self.publish()

    def test_refuses_existing_unverified_directory(self):
        self.final.mkdir(parents=True)
        with patch.object(kit, 'build_kit') as build:
            with self.assertRaisesRegex(ValueError, 'no read-only receipt'):
                self.publish()
        build.assert_not_called()
        self.assertTrue(self.final.is_dir())

    def test_existing_receipt_is_bound_to_the_figments_revision(self):
        with patch.object(kit, 'build_kit', side_effect=self.fake_build):
            with patch.object(kit, 'verify', side_effect=self.fake_verify):
                self.publish()
        with self.assertRaisesRegex(ValueError, 'requested revisions'):
            self.publish(figments_sha='3' * 40)

    def test_missing_package_refuses_publication_and_cleans_stage(self):
        for package, archive in kit.PACKAGES.items():
            with self.subTest(package=package):
                def incomplete_build(source, destination, scratch, cache):
                    self.fake_build(source, destination, scratch, cache)
                    (destination / 'core-packages' / archive).unlink()

                with patch.object(kit, 'build_kit', side_effect=incomplete_build):
                    with patch.object(kit, 'verify', side_effect=self.fake_verify):
                        with self.assertRaisesRegex(ValueError, f'missing {package}'):
                            self.publish()
                self.assertFalse(self.final.exists())
                self.assertEqual(list(self.output.glob(f'.{self.sha[:12]}-*')), [])

    def test_stale_notices_stop_before_the_dist_build(self):
        (self.root / 'tools/buck2').mkdir(parents=True)
        (self.root / 'tools/buck2/project_config.py').touch()
        dist = self.root / 'tools/toolchain-dist'
        dist.mkdir()
        (dist / 'notices.py').write_text('import sys\nassert sys.argv[1:] == ["--check"]\nsys.exit(2)\n')
        marker = self.root / 'built'
        (dist / 'build').write_text(f'from pathlib import Path\nPath({str(marker)!r}).touch()\n')
        with self.assertRaises(subprocess.CalledProcessError) as failed:
            self.publish()
        self.assertEqual(failed.exception.returncode, 2)
        self.assertFalse(marker.exists())
        self.assertFalse(self.final.exists())

    def test_distribution_link_cannot_point_outside_the_kit(self):
        stage = self.root / 'kit'
        stage.mkdir()
        other = self.root / 'other'
        other.touch()
        (stage / 'link').symlink_to('../other')
        with self.assertRaisesRegex(ValueError, 'symlink leaves'):
            kit.kit_tree(stage, freeze=True)

    def test_distribution_cannot_share_a_writable_inode(self):
        stage = self.root / 'kit'
        stage.mkdir()
        other = self.root / 'other'
        other.touch()
        before = other.stat().st_mode
        os.link(other, stage / 'file')
        with self.assertRaisesRegex(ValueError, 'hard-linked'):
            kit.kit_tree(stage, freeze=True)
        self.assertEqual(other.stat().st_mode, before)

    def test_package_bindings_must_come_from_the_installation(self):
        build = self.root / 'kit'
        self.fake_build(self.root, build, self.root, self.root)
        replay = {'result': {'tests': [{'definition': kit.STARTER, 'source': 'executed', 'passed': True}]}}
        added = {'result': {'evidence': {'bindings': [
            {'id': 'store@1', 'source': 'toolchain'}, {'id': 'runner@1', 'source': 'published'},
        ]}}}
        with patch.object(kit, 'command'), patch.object(kit, 'request', side_effect=[replay, added]):
            with self.assertRaisesRegex(ValueError, 'did not bind from the installed toolchain'):
                kit.kit_smoke(build, self.root, {})

    def test_recording_refuses_empty_or_cached_results(self):
        for rows in ([], [{'definition': kit.STARTER, 'passed': True, 'source': 'cached'}]):
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                kit.test_definitions({'result': {'tests': rows}}, 'passed', expected={kit.STARTER})

    def test_cold_and_parallel_compile_require_a_successful_link(self):
        rows = [{'definition': kit.STARTER, 'linked': False}]
        with self.assertRaisesRegex(ValueError, 'linked=true'):
            kit.test_definitions({'result': {'tests': rows}}, 'linked')


if __name__ == '__main__':
    unittest.main()
