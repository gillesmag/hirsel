#!/usr/bin/env python3
"""Reuse audited Lean verdicts; run the proof on a miss."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

from formal_tools import VEIL, veil

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT.parent))
from tools.lib.verdict import Verdict, file_hash, key  # noqa: E402

AXIOMS = ['Classical.choice', 'Quot.sound', 'propext']
PROVED = {'Proved': {'axioms': AXIOMS}}
PROJECT = ('lean-toolchain', 'lake-manifest.json')


def check(name, project, inputs, verify, *, dependencies=None):
    env = {var: os.environ[var] for var in ('HOME', 'PATH', 'ELAN_HOME', 'TMPDIR', 'LEAN_NUM_THREADS')
           if var in os.environ}
    toolchain = '+' + (project / 'lean-toolchain').read_text().strip()
    lake = ['lake', toolchain, '--no-cache', '--wfail']
    hirsel = os.environ.get('HIRSEL_VERDICT_CLI')
    if not hirsel:
        verify(lake, env, False)
        return
    versions = [subprocess.check_output(cmd, cwd=project, env=env, text=True).strip()
                for cmd in (['elan', '--version'], ['lean', toolchain, '--version'], ['lake', toolchain, '--version'])]
    digest = key('hirsel.verify.lean.v1', name, versions, dependencies, inputs, file_hash(__file__))
    verdict = Verdict(hirsel, 'tool:lean-v1', digest)
    if verdict.get() == PROVED:
        print(f'Lean verdict hit: {name}', file=sys.stderr, flush=True)
        return
    started = time.monotonic()
    verify(lake, env, True)
    verdict.put(PROVED, started)


def core_ir():
    project = ROOT / 'core-ir'
    files = [Path(name) for name in (*PROJECT, 'lakefile.toml', 'OwnSoundness.lean')]
    files += sorted(path.relative_to(project) for path in (project / 'OwnSoundness').rglob('*.lean'))

    def verify(lake, env, publishing):
        cmd = [*lake, 'build', 'OwnSoundness']
        if not publishing:
            subprocess.run(cmd, cwd=project, env=env, check=True)
            return
        # The #guard_msgs axiom audit must elaborate on a publishing miss, not
        # be skipped by a preexisting .olean or a downloaded Lake build.
        with tempfile.TemporaryDirectory(prefix='hirsel-core-ir-') as work:
            for path in files:
                dest = Path(work) / path
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(project / path, dest)
            subprocess.run(cmd, cwd=work, env=env, check=True)

    check('OwnSoundness', project, [(str(path), file_hash(project / path)) for path in files], verify)


def require_clean(root):
    dirty = subprocess.check_output(['git', 'status', '--porcelain', '--untracked-files=no'], cwd=root, text=True)
    if dirty:
        raise SystemExit(f'Veil dependency has tracked edits: {root}')


def pinned_checkout(source, dest, rev, env, url=None):
    subprocess.run(['git', 'clone', '-q', '--shared', '--no-checkout', source, dest], env=env, check=True)
    subprocess.run(['git', 'checkout', '-q', '--detach', rev], cwd=dest, env=env, check=True)
    if url:
        subprocess.run(['git', 'remote', 'set-url', 'origin', url], cwd=dest, env=env, check=True)


def fleet_veil():
    project = veil().resolve()
    proof = ROOT / 'fleet' / 'FleetMoveVeil.lean'
    require_clean(project)
    manifest = json.loads((project / 'lake-manifest.json').read_text())
    packages_dir = Path(manifest['packagesDir'])
    packages = {package['name']: package for package in manifest['packages']}
    if any(package['type'] != 'git' for package in packages.values()):
        raise SystemExit('Veil Lake dependencies must be pinned git checkouts')

    def verify(lake, env, publishing):
        with tempfile.TemporaryDirectory(prefix='hirsel-veil-') as work:
            dest = Path(work) / proof.name
            shutil.copyfile(proof, dest)
            build = project
            if publishing:
                # Lake's freshness checks alone do not attest existing .oleans.
                # Reuse the pinned git objects, never the existing build outputs.
                build = Path(work) / 'veil'
                pinned_checkout(project, build, VEIL, env)
                for name, package in packages.items():
                    relative = packages_dir / name
                    if (project / relative / '.git').exists():
                        pinned_checkout(project / relative, build / relative, package['rev'], env, package['url'])
            # Lake fetches any missing pinned packages before elaborating the proof.
            subprocess.run([*lake, 'lean', str(dest)], cwd=build, env=env, check=True)
            for name, package in packages.items():
                checkout = build / packages_dir / name
                head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=checkout, text=True).strip()
                if head != package['rev']:
                    raise SystemExit(f'Veil dependency does not match the Lake pin: {checkout}')
                require_clean(checkout)

    check('FleetMoveVeil', project, file_hash(proof), verify,
          dependencies=[VEIL, *(file_hash(project / name) for name in (*PROJECT, 'lakefile.lean'))])


def main():
    if len(sys.argv) != 2 or sys.argv[1] != 'core-ir':
        raise SystemExit('usage: proofs/lean_check.py core-ir')
    try:
        core_ir()
    except subprocess.CalledProcessError as error:
        return error.returncode
    return 0


if __name__ == '__main__':
    sys.exit(main())
