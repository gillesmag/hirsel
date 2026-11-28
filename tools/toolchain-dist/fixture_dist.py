"""Assemble the fixtures shipped beside a relocatable toolchain prefix."""
import hashlib
import json
from pathlib import Path
import shutil


ROOT = Path(__file__).resolve().parents[2]
RUNNER = ROOT / 'tools/decoder-fuzz'
CORPUS = ROOT / 'core/tests/decoder-corpus'
PAIR = 'hirsel-fixture-pair.json'


def sha256(file):
    with file.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def stage(prefix, companion, release, target, revision):
    record = dict(version=1, release=release, host=target, target=target, revision=revision,
                  hirsel_sha256=sha256(prefix / 'hirsel'))
    companion.mkdir()
    for name in ('hirsel-fixtures', 'fixtures.py', 'suites.json'):
        shutil.copy2(RUNNER / name, companion / name)
    (companion / 'fixtures.py').chmod(0o644)
    shutil.copy2(ROOT / 'LICENSE', companion / 'LICENSE')
    corpus = companion / 'corpus'
    corpus.mkdir()
    suites = json.loads((companion / 'suites.json').read_bytes())
    for suite in suites.values():
        for fixture in suite['members'].values():
            if stem := fixture.get('corpus'):
                shutil.copy2(CORPUS / f'{stem}.json', corpus)
    content = json.dumps(record, indent=2) + '\n'
    (companion / PAIR).write_text(content)
    (prefix / PAIR).write_text(content)
