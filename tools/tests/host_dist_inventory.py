#!/usr/bin/env python3
"""Signed host payload and serving worker laws."""
import hashlib
import io
import json
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'tools/toolchain-dist'))


class HostProduct(unittest.TestCase):
    def test_signed_host_payload_declares_every_role(self):
        from product import load

        declaration = load()
        self.assertTrue('host_payload' in declaration, 'the product has no host payload declaration')
        roles = declaration['host_payload']
        self.assertEqual(set(roles), {
            'platform', 'ingress', 'serving-pack', 'certificates', 'fleet', 'storage', 'assembly',
        })
        self.assertEqual(roles['serving-pack'], ['libexec/hirsel/pack_host'])
        self.assertEqual(roles['certificates'], ['libexec/hirsel/certs_host'])
        self.assertIn('hirsel', roles['assembly'])
        self.assertIn('bin/ld.lld', roles['assembly'])
        for target in ('x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu'):
            with self.subTest(target=target):
                self.assertEqual(declaration['hosts'][target]['linux_floor']['glibc'], '2.28')

    def test_release_record_refuses_incomplete_host_payload(self):
        from product import HOST_INVENTORY, host_inventory, load, runtime_flavour, runtime_slots
        from release_record import targets

        product = load()
        for target in ('x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu'):
            with self.subTest(target=target), tempfile.TemporaryDirectory() as work:
                link = f'link/{target}.json'
                helper = f'runtime/{target}/fixture/hirsel-exec-helper'
                rows = []
                for slot, config in runtime_slots(product, target).items():
                    observation, record, embedded = runtime_flavour(config)
                    rows.append(dict(target=target, observation=observation, record=record,
                                     embedded=embedded, path=f'runtime/{target}/{slot}.a'))
                registration = dict(links={target: link}, exec_helpers={target: helper}, runtimes=rows)
                files = {path: 0o755 for paths in product['host_payload'].values() for path in paths}
                files.update({row['path']: 0o644 for row in rows})
                kit_file = f'link/kit/{target}/crt1.o'
                files.update({link: 0o644, helper: 0o755, kit_file: 0o644,
                              product['hosts'][target]['llvm_library']: 0o644})
                link_record = dict(target=target, args=[kit_file], native_foreign=None, system={})
                manifest = host_inventory(product, target, files, registration, link_record)
                pack = 'libexec/hirsel/pack_host'
                self.assertEqual(manifest['roles']['serving-pack'], [pack])
                self.assertIn(helper, manifest['roles']['assembly'])
                self.assertIn(kit_file, manifest['roles']['assembly'])
                release = Path(work) / 'asset.tar.gz'
                build = dict(version='1.0.0', commit='a' * 40, patch_sha256=hashlib.sha256(b'').hexdigest())

                def write(excluded=(), inventory=manifest):
                    documents = {'hirsel-core-toolchain.json': registration, 'hirsel-build.json': build,
                                 link: link_record, HOST_INVENTORY: inventory}
                    with tarfile.open(release, 'w:gz') as archive:
                        for path, mode in (files | {name: 0o644 for name in documents if name not in files}).items():
                            if path in excluded:
                                continue
                            data = json.dumps(documents[path]).encode() if path in documents else path.encode()
                            entry = tarfile.TarInfo(path)
                            entry.mode, entry.size = mode, len(data)
                            archive.addfile(entry, io.BytesIO(data))

                write()
                self.assertEqual(targets(release, 'v1.0.0', 'a' * 40, target), [target])
                for path in (pack, kit_file, 'libexec/hirsel/fleet_link', 'libexec/hirsel/certs_host'):
                    write(excluded=(path,))
                    with self.assertRaisesRegex(ValueError, 'missing'):
                        targets(release, 'v1.0.0', 'a' * 40, target)
                aliased = dict(manifest, roles=dict(manifest['roles'], **{'serving-pack': [pack, 'hirsel']}))
                write(inventory=aliased)
                with self.assertRaisesRegex(ValueError, 'differs from its declared host inventory'):
                    targets(release, 'v1.0.0', 'a' * 40, target)


if __name__ == '__main__':
    unittest.main()
