#!/usr/bin/env python3
"""Run against a synthetic floor SDK and the exact Zig TBD used to build the kit."""
import hashlib
import json
import os
from pathlib import Path
from unittest.mock import patch
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools/buck2/native-toolchain'))
if 'HIRSEL_YAML_WHEEL' in os.environ:
    sys.path.insert(0, os.environ['HIRSEL_YAML_WHEEL'])
import darwin_symbols as generator
import link_kit


def stub(name, extra):
    return f"--- !tapi-tbd\ntbd-version: 4\ntargets: [arm64-macos, arm64e-macos, arm64-ios]\ninstall-name: '{name}'\n" + extra


class DarwinSymbols(unittest.TestCase):
    def test_floor_extraction_and_ownership(self):
        with tempfile.TemporaryDirectory() as directory:
            sdk = Path(directory)
            registry = json.loads((generator.TOOLCHAIN / 'system-libraries.json').read_text())
            def write(name, text):
                path = (sdk / name.lstrip('/')).with_suffix('.tbd')
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text)
                return path
            libs = {lib: row['install_name'] for lib, row in registry['darwin'].items()}
            for name in libs.values():
                write(name, stub(name, ''))
            foundation, audio = libs['Foundation'], libs['AudioToolbox']
            child = audio.rsplit('/', 1)[0] + '/Frameworks/Sub.framework/Sub'
            private = '/System/Library/PrivateFrameworks/AudioImpl.framework/AudioImpl'
            audio_stub = stub(audio, f'reexported-libraries:\n  - targets: [arm64-macos]\n    libraries: [{child}, {libs["CoreFoundation"]}]\n')
            write(audio, audio_stub)
            write(child, stub(child, f'exports:\n  - targets: [arm64-macos]\n    symbols: [_NSMetadataItemContentTypeKey]\nreexported-libraries:\n  - targets: [arm64-macos]\n    libraries: [{private}]\n') +
                  stub(private, f'exports:\n  - targets: [arm64-macos]\n    symbols: [_AudioUnitRender]\nreexported-libraries:\n  - targets: [arm64-macos]\n    libraries: [{child}]\n'))
            write(foundation, stub(foundation, 'exports:\n  - targets: [arm64-macos]\n    objc-classes: [NSMutableData]\n    objc-ivars: [Class.field]\n    weak-symbols: [_weak]\n    thread-local-symbols: [_tls]\n    symbols: [_NSMetadataItemContentTypeKey, _dlopen, _fsync, _objc_setHook_getClass, _method_exchangeImplementations]\n  - targets: [arm64e-macos, arm64-ios]\n    symbols: [_wrong]\nreexports:\n  - targets: [arm64-macos]\n    symbols: [_NSRunLoopCommonModes]\nundefineds:\n  - targets: [arm64-macos]\n    symbols: [_undefined]\n'))
            cf = libs['CoreFoundation']
            write(cf, json.dumps({'tapi_tbd_version': 5, 'main_library': {'target_info': [{'target': 'arm64-macos'}], 'install_names': [{'name': cf}], 'exported_symbols': [{'data': {'global': ['_NSRunLoopCommonModes']}}]}}))
            system = registry['darwin_runtime_only']['libSystem']['install_name']
            write(system, stub(system, 'exports:\n  - targets: [arm64-macos]\n    symbols: [_realpath, _umask]\n'))
            settings = sdk / 'SDKSettings.json'
            settings.write_text('{"Version": "26.1"}')
            with self.assertRaisesRegex(ValueError, 'expected macOS 26.0'):
                generator.extract(sdk, registry, '26.0')
            settings.write_text('{"Version": "26.0"}')
            def run():
                return generator.extract(sdk, registry, '26.0')
            lists = run()
            self.assertEqual(lists['Foundation']['symbols'], {
                '_NSMetadataItemContentTypeKey': {'kind': None},
                '_OBJC_CLASS_$_NSMutableData': {'kind': 'object'}, '_OBJC_METACLASS_$_NSMutableData': {'kind': 'object'},
                '_OBJC_IVAR_$_Class.field': {'kind': 'object'}, '_weak': {'kind': None, 'binding': 'weak'},
                '_tls': {'kind': 'object', 'binding': 'thread_local'}})
            self.assertEqual(lists['AudioToolbox']['symbols'], {'_AudioUnitRender': {'kind': None}})
            self.assertEqual(lists['CoreFoundation']['symbols'], {'_NSRunLoopCommonModes': {'kind': 'object'}})
            out = sdk / 'generated'
            flags = ['extract', '--sdk', str(sdk), '--output', str(out)]
            verifier = patch.object(generator, 'verify_arm64_libsystem').start()
            self.addCleanup(patch.stopall)
            with patch.object(sys, 'argv', flags):
                generator.main()
            verifier.assert_called_once_with(sdk, '26.0')
            self.assertEqual({p.stem for p in out.iterdir()}, libs.keys())
            foundation_list = out / 'Foundation.symbols'
            self.assertEqual(list(json.loads(foundation_list.read_text())['symbols']), sorted(lists['Foundation']['symbols']))
            darwin = link_kit.darwin_libraries(registry)
            allowlists = {lib: (out if lib in libs else generator.TOOLCHAIN / 'darwin') / f'{lib}.symbols' for lib in darwin}
            kit = sdk / 'kit'
            kit.mkdir()
            apple = {'family': 'macos', 'triple': 'aarch64-apple-darwin', 'floor': '26.0', 'platform_version_name': 'macos', 'llvm_triple': 'arm64-apple-macos26.0'}
            manifest = link_kit.darwin_kit(kit, allowlists, Path(os.environ['HIRSEL_ZIG_TBD']).read_text(), apple, registry)
            self.assertEqual(set(manifest['system']), libs.keys())
            generated, = generator.documents(kit / apple['triple'] / 'Foundation.tbd')
            self.assertEqual(generated[1][0]['_tls']['binding'], 'thread_local')
            self.assertEqual(generated[1][0]['_weak']['binding'], 'weak')
            with patch.object(sys, 'argv', flags + ['--check']):
                generator.main()
                foundation_list.write_bytes(foundation_list.read_bytes() + b' ')
                with self.assertRaisesRegex(SystemExit, 'differs from'):
                    generator.main()
            write(audio, stub(audio, 'exports:\n  - targets: [arm64-macos]\n    symbols: [_NSMetadataItemContentTypeKey]\n'))
            with self.assertRaisesRegex(ValueError, '_NSMetadataItemContentTypeKey: conflicting Darwin owners'):
                run()
            write(audio, audio_stub)
            write(system, stub(system, 'exports:\n  - targets: [arm64-macos]\n    symbols: [_realpath$DARWIN_EXTSN, _umask]\n'))
            with self.assertRaisesRegex(ValueError, '_realpath: missing exact'):
                run()
            write(foundation, stub(foundation, ''))
            with self.assertRaisesRegex(ValueError, 'NSMutableData.*owner'):
                run()

    def test_pinned_libsystem(self):
        path = Path(os.environ['HIRSEL_ZIG_TBD'])
        pin = json.loads((generator.TOOLCHAIN / 'native.lock.json').read_text())['link_kit']['libSystem-tbd']
        self.assertEqual(hashlib.sha256(path.read_bytes()).hexdigest(), pin['sha256'])
        sdk = generator.SDK(path.parent)
        sdk.loaded.update(generator.documents(path))
        names, forwarded = sdk.exports('/usr/lib/libSystem.B.dylib', libsystem=True)
        self.assertTrue({'_realpath', '_umask'} <= (names.keys() | forwarded.keys()))
        curated = json.loads((generator.TOOLCHAIN / 'darwin/libSystem.symbols').read_text())['symbols']
        self.assertTrue({'_realpath', '_umask'} <= curated.keys())
        self.assertFalse({'_sprintf', '_strcpy', '_strcat', '_strtok', '_strtok_r', '_fseeko', '_ftello', '_vfprintf'} & curated.keys())


if __name__ == '__main__':
    unittest.main()
