#!/usr/bin/env python3
"""The migration fixture's `hirsel store rehearse` and catalog snapshot laws.

`wire_admission.py --case cli_dry_run_conflict` runs them with its `--server`
(the seeding migration fixture) and `--compiler`.
"""
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory


def dry_run_conflict(cli):
    store = Path(cli['server']).with_name('migration-store')
    subprocess.run([cli['server'], 'seed'], check=True)
    before = {file.name: file.read_bytes() for file in store.iterdir()}
    done = subprocess.run([cli['compiler'], 'store', 'rehearse', str(store), '--release', cli['server']],
                          capture_output=True, text=True)
    assert done.returncode == 1, (done.stdout, done.stderr)
    assert 'add index unique' in done.stdout.splitlines(), done.stdout
    # The fixture inserts 9 and 3 with value 22, plus 5 with value 17.
    assert 'backfill rows.unique (new index): read 3, wrote 2' in done.stdout.splitlines(), done.stdout
    assert ('refuse SE301 rows.unique: two rows give one Unique key (3 rows, keys '
            '0000000000000003 and 0000000000000009); remedy: change one of the two rows, '
            'or declare the index `Many`') in done.stdout.splitlines(), done.stdout
    assert {file.name: file.read_bytes() for file in store.iterdir()} == before
    # EV-2 through the CLI (STORE-SPEC §1.2 "The catalog snapshot"): the
    # store's snapshot plans what the store does, but for the elements only
    # rows decide (the store sizes line, the SE301 refusal, the backfill
    # counts). The release's own snapshot plans nothing against it.
    with TemporaryDirectory(prefix='wire-snapshot-') as tmp:
        taken, released = Path(tmp) / 'store.snapshot', Path(tmp) / 'release.snapshot'
        for source, output in ((['store', 'snapshot', str(store)], taken), (['store', 'snapshot'], released)):
            subprocess.run([cli['compiler'], *source, '--release', cli['server'], '-o', str(output)], check=True)
        planned = [subprocess.run([cli['compiler'], 'store', 'rehearse', '--snapshot', str(output), '--release',
                                   cli['server']], capture_output=True, text=True) for output in (taken, released)]
    expected = [line.replace('read 3, wrote 2', 'read 0, wrote 0') for line in done.stdout.splitlines()
                if not line.startswith(('store sizes ', 'refuse SE301 '))]
    assert planned[0].returncode == 0 and planned[0].stdout.splitlines() == expected, (planned[0], expected)
    assert planned[1].returncode == 0 and planned[1].stdout.splitlines() == expected[-1:], planned[1]
    assert {file.name: file.read_bytes() for file in store.iterdir()} == before
