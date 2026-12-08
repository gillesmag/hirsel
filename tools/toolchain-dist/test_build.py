#!/usr/bin/env python3
"""Check release build record ordering during bundle assembly."""

import hashlib
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import product
from version_stamp import EMPTY, MAGIC


spec = spec_from_loader('dist_build', SourceFileLoader('dist_build', str(Path(__file__).with_name('build'))))
build = module_from_spec(spec)
with (patch.object(product, 'load', return_value={'hosts': {}}),
      patch.object(product, 'host_target', return_value='x86_64-unknown-linux-gnu')):
    spec.loader.exec_module(build)


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


class BuildRecordTest(unittest.TestCase):
    def test_stamped_compiler_sees_release_version_before_each_command(self):
        for signed_docs in (False, True):
            with self.subTest(signed_docs=signed_docs), tempfile.TemporaryDirectory() as raw:
                output = Path(raw)
                compiler = output / 'hirsel'
                compiler.write_bytes(EMPTY)
                record_path = output / 'hirsel-build.json'
                docs = output / 'share/hirsel/docs/manifest.v1'
                pack = output / 'core-packages/platform/release.hpack'
                notices = output / 'notices/manifest.json'
                commands = []

                def run(arguments, **_kwargs):
                    executable, command, prefix, *_ = arguments
                    self.assertEqual((executable, prefix), (compiler, output))
                    version = compiler.read_bytes()[len(MAGIC):].rstrip(b'\0').decode('ascii')
                    self.assertEqual(version, '0.0.0-local')
                    self.assertEqual(json.loads(record_path.read_text())['version'], version)
                    commands.append(command)
                    if command == 'toolchain-docs':
                        docs.parent.mkdir(parents=True)
                        docs.write_bytes(b'docs')
                    elif command == 'platform-pack':
                        pack.parent.mkdir(parents=True)
                        pack.write_bytes(b'pack')
                    else:
                        self.fail(f'unexpected compiler command {command}')

                def collect(*_args):
                    self.assertTrue(pack.is_file())
                    self.assertNotIn(record_path.name, build.notices.file_inventory(output))
                    notices.parent.mkdir()
                    notices.write_bytes(b'notices')

                with (patch.object(build.subprocess, 'run', side_effect=run),
                      patch.object(build.subprocess, 'check_output', side_effect=['a' * 40, '', 'rustc']),
                      patch.object(build, 'inventory_at', return_value={}),
                      patch.object(build.notices, 'collect', side_effect=collect)):
                    build.manifest(output, 'v0.0.0-local', 'off', None, linux_only=True,
                                   docs_signing_key=output / 'signing-key' if signed_docs else None)

                self.assertEqual(commands, ['toolchain-docs', 'platform-pack'] if signed_docs else ['platform-pack'])
                record = json.loads(record_path.read_text())
                self.assertEqual(record['version'], record['embedded_version'])
                self.assertTrue(record['linux_only'])
                self.assertEqual(record['hirsel_sha256'], sha256(compiler))
                self.assertEqual(record['notices_sha256'], sha256(notices))
                packed = json.dumps({'platform/release.hpack': sha256(pack)}, separators=(',', ':')).encode()
                self.assertEqual(record['core_packages_sha256'], hashlib.sha256(packed).hexdigest())
                self.assertEqual(record.get('docs_manifest_sha256'), sha256(docs) if signed_docs else None)


if __name__ == '__main__':
    unittest.main()
