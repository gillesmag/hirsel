#!/usr/bin/env python3
"""Audit the installed Runner's backing constructors, binding API and a Disk-only Place."""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile


LOCAL = ['Dir', 'Clock', 'Random', 'Tasks']
BUCKET = ['Dir', 'Net', 'Clock', 'Random', 'Tasks', 'Secret', 'Cred']
DISK_PLACE = ['Dir', 'Net', 'Clock', 'Random', 'Stderr', 'Process', 'Tasks', 'Args', 'Secret', 'Telemetry']
BACKINGS = {
    'memory_backing': ['Random'],
    'disk_backing': LOCAL,
    'temp_backing': LOCAL,
    'sim_backing': LOCAL,
    'bucket_backing': BUCKET,
    'streamed_bucket_backing': BUCKET,
}



def check_binding_interface(interface):
    leaked = set()
    for module in interface['modules']:
        for item in module['items']:
            if item['name'] == 'pair_ingress' or module['path'] in [['ingress'], ['ingress_fixture']]:
                leaked.add(item['definition'])
            if item['kind'] != 'function':
                continue
            inputs, _, output = item['signature'].rpartition('->')
            takes_policy = re.search(r'\b(Wire|BindGrant)\b', inputs) or (
                'StaticFn' in inputs and re.search(r'\b(BoundCaller|WatchedCaller|LiveBinding|Caller)\b', inputs))
            caller_result = re.match(
                r'\s*(?:Result\[)?(?:[\w@./]+[./])?(?:BoundCaller|WatchedCaller|LiveBinding|Caller)\b', output)
            binds_credential = re.search(r'\bBytes\b', inputs) and caller_result
            builds_binding = re.search(r'\b(Wire|BindGrant)\b', output)
            if (binds_credential or builds_binding) and not takes_policy:
                leaked.add(item['definition'])
    assert not leaked, f"Runner exports a fixed caller binding: {sorted(leaked)}"


def audit(work):
    prefix = work / 'toolchain'
    compiler = Path(os.environ['HIRSEL_BACKING_COMPILER']).resolve()
    for product in ['core-product', 'std-product']:
        subprocess.run([compiler, product, '--install', prefix], check=True, stdout=subprocess.DEVNULL)
    for package in ['RUNNER', 'STORE']:
        archive = prefix / 'core-packages' / f'{package.lower()}-1.hpkg'
        shutil.copyfile(os.environ[f'HIRSEL_BACKING_{package}'], archive)
    hirsel = prefix / 'hirsel'
    probe = work / 'probe'
    probe.mkdir()
    shutil.copyfile('core/programs/runner/tests/backing_authority.hirsel', probe / 'probe.hirsel')
    (probe / 'hirsel.hcfg').write_text('''pkg_v1.Package(
        name: "local/probe", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("probe.hirsel", "probe")],
        dependencies: [("runner", Toolchain(package: "runner", major: 1, authority: [])),
                       ("store", Toolchain(package: "store", major: 1, authority: []))])
''')
    disk = work / 'disk'
    disk.mkdir()
    for file in ['hirsel.hcfg', 'main.hirsel']:
        shutil.copyfile(Path('bench/place-density') / file, disk / file)
    (work / 'hirsel.hcfg').write_text(f'''pkg_v1.Workspace(
        members: ["probe", "disk"], root_package: Some(Package(
        name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")],
        dependencies: [("probe", Path(package: "local/probe", major: 1, path: "probe",
                                     authority: [{", ".join(BUCKET)}])),
                       ("disk", Path(package: "local/place_density", major: 1, path: "disk",
                                    authority: [{", ".join(DISK_PLACE)}]))])))
''')
    (work / 'main.hirsel').write_text('pub fn main() -> Result[(), Exit] { Ok(()) }\n')
    subprocess.run([hirsel, 'lock', '.'], cwd=work, check=True)
    interface = json.loads(subprocess.check_output(
        [hirsel, 'inspect', 'runner', '--interface', '--json', '--frozen'], cwd=probe))
    check_binding_interface(interface)
    constructors = {item['name'] for module in interface['modules'] for item in module['items']
                    if item['kind'] == 'function' and '->' in item['signature']
                    and re.search(r'\bBacking\b', item['signature'].rsplit('->', 1)[1])}
    assert constructors == BACKINGS.keys(), (constructors, BACKINGS.keys())

    report = json.loads(subprocess.check_output([hirsel, 'audit', '.', '--frozen', '--json'], cwd=work))
    cards = {p['id']: p['card']['reached'] for p in report['packages']}
    assert cards.keys().isdisjoint({'hirsel.ai/runner_fixtures@1', 'hirsel.ai/checkbox@1'}), cards.keys()
    for package, expected in [('local/probe@1', {f'probe/{k}': v for k, v in BACKINGS.items()}),
                              ('local/place_density@1', {'main/main': DISK_PLACE})]:
        reached = cards[package]
        assert all(row['unresolved'] is None for row in reached.values()), reached
        actual = {name: set(row['kinds']) for name, row in reached.items()}
        assert actual == {name: set(kinds) for name, kinds in expected.items()}, (package, actual, expected)


if __name__ == '__main__':
    with tempfile.TemporaryDirectory(prefix='runner-backing-authority-') as directory:
        audit(Path(directory).resolve())
