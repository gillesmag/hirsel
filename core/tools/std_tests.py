#!/usr/bin/env python3
"""Run core/std/tests across the evaluator, Cranelift, and LLVM."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from contract_exec import fixture_source, library_sources  # noqa: E402


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('compiler')
    parser.add_argument('--backend', default='eval,cranelift,llvm')
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    runtime = Path(os.environ['HIRSEL_CORE_RT_ARCHIVE']).resolve()
    tests = {p: re.findall(r'^@test\s+fn\s+(\w+)', p.read_text(), re.M)
             for p in sorted((root / 'core/std/tests').glob('*.hirsel'))}
    modules = [p for p, names in tests.items() if names]
    if not modules:
        print('no core/std/tests module declares a @test', file=sys.stderr)
        return 1
    exact = [word for p in modules for name in tests[p]
             for word in ('--exact', f'stdtests@1/tests/{p.stem}/{name}')]
    core = {'name': 'core', 'version': '1'}
    std = {'name': 'std', 'version': '1'}
    with tempfile.TemporaryDirectory(prefix='std-tests-') as scratch:
        scratch = Path(scratch)
        test_sources = scratch / 'sources'
        test_sources.mkdir()
        for path in modules:
            (test_sources / path.name).write_text(fixture_source(path))
        inputs = {'core': core, 'packages': [
            {'package': core, 'sources': library_sources(root / 'core/core', True), 'dependencies': []},
            {'package': std, 'sources': library_sources(root / 'core/std', False), 'dependencies': [core]},
            {'package': {'name': 'stdtests', 'version': '1'},
             'sources': [{'file': str(test_sources / p.name), 'modules': ['tests', p.stem], 'signatures': False}
                         for p in modules],
             'dependencies': [core, std]}]}
        (scratch / 'inputs.json').write_text(json.dumps(inputs))
        result = subprocess.run(
            [args.compiler, 'test', '--inputs', scratch / 'inputs.json', '--runtime', runtime,
             '--store', scratch / 'store', '--test-cache', scratch / 'test-cache',
             '-o', scratch / 'programs', '--backend', args.backend, '--grant', 'Tasks',
             '--set', f'tests.root_limit={64 << 20}', *exact, '--json'],
            stdout=subprocess.PIPE, text=True)
    print(result.stdout, end='', flush=True)
    envelope = json.loads(result.stdout) if result.stdout else {}
    report = envelope.get('result') or {} if envelope.get('v') == 2 else envelope
    ran = {row['definition'] for row in report.get('tests', [])}
    if ran != set(exact[1::2]):
        print(f'the run did not report each named test: {sorted(ran)}', file=sys.stderr)
        return 1
    return 1 if result.returncode else 0


if __name__ == '__main__':
    raise SystemExit(main())
