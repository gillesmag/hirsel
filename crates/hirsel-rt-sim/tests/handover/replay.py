"""Run hirsel test --sim and --sim-replay with the matching HIRSEL_CORE_RT_SIM_ARCHIVE.

Usage: python3 replay.py /path/to/installed/hirsel
The CLI supplies simulated Net and Clock when the runner grants Tasks and Handover.
"""

import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


HERE = Path(__file__).resolve().parent
SEEDS = range(9577, 9585)


def run(package, seeds, probe, *flags):
    command = [
        sys.argv[1], 'test', package, '--exact', 'local/handover@1/main/handover_l3',
        '--set', 'tests.root_limit=16777216', '--grant', 'Tasks', '--grant', 'Handover',
        '--libraries', HERE.parents[3] / 'core', '--package-store', package.parent / 'packages',
        '--rerun', '--json', *flags,
    ]
    completed = subprocess.run(command, stdout=subprocess.PIPE, text=True, check=False)
    if completed.returncode != int(probe):
        raise RuntimeError(completed.stdout[:2000])
    rows = json.loads(completed.stdout)['result']['tests']
    if sorted(row['seed'] for row in rows) != list(seeds):
        raise RuntimeError('missing or duplicate L3 seed')
    for row in rows:
        if (row['definition'] != 'local/handover@1/main/handover_l3'
                or row['engine'] != 'cranelift' or row['source'] != 'executed'
                or row['passed'] == probe or row['timed_out'] or row['status'] != int(probe)):
            raise RuntimeError(str(row)[:1000])
        if probe:
            if row['failure'] != {'kind': 'exit', 'detail': 'status 1', 'site': None}:
                raise RuntimeError(row['failure'])
            sim = row['sim']
            if (not sim['token'] or not sim['trace_digest'] or sim['root_seed'] != row['seed']
                    or sim['minimized'] or not any('HandoverStep(' in s for s in sim['interleaving'])):
                raise RuntimeError('missing HandoverStep trace or original replay token')
    return rows


def verify(root):
    law = root / 'law'
    probe = root / 'probe'
    for package in (law, probe):
        package.mkdir()
        shutil.copyfile(HERE / 'hirsel.hcfg', package / 'hirsel.hcfg')
    source = (HERE / 'main.hirsel').read_text()
    (law / 'main.hirsel').write_text(source)
    # The runner exports replay tokens only for failures. Change only the final
    # result in a temporary copy, after every assertion and every Unit join.
    prefix, end, tail = source.rpartition('    Ok(())\n}')
    if not end or tail.strip():
        raise RuntimeError('unexpected L3 ending')
    (probe / 'main.hirsel').write_text(prefix + '    Error(())\n}\n')
    for strategy in ('pct3', 'adversarial'):
        flags = ('--sim', '--seed-base', str(SEEDS.start), '--seeds', str(len(SEEDS)),
                 '--sim-strategy', strategy, '--no-sim-minimize')
        run(law, SEEDS, False, *flags)
        print(strategy, len(SEEDS), 'L3 seeds passed', flush=True)
        for row in run(probe, SEEDS, True, *flags):
            original = row['sim']
            seed = row['seed']
            replay, = run(probe, [seed], True, '--sim-replay', original['token'])
            if original['strategy'] != strategy or any(
                original[k] != replay['sim'][k]
                for k in ('token', 'trace_digest', 'build_digest_short', 'override_count')
            ):
                raise RuntimeError(f'{strategy} seed {seed} replay drift')
            print(strategy, seed, original['override_count'], original['trace_digest'], flush=True)


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as directory:
        verify(Path(directory))
