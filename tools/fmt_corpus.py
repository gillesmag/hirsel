#!/usr/bin/env python3
"""Audit the regular tracked Hirsel and HCFG blobs of one commit without formatting the checkout."""
import argparse
from collections import Counter, defaultdict
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().with_name('buck2')))
import fmt


SUFFIXES = ('.hirsel', '.hcfg')
MODES = ('source', 'signatures', 'foreign', 'data')
GENERATED = {
    'core/langarena/layout/graph_inputs.hirsel': 'core/langarena/layout/generate.py',
    'core/programs/registry/entry_bundle_fixture.hirsel': 'core/tests/decoder-corpus/c2sp-bundle.json',
    'core/programs/registry/publish_fixture.hirsel': 'core/programs/registry/fixtures/generate.py',
    'core/programs/registry/registry_auth/auth_fixture.hirsel': 'core/programs/registry/fixtures/generate.py',
    'core/programs/runner/runner_wire.hirsel': 'core/tools/frame_vectors.py',
    'core/programs/store/store_corpus_format21.hirsel': 'tools/decoder-fuzz/fixtures.py',
    'core/std/char.hirsel': 'core/tools/unicode_tables.py',
    'core/std/string.hirsel': 'core/tools/unicode_tables.py',
    'core/std/tests/string_normalization.hirsel': 'core/tools/unicode_tables.py',
}


def git(*args, data=None):
    return subprocess.check_output(['git', '--no-replace-objects', *args], cwd=fmt.ROOT, input=data)


def tracked_corpus(revision):
    sha = git('rev-parse', '--verify', '--end-of-options', f'{revision}^{{commit}}').decode().strip()
    paths = {}
    for entry in git('ls-tree', '-r', '-z', '--full-tree', sha).split(b'\0')[:-1]:
        fields, raw_path = entry.split(b'\t', 1)
        mode, kind, oid = fields.split()
        path = os.fsdecode(raw_path)
        if mode in (b'100644', b'100755') and kind == b'blob' and path.endswith(SUFFIXES):
            if path in paths:
                raise ValueError(f'{sha}: duplicate tree path {path!r}')
            paths[path] = oid
    if not paths:
        raise ValueError(f'{sha}: empty formatter corpus')
    return sha, paths


def committed_bytes(paths):
    oids = sorted(set(paths.values()))
    result = io.BytesIO(git('cat-file', '--batch', data=b'\n'.join(oids) + b'\n'))
    blobs = {}
    for oid in oids:
        fields = result.readline().split()
        if len(fields) != 3 or fields[:2] != [oid, b'blob']:
            raise ValueError(f'{oid.decode()}: expected Git blob, got {fields}')
        size = int(fields[2])
        blob = result.read(size)
        if len(blob) != size or result.read(1) != b'\n':
            raise ValueError(f'{oid.decode()}: truncated Git blob')
        blobs[oid] = blob
    if result.read(1):
        raise ValueError('unexpected bytes after Git blob batch')
    return {path: blobs[oid] for path, oid in paths.items()}


def original_byte_reason(path, data):
    if path in fmt.BYTE_SENSITIVE_FIXTURES:
        return 'original-byte fixture registered in tools/buck2/fmt.py'
    if match := fmt.FIXTURE_EXPECTATION.search(data.decode(errors='replace')):
        return match.string[match.start():].strip().splitlines()[0]
    return None


def audit_batch(formatter, mode, action, args, expected):
    records = subprocess.check_output([formatter, action, f'--{mode}', *args]).split(b'\0')
    if records.pop() != b'' or len(records) % 3:
        raise ValueError(f'{mode}: malformed audit output')
    outcomes = {}
    for index in range(0, len(records), 3):
        raw_path, outcome, reason = records[index:index + 3]
        name = Path(os.fsdecode(raw_path))
        if name not in expected or name in outcomes:
            raise ValueError(f'{mode}: unexpected or repeated audit row {name}')
        outcomes[name] = dict(outcome=outcome.decode(), reason=reason.decode())
    if outcomes.keys() != expected.keys():
        raise ValueError(f'{mode}: missing audit rows for {expected.keys() - outcomes.keys()}')
    return outcomes


def audit_printed(formatter, printer, mode, files):
    outcomes = audit_batch(formatter, mode, '--audit-original', files, files)
    triples = {}
    for original, row in outcomes.items():
        if row['outcome'] != 'original-only':
            continue
        first = original.with_suffix('.first')
        second = original.with_suffix('.second')
        for source, target in [(original, first), (first, second)]:
            run = subprocess.run([printer, f'--{mode}', source], capture_output=True)
            if run.returncode:
                row.update(outcome='formatter-refusal' if source == original else 'non-idempotent',
                           reason=run.stderr.decode(errors='replace').strip() or f'exit {run.returncode}')
                break
            target.write_bytes(run.stdout)
        else:
            triples[original] = (original, first, second)
    if triples:
        args = [path for paths in triples.values() for path in paths]
        outcomes.update(audit_batch(formatter, mode, '--audit-rendered', args, triples))
    return outcomes


def audit_rows(formatter, paths, blobs, printer=None):
    manifests = [path for path in paths if Path(path).name == 'hirsel.hcfg']
    foreign = fmt.declared_foreign_sources(manifests, lambda path: fmt.hcfg.projected(
        fmt.ROOT / path, projections=fmt.hcfg.projection_path(fmt.ROOT), input_bytes=blobs[path]))
    rows = {}
    batches = defaultdict(dict)
    with tempfile.TemporaryDirectory(prefix='hirsel-format-corpus-') as scratch:
        for index, (path, oid) in enumerate(sorted(paths.items())):
            data = blobs[path]
            original = original_byte_reason(path, data)
            mode = fmt.case_mode(path, foreign)
            rows[path] = {'path': path, 'mode': mode, 'blob': oid.decode()}
            if original:
                rows[path]['original_byte_reason'] = original
            if owner := GENERATED.get(path):
                rows[path]['generator'] = owner
            name = Path(scratch) / str(index)
            name.write_bytes(data)
            batches[mode, bool(original)][name] = path

        for (mode, original_only), files in batches.items():
            if printer and not original_only:
                outcomes = audit_printed(formatter, printer, mode, files)
            else:
                action = '--audit-original' if original_only else '--audit'
                outcomes = audit_batch(formatter, mode, action, files, files)
            for name, result in outcomes.items():
                rows[files[name]].update(result)
    if rows.keys() != paths.keys() or any('outcome' not in row for row in rows.values()):
        raise ValueError('corpus outcomes do not match the tracked path set exactly')
    return list(rows.values())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('revision', help='Commit whose tree and blobs form the corpus')
    parser.add_argument('--formatter', type=Path, required=True, help='Built hirsel-core-syntax executable with the audit entry points')
    parser.add_argument('--printer', type=Path, help='Use a separate candidate hirsel-core-syntax binary')
    parser.add_argument('--output', type=Path, required=True, help='Per-path JSON outcome report')
    args = parser.parse_args()
    sha, paths = tracked_corpus(args.revision)
    formatter = args.formatter.resolve(strict=True)
    printer = args.printer.resolve(strict=True) if args.printer else None
    rows = audit_rows(formatter, paths, committed_bytes(paths), printer)
    counts = Counter(Path(path).suffix for path in paths)
    outcomes = Counter(row['outcome'] for row in rows)
    cohorts = Counter(row['mode'] for row in rows if row['outcome'] in ('stable', 'canonical-drift'))
    args.output.write_text(json.dumps({
        'sha': sha, 'printer': str(printer or formatter), 'oracle': str(formatter),
        'counts': counts, 'outcomes': outcomes, 'verified_by_mode': cohorts, 'rows': rows,
    }, indent=2, ensure_ascii=True) + '\n')
    print(f'{sha}: {dict(counts)}; {dict(outcomes)}; verified by mode {dict(cohorts)}')
    return int(any(not cohorts[mode] for mode in MODES) or any(
        row['outcome'] not in ('stable', 'canonical-drift')
        and not (row.get('original_byte_reason') and row['outcome'] in
                 ('original-only', 'syntax-refusal', 'resource-refusal')) for row in rows))


if __name__ == '__main__':
    sys.exit(main())
