"""Check the evidence oracle rejects incomplete native APFS execution."""

from contextlib import redirect_stderr
import io
import plistlib
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import call, patch

from apfs import (CASES, DIR_SYNC, FILE_SYNC, SLOTS, aggregate, attach, check_cut, create_image, detach,
                  pressure_admitted, publication_trace)


class ApfsImageCommands(unittest.TestCase):
    image = Path('/private/tmp/apfs-case/scratch.sparseimage')
    device = '/dev/disk7'
    info = call('hdiutil', 'info', '-plist')
    eject = call('hdiutil', 'detach', device, stderr=subprocess.PIPE)
    force = call('hdiutil', 'detach', '-force', device, stderr=subprocess.PIPE)

    def registry(self, **images):
        return plistlib.dumps({'images': [
            {'image-path': image, 'system-entities': [{'dev-entry': node} for node in nodes.split()]}
            for image, nodes in images.items()
        ]})

    def test_remount_uses_the_physical_store_even_when_a_synthesized_slice_appears_first(self):
        volume = self.image.parent / 'volume'
        mounted = plistlib.dumps(dict(FilesystemType='apfs', MountPoint=str(volume),
                                      DeviceNode='/dev/disk7s1',
                                      APFSPhysicalStores=[{'APFSPhysicalStore': 'disk6s2'}]))
        attached = plistlib.dumps({'system-entities': [
            {'dev-entry': '/dev/disk7s1', 'mount-point': str(volume)},
            {'dev-entry': '/dev/disk6s2'},
        ]})
        for nodes in ('/dev/disk7s1 /dev/disk6s2 /dev/disk6', '/dev/disk7s1 /dev/disk6s2'):
            with self.subTest(nodes=nodes):
                registry = self.registry(**{str(self.image): nodes})
                with patch('apfs.command', side_effect=[self.registry(), attached, mounted, registry]) as command:
                    self.assertEqual(attach(self.image, volume), '/dev/disk6')
                self.assertEqual(command.call_args_list, [
                    self.info,
                    call('hdiutil', 'attach', '-nobrowse', '-mountpoint', volume, self.image),
                    call('diskutil', 'info', '-plist', volume),
                    self.info,
                ])

    def test_attach_refuses_a_mount_backed_by_an_unrelated_device(self):
        volume = self.image.parent / 'volume'
        mounted = plistlib.dumps(dict(FilesystemType='apfs', MountPoint=str(volume),
                                      APFSPhysicalStores=[{'APFSPhysicalStore': 'disk6s2'}]))
        registry = self.registry(**{str(self.image): '/dev/disk7', '/other.dmg': '/dev/disk6'})
        with (patch('apfs.command', side_effect=[self.registry(), b'', mounted, registry]) as command,
              self.assertRaisesRegex(ValueError, 'no longer bound')):
            attach(self.image, volume)
        self.assertFalse(any(args[:2] == ('hdiutil', 'detach') for args, _ in command.call_args_list))

    def test_busy_create_releases_its_stale_attachment_and_formats_a_fresh_path(self):
        # macOS 26 runners: a busy create left scratch.sparseimage attached, and the
        # same-path retry produced a second attachment of one image.
        root = self.image.parent
        failed, fresh = root / 'scratch-0.sparseimage', root / 'scratch-1.sparseimage'
        busy = subprocess.CalledProcessError(1, ('hdiutil', 'create'),
                                             stderr=b'hdiutil: create failed - Resource busy\n')
        attached = {str(failed): self.device}
        calls = []

        def backend(*args, **kwargs):
            calls.append(args)
            if args == self.info.args:
                return self.registry(**attached)
            if args[:2] == ('hdiutil', 'create'):
                if args[-1] == failed:
                    raise busy
                return b''
            self.assertEqual(args, self.eject.args)
            attached.clear()
            return b''

        with (patch('apfs.command', side_effect=backend), patch('apfs.time.sleep'),
              patch('pathlib.Path.unlink') as unlink, redirect_stderr(io.StringIO())):
            self.assertEqual(create_image(root, 'scratch'), fresh)
        unlink.assert_called_once_with(missing_ok=True)
        self.assertEqual([args[-1] for args in calls if args[:2] == ('hdiutil', 'create')], [failed, fresh])
        self.assertIn(self.eject.args, calls)
        with (patch('apfs.command', return_value=self.registry(**{str(self.image): self.device})) as command,
              self.assertRaisesRegex(ValueError, 'stale attachment')):
            attach(self.image, root / 'volume')
        self.assertEqual(command.call_args_list, [self.info])

    def test_busy_detach_retries_by_device_after_the_mountpoint_disappears(self):
        attached = self.registry(**{str(self.image): self.device})
        busy = subprocess.CalledProcessError(16, self.eject.args, stderr=b'hdiutil: detach failed - Resource busy')
        with (patch('apfs.command', side_effect=[attached, busy, attached, attached, b'', self.registry()]) as command,
              patch('apfs.time.sleep'), patch('apfs.holders', return_value='') as holders,
              redirect_stderr(io.StringIO())):
            detach(self.image, self.device)
        holders.assert_called_once_with(self.image, self.device, 'detach')
        self.assertEqual(command.call_args_list, [self.info, self.eject, self.info, self.info, self.eject, self.info])

    def test_detach_never_retries_a_device_reused_by_another_image(self):
        attached = self.registry(**{str(self.image): self.device})
        replaced = self.registry(**{'/private/tmp/some-other-image.dmg': self.device})
        missing = b'hdiutil: detach failed - No such file or directory'
        busy = b'hdiutil: detach failed - Resource busy'
        for message in (busy, missing):
            with self.subTest(message=message):
                error = subprocess.CalledProcessError(1, self.eject.args, stderr=message)
                with (patch('apfs.command', side_effect=[attached, error, replaced]) as command,
                      redirect_stderr(io.StringIO())):
                    detach(self.image, self.device)
                self.assertEqual(command.call_args_list, [self.info, self.eject, self.info])

    def test_detach_refuses_identity_mismatch_and_unconfirmed_ejection(self):
        attached = self.registry(**{str(self.image): self.device})
        rebound = self.registry(**{str(self.image): '/dev/disk9', '/another.dmg': self.device})
        with (patch('apfs.command', return_value=rebound) as command,
              self.assertRaisesRegex(ValueError, 'no longer bound')):
            detach(self.image, self.device)
        self.assertEqual(command.call_args_list, [self.info])
        with (patch('apfs.command', side_effect=[attached, b'', attached]) as command,
              self.assertRaisesRegex(ValueError, 'still attached')):
            detach(self.image, self.device)
        self.assertEqual(command.call_args_list, [self.info, self.eject, self.info])

    def test_detach_keeps_failing_if_the_image_remains_attached(self):
        attached = self.registry(**{str(self.image): self.device})
        for message, attempts in ((b'hdiutil: detach failed - Permission denied', 1),
                                  (b'hdiutil: detach failed - No such file or directory', 1),
                                  (b'hdiutil: detach failed - Resource busy', 5)):
            with self.subTest(message=message):
                failure = subprocess.CalledProcessError(16, self.eject.args, stderr=message)

                def backend(*args, **kwargs):
                    if args == self.info.args:
                        return attached
                    raise failure

                with (patch('apfs.command', side_effect=backend) as command,
                      patch('apfs.time.sleep') as sleep, redirect_stderr(io.StringIO()),
                      patch('apfs.holders', return_value='lsof: mds 42 /dev/disk7'),
                      self.assertRaises(subprocess.CalledProcessError) as raised):
                    detach(self.image, self.device)
                self.assertIs(raised.exception, failure)
                # A busy red names the holder captured at its first busy attempt.
                self.assertEqual(getattr(failure, '__notes__', []),
                                 ['lsof: mds 42 /dev/disk7'] if attempts == 5 else [])
                ejects = command.call_args_list.count(self.eject) + command.call_args_list.count(self.force)
                self.assertEqual(ejects, attempts)
                self.assertEqual(command.call_args_list.count(self.force), int(attempts == 5))
                self.assertEqual(sleep.call_count, attempts - 1)


class ApfsEvidence(unittest.TestCase):
    def test_only_a_kernel_admitted_manifest_write_excuses_a_pressure_case(self):
        fill = 'FILL 96468992 28 2 0'
        self.assertTrue(pressure_admitted([fill, 'WRITE MANIFEST.tmp 479 0']))
        for refused in ([fill, 'WRITE MANIFEST.tmp -1 28'], [fill, 'WRITE MANIFEST.tmp 200 0',
                                                              'WRITE MANIFEST.tmp -1 28'], [fill]):
            with self.subTest(events=refused):
                self.assertFalse(pressure_admitted(refused))

    def test_published_primary_alternates_and_requires_mirror_barrier(self):
        for generation in (8, 9):
            old = (generation - 1, 'old')
            new = (generation, 'new')
            slots = check_cut(dict.fromkeys(SLOTS, old), dict.fromkeys(SLOTS, new), None)
            self.assertEqual(slots[0], SLOTS[generation % 2])
            primary, mirror = slots
            trace = [FILE_SYNC, f'RENAME 1 {primary} 0 0', DIR_SYNC,
                     FILE_SYNC, f'RENAME 2 {mirror} 0 0', DIR_SYNC]
            self.assertEqual(publication_trace(trace, slots), trace)
            with self.assertRaisesRegex(ValueError, 'expected publication'):
                publication_trace(trace[:-1], slots)
            with self.assertRaisesRegex(ValueError, 'expected publication'):
                publication_trace(trace[:3] + trace[4:], slots)

    def test_mirror_cut_requires_a_durable_primary_and_the_expected_sibling(self):
        primary, mirror = SLOTS
        before = {primary: (7, 'old'), mirror: (7, 'old')}
        staged = {primary: (8, 'new'), mirror: (7, 'old'), 'MANIFEST.tmp': (8, 'new')}
        self.assertEqual(check_cut(before, staged, '2-before'), SLOTS)
        with self.assertRaisesRegex(ValueError, 'incorrect slots'):
            check_cut(before, staged | {mirror: (8, 'new')}, '2-before')
        trace = [FILE_SYNC, f'RENAME 1 {primary} 0 0', DIR_SYNC,
                 FILE_SYNC, f'CUT 2 before {mirror}']
        self.assertEqual(publication_trace(trace, SLOTS, '2-before'), trace)
        with self.assertRaisesRegex(ValueError, 'expected publication'):
            publication_trace(trace[:2] + trace[3:], SLOTS, '2-before')

    def test_aggregate_requires_every_case_and_shard(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            folder = root / 'store-apfs-evidence-1-0'
            folder.mkdir()
            rows = folder / 'cases.ndjson'
            completed = folder / 'completed.json'
            completed.write_text(json.dumps(dict(mode='qualification', shard=0, cycles=1, elapsed=4)))
            case_rows = []
            for name in CASES:
                count = 4 if name == 'mirrored' else 2
                case_rows.append(json.dumps(dict(cycle=0, case=name, native=['witness'],
                                                 journal_syncs=[['journal witness']] * count,
                                                 acked=count, recovered=count, acked_loss=0)))
            rows.write_text('\n'.join(case_rows))
            self.assertIn('6 passed cases, 14 durable acknowledgements recovered',
                          aggregate(root, 'qualification', 1))
            rows.write_text('\n'.join(case_rows[:-1]))
            with self.assertRaisesRegex(ValueError, 'incomplete APFS case rows'):
                aggregate(root, 'qualification', 1)
            with self.assertRaisesRegex(ValueError, 'expected APFS evidence directories'):
                aggregate(root, 'deep', 1)
            for shard in range(3):
                deep = root / f'store-apfs-evidence-1-{shard}'
                deep.mkdir(exist_ok=True)
                (deep / 'cases.ndjson').write_text('\n'.join(case_rows))
                (deep / 'completed.json').write_text(
                    json.dumps(dict(mode='deep', shard=shard, cycles=1, elapsed=180 * 60)))
            self.assertIn('Shard 2: 1 cycles, 6 passed cases', aggregate(root, 'deep', 1))
            completed.write_text(json.dumps(dict(mode='deep', shard=0, cycles=1, elapsed=4)))
            with self.assertRaisesRegex(ValueError, 'incomplete APFS shard'):
                aggregate(root, 'deep', 1)


if __name__ == '__main__':
    unittest.main()
