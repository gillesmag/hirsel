#!/usr/bin/env python3
"""Verify the Cargo installer stages the Darwin foreign kit and every package."""
import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools/toolchain-dist'))
sys.path.insert(0, str(ROOT / 'tools/buck2/native-toolchain'))
sys.path.insert(0, str(ROOT / 'tools/buck2'))

import apple_records
import darwin_foreign
import hcfg
import link_kit

TARGET = 'aarch64-apple-darwin'
REGISTRY = json.loads((ROOT / 'tools/native-toolchain/system-libraries.json').read_text())
DARWIN = link_kit.darwin_libraries(REGISTRY)


def synthetic_zig_libsystem_tbd():
    """Minimal TBD v4 exporting every symbol in Darwin's libSystem allowlist."""
    apple = apple_records.AppleRecords((ROOT / apple_records.SOURCE).read_text()).rows['macos']
    install_name = DARWIN['libSystem']
    row = link_kit.system_list(
        ROOT / 'tools/native-toolchain/darwin/libSystem.symbols', 'libSystem', install_name, apple['floor']
    )
    names = sorted([*row['symbols'], *link_kit.DARWIN_RUNTIME_EXPORTS])
    return link_kit.darwin_library('libSystem', names, None, apple['platform_version_name'], install_name)


def tree_snapshot(root):
    """Capture relative paths, types, executable bits, symlink targets, and bytes."""
    entries = {}
    for path in sorted(root.rglob('*')):
        rel = path.relative_to(root).as_posix()
        if path.is_symlink():
            entries[rel] = ('symlink', os.readlink(path))
        elif path.is_dir():
            entries[rel] = ('dir',)
        else:
            mode = stat.S_IMODE(path.stat().st_mode) & 0o111
            entries[rel] = ('file', bool(mode), path.read_bytes())
    return entries


def write_executable(path, content):
    path.write_text(content, encoding='utf-8')
    path.chmod(0o755)


class InstallCargoToolchainDarwin(unittest.TestCase):
    def test_darwin_install_populates_foreign_kit_identically_to_release_helper(self):
        with tempfile.TemporaryDirectory() as raw:
            tmp = Path(raw)
            fake_bin = tmp / 'bin'
            fake_bin.mkdir()
            shim = tmp / 'pyshim'
            shim.mkdir()
            cargo_target = tmp / 'cargo-target'
            invocations = tmp / 'hirsel-invocations.jsonl'
            prefix = tmp / 'prefix'
            tbd_path = tmp / 'zig-libSystem.tbd'
            tbd_text = synthetic_zig_libsystem_tbd()
            tbd_path.write_text(tbd_text, encoding='utf-8')
            real_python = shlex.quote(sys.executable or shutil.which('python3') or '/usr/bin/python3')

            write_executable(
                fake_bin / 'uname',
                '#!/bin/sh\n'
                'case "$1" in\n'
                '  -s) printf "Darwin\\n" ;;\n'
                '  -m) printf "arm64\\n" ;;\n'
                '  *) printf "Darwin arm64\\n" ;;\n'
                'esac\n',
            )

            hirsel_py = tmp / 'hirsel_stub.py'
            hirsel_py.write_text(
                'import json, sys\n'
                'from pathlib import Path\n'
                f'sys.path.insert(0, {str(ROOT)!r})\n'
                'from tools.lib import hcfg\n'
                f'log = Path({str(invocations)!r})\n'
                'with log.open("a", encoding="utf-8") as handle:\n'
                '    handle.write(json.dumps(sys.argv[1:]) + "\\n")\n'
                'if sys.argv[1:3] == ["config", "export"]:\n'
                '    print(json.dumps(hcfg.project(sys.argv[3])))\n'
                'elif sys.argv[1] == "--stage-toolchain-package":\n'
                '    print((Path(sys.argv[2]) / "hirsel.hcfg").read_text(), end="")\n'
                'elif sys.argv[1] == "pack":\n'
                '    archive = Path(sys.argv[sys.argv.index("--output") + 1])\n'
                '    archive.write_bytes((Path(sys.argv[2]) / "hirsel.hcfg").read_bytes())\n'
                'else:\n'
                '    stage = Path(sys.argv[sys.argv.index("--install") + 1])\n'
                '    stage.mkdir(parents=True, exist_ok=True)\n'
                '    (stage / "core-packages").mkdir(exist_ok=True)\n'
                '    target = stage / "hirsel"\n'
                '    target.write_bytes(Path(sys.argv[0]).with_name("hirsel-wrapper").read_bytes())\n'
                '    target.chmod(0o755)\n'
                '    (stage / "hirsel-core-toolchain.json").write_text("{}\\n", encoding="utf-8")\n',
                encoding='utf-8',
            )
            hirsel_wrapper = f'#!/bin/sh\nexec {real_python} {shlex.quote(str(hirsel_py))} "$@"\n'

            write_executable(tmp / 'hirsel-wrapper', hirsel_wrapper)

            cargo_py = tmp / 'cargo_stub.py'
            cargo_py.write_text(
                'import json, sys\n'
                'from pathlib import Path\n'
                f'target_dir = Path({str(cargo_target)!r})\n'
                'if sys.argv[1] == "metadata":\n'
                '    print(json.dumps({"target_directory": str(target_dir)}))\n'
                '    raise SystemExit(0)\n'
                'if sys.argv[1] == "rustc":\n'
                '    driver = target_dir / "aarch64-apple-darwin/release/hirsel"\n'
                '    driver.parent.mkdir(parents=True, exist_ok=True)\n'
                f'    driver.write_text({hirsel_wrapper!r}, encoding="utf-8")\n'
                '    driver.chmod(0o755)\n'
                '    runtime = target_dir / "aarch64-apple-darwin/dist/libhirsel_core_rt.a"\n'
                '    runtime.parent.mkdir(parents=True, exist_ok=True)\n'
                '    runtime.write_bytes(b"!<arch>\\n")\n'
                '    raise SystemExit(0)\n'
                'raise SystemExit(f"unexpected cargo invocation: {sys.argv[1:]}")\n',
                encoding='utf-8',
            )
            write_executable(
                fake_bin / 'cargo',
                f'#!/bin/sh\nexec {real_python} {shlex.quote(str(cargo_py))} "$@"\n',
            )

            (shim / 'sitecustomize.py').write_text(
                'import importlib.abc, importlib.machinery, sys\n'
                'from pathlib import Path\n'
                'class _PatchDarwinHost(importlib.abc.MetaPathFinder):\n'
                '    def find_spec(self, fullname, path, target=None):\n'
                '        if fullname != "darwin_host":\n'
                '            return None\n'
                '        spec = importlib.machinery.PathFinder.find_spec(fullname, path, target)\n'
                '        if spec is None or spec.loader is None:\n'
                '            return spec\n'
                '        original = spec.loader\n'
                '        class _Loader(importlib.abc.Loader):\n'
                '            def create_module(self, spec):\n'
                '                return original.create_module(spec)\n'
                '            def exec_module(self, module):\n'
                '                original.exec_module(module)\n'
                f'                module.zig_libsystem = lambda _work: Path({str(tbd_path)!r}).read_text(encoding="utf-8")\n'
                '        spec.loader = _Loader()\n'
                '        return spec\n'
                'sys.meta_path.insert(0, _PatchDarwinHost())\n',
                encoding='utf-8',
            )

            write_executable(
                fake_bin / 'python3',
                '#!/bin/sh\n'
                'for arg in "$@"; do\n'
                '  if [ "$arg" = "tools/buck2/bootstrap_llvm.py" ]; then\n'
                '    exit 0\n'
                '  fi\n'
                'done\n'
                f'PYTHONPATH={shlex.quote(str(shim))}"${{PYTHONPATH:+:$PYTHONPATH}}"\n'
                'export PYTHONPATH\n'
                f'exec {real_python} "$@"\n',
            )

            env = os.environ.copy()
            env['PATH'] = f'{fake_bin}{os.pathsep}{env.get("PATH", os.defpath)}'
            env['TMPDIR'] = str(tmp)
            env['HIRSEL_CONFIG_PROJECTIONS'] = env.get('HIRSEL_CONFIG_PROJECTIONS') or str(
                ROOT / '.buck2/config-projections.json'
            )

            result = subprocess.run(
                ['bash', str(ROOT / 'tools/install-cargo-toolchain.sh'), '--prefix', str(prefix)],
                cwd=ROOT,
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 0, f'stdout:\n{result.stdout}\nstderr:\n{result.stderr}')
            self.assertIn(f'Installed Hirsel at {prefix}/hirsel', result.stdout)

            installed_kit = prefix / 'libexec/hirsel/darwin-foreign'
            self.assertTrue(installed_kit.is_dir(), 'missing libexec/hirsel/darwin-foreign')
            self.assertTrue((installed_kit / 'darwin-cc').is_file())
            self.assertTrue(os.access(installed_kit / 'darwin-cc', os.X_OK))
            self.assertEqual(os.readlink(installed_kit / 'darwin-cxx'), 'darwin-cc')
            self.assertTrue((installed_kit / 'foreign-archive.sh').is_file())
            self.assertTrue(os.access(installed_kit / 'foreign-archive.sh', os.X_OK))

            # Build the reference kit directly through darwin_foreign.install and require exact parity.
            ref_work = tmp / 'ref-work'
            ref_link_kit = ref_work / 'kit'
            ref_link_kit.mkdir(parents=True)
            apple = apple_records.AppleRecords((ROOT / apple_records.SOURCE).read_text()).rows['macos']
            allowlists = {
                library: ROOT / f'tools/native-toolchain/darwin/{library}.symbols'
                for library in DARWIN
            }
            row = link_kit.darwin_kit(ref_link_kit, allowlists, tbd_text, apple, REGISTRY)
            link_kit.write_manifest(ref_link_kit, {'targets': {TARGET: row}})

            ref_foreign = tmp / 'ref-foreign'
            native_tools = ROOT / 'tools/native-toolchain'
            darwin_foreign.install(
                ref_foreign, ref_link_kit, native_tools / 'llvm-23.lock', native_tools / 'darwin', TARGET
            )

            self.assertEqual(tree_snapshot(installed_kit), tree_snapshot(ref_foreign))
            written = sorted(p.relative_to(installed_kit).as_posix()
                             for p in installed_kit.rglob('*') if not p.is_dir())
            self.assertEqual(written, darwin_foreign.installed(row['libraries']))

            inputs = json.loads((installed_kit / 'inputs.json').read_text(encoding='utf-8'))
            self.assertEqual(inputs['target'], TARGET)
            for name, digest in inputs['link_stubs'].items():
                stub = installed_kit / 'lib' / name
                self.assertTrue(stub.is_file())
                self.assertEqual(hashlib.sha256(stub.read_bytes()).hexdigest(), digest)

            calls = [json.loads(line) for line in invocations.read_text(encoding='utf-8').splitlines()]
            self.assertEqual([call[0] for call in calls[:2]], ['core-product', 'std-product'])
            self.assertEqual(calls[1][calls[1].index('--target') + 1], TARGET)
            programs = ROOT / 'core/programs'
            names = hcfg.read(programs / 'toolchain-packages.hcfg', 'toolchain_v1.Packages')['packages']
            expected = {}
            for name in names:
                manifest = programs / name / 'hirsel.hcfg'
                package = hcfg.read(manifest, 'pkg_v1.Package')
                major = package['version'].split('.')[0]
                expected[f'{package["name"]}-{major}.hpkg'] = manifest.read_bytes()
            installed = {path.name: path.read_bytes() for path in (prefix / 'core-packages').glob('*.hpkg')}
            self.assertEqual(installed, expected)


if __name__ == '__main__':
    unittest.main()
