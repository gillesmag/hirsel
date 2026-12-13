#!/usr/bin/env python3
"""Run source and repository checks on the change, without building."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import subprocess
import sys
import time

from gate_paths import Changes, ROOT, under

sys.path.insert(0, str(ROOT / 'tools'))
import check_boundaries
import check_bug_classes
import check_doc_refs
import check_env_vars
import check_file_lengths
import check_pool_budgets
import check_repo_hygiene
import check_spec_narration
import check_target
import check_test_runners
import check_unreachable_rationale
import check_workflows
import doc_gate


EDITOR = 'editors/tree-sitter-hirsel'
EDITOR_WORDS = 'crates/hirsel-core-syntax/src/symbols.rs'
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / EDITOR))
import corpus_manifest
DOC_INPUTS = (
    'crates/hirsel-cli-args/src', 'crates/hirsel-distribution/src/lib.rs',
    'core/programs/store', 'tools/doc_constants.py', 'tools/doc_gate.py',
    'tools/check_doc_refs.py', 'tools/check_spec_narration.py', doc_gate.REGISTRY,
)



def script(file, *args):
    return subprocess.run([sys.executable, str(ROOT / file), *args], cwd=ROOT, check=False).returncode == 0


def editor_input(path, gated=None):
    return corpus_manifest.is_editor_input(ROOT, path, gated)


def notices_input(path):
    return (under(path, 'Cargo.lock', 'tools/native-toolchain', 'tools/toolchain-dist')
            or ('/' not in path and path.startswith('NOTICES') and path.endswith('.md')))


def check_docs(errors):
    ok = True
    for error in errors:
        print(error, file=sys.stderr)
        ok = False
    return ok


def checks(changes):
    full = changes is None
    paths = changes.paths if changes else []
    deleted = changes.deleted if changes else set()

    def touches(*roots):
        return any(under(path, *roots) for path in paths)

    docs = touches('docs', *DOC_INPUTS) or any(path.endswith('.md') for path in paths)
    refs = docs or any(under(path, 'core', 'crates', 'tools', 'docs') for path in deleted)
    rust = any(path.endswith('.rs') for path in paths)
    editor_full = full or touches(EDITOR, corpus_manifest.REGISTRY)
    gated_docs = corpus_manifest.registry_doc_paths(ROOT)
    editor_paths = [path for path in paths if editor_input(path, gated_docs) and (ROOT / path).is_file()]
    editor_args = [] if editor_full else ['--paths', *('./' + path for path in editor_paths)]

    return [
        ('file lengths', full or bool(paths), lambda: check_file_lengths.check_changed(ROOT, full_tree=full)),
        ('repo hygiene', full or bool(paths), lambda: check_repo_hygiene.check(ROOT, None if full else paths)),
        ('boundaries', full or rust, lambda: check_boundaries.check(ROOT)),
        ('bug classes', full or rust, lambda: check_bug_classes.check(ROOT)),
        ('developer environment', full or rust, lambda: check_env_vars.check(ROOT)),
        ('unreachable rationale', full or rust, lambda: check_unreachable_rationale.check(ROOT)),
        ('target', full or rust, lambda: check_target.check(ROOT, paths=None if full else paths)),
        ('spec narration', full or docs, lambda: check_spec_narration.check(ROOT, blocking=True)),
        ('doc references', full or refs, lambda: check_docs(check_doc_refs.check(ROOT))),
        ('doc gate', full or docs, lambda: check_docs(doc_gate.check(ROOT))),
        ('workflows', full or touches('.github'), lambda: check_workflows.check(ROOT)),
        ('notices', full or any(map(notices_input, paths)), lambda: script('tools/toolchain-dist/notices.py', '--check')),
        ('pool budgets', full or touches('tools/buck2') or any(Path(path).name == 'BUCK' for path in paths),
         lambda: check_pool_budgets.check(ROOT)),
        ('test runners', full or changes.graph or touches('tools/ci', 'tools/check_test_runners.py'),
         lambda: check_test_runners.check(ROOT)),
        ('editor corpus', editor_full or bool(editor_paths) or touches(EDITOR_WORDS),
         lambda: script(f'{EDITOR}/check-local', '--check-only', *editor_args)),
    ]


def run_check(name, check):
    started = time.monotonic()
    try:
        ok = check()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f'lint: {name}: {error}', file=sys.stderr)
        ok = False
    print(f'lint: {name}: {"pass" if ok else "fail"} in {time.monotonic() - started:.2f}s', flush=True)
    return ok


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--full-tree', action='store_true', help='Run every source check.')
    args = parser.parse_args(argv)
    selected = [(name, check) for name, enabled, check in checks(None if args.full_tree else Changes(ROOT)) if enabled]
    with ThreadPoolExecutor(max_workers=4) as executor:
        results = [executor.submit(run_check, name, check) for name, check in selected]
        return int(not all([result.result() for result in results]))


if __name__ == '__main__':
    sys.exit(main())
