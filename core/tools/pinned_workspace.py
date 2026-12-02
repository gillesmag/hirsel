"""Stage pinned Git sources for jobs that need tests, scripts, assets or vectors."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
try:
    from tools.lib import hcfg
except ModuleNotFoundError:
    sys.path.insert(0, str(ROOT))
    from tools.lib import hcfg

REALTIME = ROOT / 'core/programs/realtime_cohort'


def repositories(pinset, compiler):
    """Group exact package bindings by Git repository and commit."""
    groups = {}
    for alias, pin in hcfg.package(pinset, compiler)['dependencies'].items():
        if 'root' not in pin:
            continue  # a toolchain binding, as the cohort's std
        locator = pin.get('locator', {})
        if locator.get('case') != 'Git':
            raise ValueError(f'{pinset}: {alias} is not one exact Git member binding')
        fields = locator['fields']
        url, rev = fields['url'], fields['rev']
        if not re.fullmatch(r'[0-9a-f]{40}', rev) or hcfg.option(fields['reference']) is not None:
            raise ValueError(f'{pinset}: {alias} must name a full commit without a reference')
        member = hcfg.option(fields['dir'])
        revision = f'git:{url}#{rev}' + (f'/{member}' if member is not None else '')
        groups.setdefault((url, rev), {})[alias] = {
            'package': f'{pin["package"]}@{pin["major"]}',
            'root': pin['root'],
            'revision': revision,
            'member': member or '.',
        }
    return groups


def checkout_revision(stage, url, rev, *, env=None):
    """Fetch one exact commit into a run-owned workspace."""
    if not re.fullmatch(r'[0-9a-f]{40}', rev):
        raise ValueError(f'{url}: {rev!r} is not a full commit')
    stage.mkdir(parents=True)
    git = ['git', '-C', str(stage), '-c', 'advice.detachedHead=false']
    for command in (['init', '--quiet'], ['fetch', '--quiet', '--depth', '1', url, rev],
                    ['checkout', '--quiet', '--detach', 'FETCH_HEAD']):
        subprocess.run(git + command, check=True, env=env)
    if (head := subprocess.check_output(git + ['rev-parse', 'HEAD'], text=True, env=env).strip()) != rev:
        raise ValueError(f'{url}: fetched {head}, but the pinset binds {rev}')
    if not (stage / 'hirsel.lock').is_file():
        raise ValueError(f'{url}#{rev}: the workspace has no lock')


def stage_members(stage, revision, members, compiler):
    checkout_revision(stage, *revision)
    for source in members.values():
        source['directory'] = stage / source['member']
        manifest = source['manifest'] = hcfg.package(source['directory'], compiler)
        found = f'{manifest["name"]}@{manifest["version"].split(".")[0]}'
        if found != source['package']:
            raise ValueError(f'{source["revision"]} holds {found}, but the pinset binds {source["package"]}')
    return members


def fetch_workspace(compiler, checkout, *options, env=None):
    """Fetch exact manifest pins and record this toolchain's edges in the run-owned lock."""
    subprocess.run([compiler, 'fetch', checkout, *options], check=True, env=env, stdout=sys.stderr)


def stage(pinset, stage, compiler=None, *, fetch=False):
    """Stage each pinned commit once, keyed by member directory or standalone package alias."""
    sources = {}
    for index, (revision, members) in enumerate(repositories(pinset, compiler).items()):
        checkout = stage / str(index)
        staged = stage_members(checkout, revision, members, compiler)
        if fetch:
            fetch_workspace(compiler, checkout)
        for alias, source in staged.items():
            member = source['member']
            key = alias if member == '.' else member
            if key in sources:
                raise ValueError(f'{pinset}: multiple packages stage as {key}')
            sources[key] = source
    return sources


def stage_repository(directory, compiler, name, alias, cohort):
    """Return the checkout and package paths for `alias`."""
    matches = [(revision, members) for revision, members in repositories(cohort, compiler).items()
               if alias in members]
    if not matches:
        raise ValueError(f'{cohort}: missing {alias} pin')
    (revision, members), = matches
    member = members[alias]['member']
    checkout = directory / f'{name}-{revision[1]}'
    if not checkout.is_dir():
        directory.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix=f'{name}-', dir=directory) as scratch:
            staged = Path(scratch) / 'source'
            stage_members(staged, revision, members, compiler)
            fetch_workspace(compiler, staged)
            staged.rename(checkout)
    return checkout, checkout / member


def realtime(directory, compiler, cohort=REALTIME):
    """Return the pinned realtime checkout, staged once under `directory`."""
    checkout, _ = stage_repository(directory, compiler, 'realtime', 'dtls', cohort)
    return checkout


def quic(directory, compiler, cohort=REALTIME):
    """Return the pinned QUIC source directory, staged once under `directory`."""
    _, package = stage_repository(directory, compiler, 'quic', 'quic', cohort)
    return package
