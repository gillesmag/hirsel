"""Run an Apple Cargo check from declared Buck inputs, without network access."""

import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile


def vendor(out, pairs):
    output = Path(out)
    output.mkdir()
    for checksum, archive in zip(pairs[::2], pairs[1::2], strict=True):
        archive = Path(archive)
        package = output / archive.name.removesuffix('.crate')
        shutil.copytree(archive, package)
        # Buck verifies the archive against Cargo.lock before extracting it.
        (package / '.cargo-checksum.json').write_text(json.dumps({'files': {}, 'package': checksum}))


def check(out, cargo, sysroot, clang, registry, target, *args):
    cargo, sysroot, clang, registry = (Path(path).absolute() for path in (cargo, sysroot, clang, registry))
    triple = target.replace('-', '_')
    with tempfile.TemporaryDirectory(prefix='hirsel-apple-check-') as scratch:
        home = Path(scratch)
        # Host build scripts and proc macros link on Linux. Target C compilation
        # stays disabled because these checks emit metadata only.
        cc = home / 'cc'
        cc.write_text(f'#!/bin/sh\nexec {shlex.quote(str(clang / "bin/clang"))} -fuse-ld=lld "$@"\n')
        cc.chmod(0o755)
        env = {
            'PATH': f'{home}:/usr/bin:/bin',
            'HOME': scratch,
            'CARGO_HOME': str(home / 'cargo'),
            'CARGO_TARGET_DIR': str(home / 'target'),
            'CARGO_ENCODED_RUSTFLAGS': '\x1f'.join(('-Awarnings', '--sysroot', str(sysroot))),
            'CRATE_CC_NO_DEFAULTS': '1',
            'HIRSEL_METADATA_CHECK': '1',
            'LLVM_SYS_231_PREFIX': str(clang),
            'RUSTC': str(sysroot / 'bin/rustc'),
            f'CC_{triple}': 'true',
            f'CXX_{triple}': 'true',
            f'AR_{triple}': 'true',
        }
        command = [cargo, 'check', '--frozen', '--quiet', '--target', target, '--keep-going',
                   '--config', 'source.crates-io.replace-with="buck-registry"',
                   '--config', f'source.buck-registry.directory={json.dumps(str(registry))}', *args]
        status = subprocess.run(command, env=env).returncode
    if status:
        print(f'apple check: compilation failed for {target}', file=sys.stderr)
    else:
        Path(out).write_text(f'{target}\n')
    return status


if __name__ == '__main__':
    mode, *arguments = sys.argv[1:]
    if mode == 'vendor':
        vendor(arguments[0], arguments[1:])
    else:
        sys.exit(check(*arguments))
