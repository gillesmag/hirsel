"""Stage the realtime commit core/programs/realtime_cohort pins, for jobs that need what the
package format omits: test sources, scripts, web assets and vectors.

The toolchain vendors the cohort's libraries (core/tools/toolchain_pins.py); a job outside Buck
that needs the rest of a member fetches the one commit every pin names, here."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools/toolchain-dist'))
import hcfg

REALTIME = ROOT / 'core/programs/realtime_cohort'


def stage(pinset, stage, compiler=None):
    """Stage the one source revision a pinset binds, keyed by member directory.

    Every pin is an exact Git binding to a member of one commit. The package
    format omits test sources, so the commit itself is fetched into a run-owned
    ordinary workspace outside every --libraries root, with its workspace lock.
    Fetched manifests are outside the checkout's RE projections, so the
    compiler reads them.
    """
    members, revisions = {}, set()
    for alias, pin in hcfg.package(pinset, compiler)['dependencies'].items():
        if 'root' not in pin:
            continue  # a toolchain binding, as the cohort's std
        locator = pin.get('locator', {})
        member = hcfg.option(locator['fields']['dir']) if locator.get('case') == 'Git' else None
        if member is None or member in members:
            raise ValueError(f'{pinset}: {alias} is not one exact Git member binding')
        url, rev = locator['fields']['url'], locator['fields']['rev']
        revisions.add((url, rev))
        members[member] = {'package': f'{pin["package"]}@{pin["major"]}', 'root': pin['root'],
                           'revision': f'git:{url}#{rev}/{member}', 'directory': stage / member}
    if len(revisions) != 1:
        raise ValueError(f'{pinset}: expected every pin at one source revision, found {sorted(revisions)}')
    (url, rev), = revisions
    if not re.fullmatch(r'[0-9a-f]{40}', rev):
        raise ValueError(f'{pinset}: {rev!r} is not a full commit')
    stage.mkdir(parents=True)
    git = ['git', '-C', str(stage), '-c', 'advice.detachedHead=false']
    for command in (['init', '--quiet'], ['fetch', '--quiet', '--depth', '1', url, rev],
                    ['checkout', '--quiet', '--detach', 'FETCH_HEAD']):
        subprocess.run(git + command, check=True)
    if (head := subprocess.check_output(git + ['rev-parse', 'HEAD'], text=True).strip()) != rev:
        raise ValueError(f'{url}: fetched {head}, but the pinset binds {rev}')
    if not (stage / 'hirsel.lock').is_file():
        raise ValueError(f'{url}#{rev}: the workspace has no lock')
    for member, source in members.items():
        manifest = source['manifest'] = hcfg.package(source['directory'], compiler)
        found = f'{manifest["name"]}@{manifest["version"].split(".")[0]}'
        if found != source['package']:
            raise ValueError(f'{source["revision"]} holds {found}, but the pinset binds {source["package"]}')
    return members


def realtime(directory, compiler, cohort=REALTIME):
    """The realtime checkout `cohort` pins, staged once under `directory`: its root path."""
    checkout = directory / 'realtime'
    if not checkout.is_dir():
        directory.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='realtime-', dir=directory) as scratch:
            staged = Path(scratch) / 'source'
            stage(cohort, staged, compiler)
            subprocess.run([compiler, 'fetch', staged, '--locked'], check=True, stdout=sys.stderr)
            staged.rename(checkout)
    return checkout
