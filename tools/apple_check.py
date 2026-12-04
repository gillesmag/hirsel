#!/usr/bin/env python3
"""Build the Darwin workspace and iOS embed metadata checks through Buck2."""

import argparse
from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
BUCK2 = ROOT / '.buck2/bin/buck2'


def rust_changed():
    base = subprocess.check_output(['git', 'merge-base', 'HEAD', 'origin/main'], cwd=ROOT, text=True).strip()
    specs = ['*.rs', '**/Cargo.toml', 'Cargo.lock', '.cargo/config.toml', 'tools/toolchain-dist/product.hcfg']
    changed = subprocess.check_output(['git', 'diff', '--name-only', base, '--', *specs], cwd=ROOT, text=True)
    untracked = subprocess.check_output(['git', 'ls-files', '--others', '--exclude-standard', '--', *specs],
                                        cwd=ROOT, text=True)
    return bool(changed.strip() or untracked.strip())


def command():
    return [str(BUCK2), 'build', '--keep-going', '--materializations', 'none', 'root//:apple-check']


def check():
    return subprocess.run(command(), cwd=ROOT).returncode


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--if-changed', action='store_true')
    if parser.parse_args().if_changed and not rust_changed():
        return 0
    synced = subprocess.run([sys.executable, str(ROOT / 'tools/buck2/sync.py'), '--if-stale'], cwd=ROOT)
    return synced.returncode or check()


if __name__ == '__main__':
    sys.exit(main())
