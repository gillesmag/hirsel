#!/usr/bin/env python3
"""Exercise the released fixture runner through installed package resolution."""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools/toolchain-dist'))
from fixture_dist import RUNNER, stage


def copy_member(name, workspace):
    source = ROOT / 'core/programs' / name
    member = workspace / name
    member.mkdir()
    for path in source.glob('*.hirsel'):
        shutil.copy2(path, member)
    manifest = (source / 'hirsel.hcfg').read_text()
    # Exercise a scoped external identity and the workspace's path bindings.
    manifest = re.sub(r'(name: |Path\(package: )"(\w+)"', r'\1"hirsel.ai/\2"', manifest)
    (member / 'hirsel.hcfg').write_text(manifest)


def install_prefix(prefix):
    compiler = Path(os.environ['HIRSEL_FIXTURE_COMPILER']).resolve()
    installed = json.loads(subprocess.check_output([compiler, 'env', '--json']))
    target = installed['target']
    runtime = Path(os.environ['HIRSEL_FIXTURE_RUNTIMES']) / target / 'libhirsel_core_rt.a'
    embed = Path(os.environ['HIRSEL_FIXTURE_EMBED_RUNTIMES']) / target / 'libhirsel_core_rt.a'
    helper = Path(os.environ['HIRSEL_FIXTURE_EXEC_HELPERS']) / target / 'hirsel-exec-helper'
    kit = Path(os.environ['HIRSEL_FIXTURE_LINK_KIT'])
    # These suites link ordinary native laws against installed std.
    subprocess.run([compiler, 'core-product', '--install', prefix], check=True, stdout=subprocess.DEVNULL)
    subprocess.run([compiler, 'std-product', '--install', prefix, '--target', target,
                    '--link-kit', kit, '--runtime', runtime, '--embed-runtime', embed,
                    '--exec-helper', helper],
                   check=True, stdout=subprocess.DEVNULL)
    return installed


def exercise(hirsel, fixtures, workspace, work, suites):
    home = work / 'home'
    home.mkdir(parents=True)
    env = dict(PATH=os.defpath, HOME=str(home), XDG_CACHE_HOME=str(home / 'cache'), XDG_STATE_HOME=str(home / 'state'),
               TMPDIR=str(home), HIRSEL_JOBS='2')

    def command(*args, failure=None):
        result = subprocess.run(args, cwd=workspace, env=env, text=True, capture_output=True)
        if failure is not None:
            assert result.returncode == 1 and all(text in result.stderr for text in failure), result
        else:
            assert result.returncode == 0, result
        return result.stdout

    command(hirsel, 'lock')
    command(hirsel, 'fetch', 'stun_ice', '--locked')
    definition = 'hirsel.ai/stun_ice@1/laws/binding_vectors'
    result = json.loads(command(hirsel, 'test', 'stun_ice', '--frozen', '--exact', definition, '--json',
                                '--test-cache', work / 'test-cache', '--store', work / 'build',
                                '-o', work / 'stun'))
    assert result['passed'] and len(result['tests']) == 1, result
    assert (result['tests'][0]['definition'], result['tests'][0]['source']) == (definition, 'executed'), result

    def run(suite, member, failure=None):
        return command(fixtures, 'run', suite, '--hirsel', hirsel, '--package', member,
                       '--work', work, failure=failure)

    for suite, inventory in suites.items():
        for member in inventory['members']:
            print(run(suite, member), end='', flush=True)
    path = workspace / 'stun_ice/stun.hirsel'
    source = path.read_text()
    assert source.count('if h.method != 1 {') == 1, path
    path.write_text(source.replace('if h.method != 1 {', 'if h.method == 1 {'))
    command(hirsel, 'lock')
    run('stun-binding-vectors', 'stun_ice', failure=(f'"definition":"{definition}"', '"passed":false'))


def main():
    suites = json.loads((RUNNER / 'suites.json').read_bytes())
    members = sorted({'media_bits', 'sframe'} | {name for suite in suites.values() for name in suite['members']})
    with tempfile.TemporaryDirectory(prefix='hirsel-external-fixtures-') as scratch:
        scratch = Path(scratch)
        prefix = scratch / 'prefix'
        companion = scratch / 'companion'
        workspace = scratch / 'workspace'
        installed = install_prefix(prefix)
        stage(prefix, companion, 'v' + installed['version'], installed['target'], 'buck-fixture-prefix')
        workspace.mkdir()
        for name in members:
            copy_member(name, workspace)
        (workspace / 'hirsel.hcfg').write_text(f'pkg_v1.Workspace(members: {json.dumps(members)})\n')
        exercise(prefix / 'hirsel', companion / 'hirsel-fixtures', workspace, scratch / 'work', suites)
        print(f"fixture laws: {sum(len(s['engines']) * len(s['members']) for s in suites.values())} passed")


if __name__ == '__main__':
    main()
