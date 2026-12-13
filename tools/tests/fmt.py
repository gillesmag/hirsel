#!/usr/bin/env python3
"""Exercise the formatting, lint and Buck gate entry points."""

from contextlib import ExitStack, redirect_stderr, redirect_stdout
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / 'tools/buck2'), str(ROOT / 'tools')]
import ci_gates
import fmt
import lint
from gate_paths import Changes


class Fixture(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.git('init', '-q', '-b', 'main')
        self.git('config', 'user.name', 'test')
        self.git('config', 'user.email', 'test@example.invalid')
        self.write('.gitignore', '.buck2/\n')
        self.write('Cargo.toml', '[workspace]\nmembers = ["crates/*"]\n[workspace.package]\nedition = "2024"\n')
        self.write('crates/example/Cargo.toml', '[package]\nname = "example"\nedition = "2021"\n')
        self.write('crates/example/src/lib.rs', 'fn old() {}\n')
        self.write('src/lib.rs', '')
        self.write('core/front/cases/case.hirsel', 'fn f() -> u64 {\n    1\n}\n')
        self.write('core/front/cases/deleted.hirsel', 'fn f() {}\n')
        self.write('core/front/cases/legacy.hirsel', 'fn old() {}\n')
        fake = self.write('.buck2/bin/fake-case-formatter', '''#!/usr/bin/env python3
# The fixture's formatter oracle: canonical hirsel ends in a newline and carries no
# compact `){` or mid-line doubled spaces. Selection logic is what these tests check.
import re
import sys
status = 0
for path in [arg for arg in sys.argv[1:] if not arg.startswith('--')]:
    text = open(path).read()
    if not text.endswith('\\n') or re.search(r'\\S  ', text) or '){' in text:
        print(path)
        status = 1
sys.exit(status)
''')
        fake.chmod(0o755)
        formatter = str(Path(os.environ.get('HIRSEL_TEST_CASE_FORMATTER', str(fake))).resolve())
        self.formatter_log = self.root / '.buck2/formatter-invocations.jsonl'
        wrapper = self.write('.buck2/bin/case-formatter', f'''#!/usr/bin/env python3
import json, os, sys
with open({str(self.formatter_log)!r}, 'a') as log:
 log.write(json.dumps(sys.argv[1:]) + '\\n')
os.execv({formatter!r}, [{formatter!r}, *sys.argv[1:]])
''')
        wrapper.chmod(0o755)
        compiler = self.write('.buck2/bin/hirsel', '#!/bin/sh\nexit 0\n')
        compiler.chmod(0o755)
        self.buck_log = self.root / '.buck2/buck.jsonl'
        buck = self.write('.buck2/bin/buck2', f'''#!/usr/bin/env python3
import json, os, sys
with open({str(self.buck_log)!r}, 'a') as log:
    log.write(json.dumps(sys.argv[1:]) + '\\n')
if '--show-json-output' in sys.argv:
    artifacts = {{'{ci_gates.SYNTAX}': {str(wrapper)!r}, '{ci_gates.COMPILER}': {str(compiler)!r},
                  '{ci_gates.RUNTIME_PIC}': 'fixture-runtime.a'}}
    target = sys.argv[-1]
    print(json.dumps({{target: artifacts[target]}}))
elif sys.argv[-1] == '{ci_gates.DARWIN_IMPORT_LAW}':
    sys.exit(int(os.environ.get('FIXTURE_DARWIN_STATUS', '0')))
''')
        buck.chmod(0o755)
        self.write(fmt.RUSTFMT, '#!/bin/sh\nexit 0\n').chmod(0o755)
        self.write('tools/buck2/sync.py', '')
        # The fixture's notice record: NOTICES.md and NOTICES-aarch64.md are renders of the
        # inventory beside them, as tools/toolchain-dist/notices.py --check states the law.
        self.write('tools/toolchain-dist/inventory.txt', '# Distribution notices\n\n| `hirsel` | the compiler |\n')
        for record in ('NOTICES.md', 'NOTICES-aarch64.md'):
            self.write(record, (self.root / 'tools/toolchain-dist/inventory.txt').read_text())
        self.write('tools/toolchain-dist/notices.py', '''#!/usr/bin/env python3
import sys
from pathlib import Path
root = Path(__file__).resolve().parents[2]
assert sys.argv[1:] == ['--check'], sys.argv
render = (root / 'tools/toolchain-dist/inventory.txt').read_text()
stale = [name for name in ('NOTICES.md', 'NOTICES-aarch64.md')
         if (root / name).read_text() != render]
if stale:
    print(f'notices: {", ".join(stale)} is stale: run tools/toolchain-dist/notices.py --write',
          file=sys.stderr)
    sys.exit(2)
''')
        self.write('core/std/API-INDEX.md', 'current')
        self.write('docs/gated-documents.txt',
                   'docs/PRIMER.md fences-std commands\n'
                   'docs/COOKBOOK.md fences-std\n'
                   'docs/place-store.md commands\n'
                   'third-party/NOTICES.md exempt: license text\n')
        self.write('core/tools/settings_reference.py', 'import sys\nassert "--check" in sys.argv\n')
        self.write('editors/tree-sitter-hirsel/check-local', 'import sys\nassert "--check-only" in sys.argv\n')
        self.write('core/tools/check_std_api_recipes.py', '''import os, sys
print('API signatures')
sys.exit(int(os.environ.get('FIXTURE_RECIPES_STATUS', '0')))
''')
        self.write('core/tools/std_api_index.py', '''import os, subprocess, sys
from pathlib import Path

assert sys.argv[1:] == ['--check']
subprocess.run([os.environ['HIRSEL']], check=True)
index = Path(__file__).resolve().parents[1] / 'std/API-INDEX.md'
sys.exit(index.read_text() != 'current')
''')
        self.git('add', '.')
        self.git('commit', '-qm', 'base')
        self.git('update-ref', 'refs/remotes/origin/main', 'HEAD')
        patches = ExitStack()
        self.addCleanup(patches.close)
        for module in (fmt, lint, ci_gates):
            patches.enter_context(patch.object(module, 'ROOT', self.root))
        patches.enter_context(patch.object(ci_gates, 'BUCK2', buck))
        patches.enter_context(patch.dict(sys.modules, {'settings_reference': SimpleNamespace(
            DECLARATIONS=(), operator_inputs=lambda: ['docs/operator-settings.md'])}))

    def git(self, *args):
        return subprocess.check_output(['git', *args], cwd=self.root, text=True)

    def write(self, path, text):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)
        return file

    def run_result(self, main, *args):
        output = io.StringIO()
        run = subprocess.run

        def capture(command, **kwargs):
            if any(key in kwargs for key in ('stdout', 'stderr', 'capture_output')):
                return run(command, **kwargs)
            done = run(command, capture_output=True, **kwargs)
            output.write(os.fsdecode(done.stdout))
            output.write(os.fsdecode(done.stderr))
            return done

        with redirect_stdout(output), redirect_stderr(output), patch('subprocess.run', side_effect=capture):
            status = main(args)
        return status, output.getvalue()

    def run_ci_result(self, *args):
        return self.run_result(ci_gates.main, *args)

    def run_ci(self, *args):
        return ci_gates.main(args)

    def formatter_invocations(self):
        return self.log_rows(self.formatter_log)

    def formatter_invocations_with(self, path):
        return [args for args in self.formatter_invocations() if path in args]

    def log_rows(self, path):
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []


class ChangedCases(Fixture):
    def test_noncanonical_changed_case_fails_the_check_and_is_never_rewritten(self):
        case = self.write('core/front/cases/case.hirsel', 'fn f(){1}')
        before = case.read_bytes()
        self.assertEqual(fmt.main([]), 0)
        self.assertEqual(self.run_ci('--cases'), 1)
        self.assertEqual(case.read_bytes(), before, 'case diagnostics must not move')

    def test_changed_canonical_case_does_not_check_unchanged_noncanonical_neighbor(self):
        legacy = self.write('core/front/cases/legacy.hirsel', 'fn old(){1}')
        self.git('add', str(legacy))
        self.git('commit', '-qm', 'unchanged canonical debt')
        self.git('update-ref', 'refs/remotes/origin/main', 'HEAD')
        self.write('core/front/cases/case.hirsel', 'fn g() -> u64 {\n    1\n}\n')
        self.assertEqual(self.run_ci('--cases'), 0)
        self.assertEqual(self.formatter_invocations(), [['--check', 'core/front/cases/case.hirsel']])
        self.assertEqual(legacy.read_text(), 'fn old(){1}')
        status, output = self.run_ci_result('--full-tree', '--cases')
        self.assertEqual(status, 1, output)
        self.assertIn('core/front/cases/legacy.hirsel', output)
        self.assertEqual(legacy.read_text(), 'fn old(){1}')

    def test_selection_includes_branch_index_worktree_and_untracked_cases_only(self):
        self.write('core/front/cases/branch.hirsel', 'fn f(){1}')
        self.git('add', 'core/front/cases/branch.hirsel')
        self.git('commit', '-qm', 'branch case')
        self.write('src/lib.rs', '// later unrelated commit\n')
        self.git('add', 'src/lib.rs')
        self.git('commit', '-qm', 'later unrelated commit')
        self.write('core/front/cases/case.hirsel', 'fn f(){2}')
        self.write('core/front/cases/staged.hirsel', 'fn f(){3}')
        self.git('add', 'core/front/cases/staged.hirsel')
        self.write('core/front/cases/untracked.hirsel', 'fn f(){4}')
        (self.root / 'core/front/cases/deleted.hirsel').unlink()
        for file in ['core/front/cases/reports/old.hirsel', 'stdlib/std@1/string.hir',
                     'native-tests/library/format-fixture.hirsel']:
            self.write(file, 'fn old(){1}')
        self.assertEqual(list(ci_gates.case_modes(Changes(self.root).paths)), [
            'core/front/cases/branch.hirsel', 'core/front/cases/case.hirsel',
            'core/front/cases/staged.hirsel', 'core/front/cases/untracked.hirsel'])

    def test_no_changed_cases_do_not_build_a_formatter(self):
        self.assertEqual(self.run_ci('--cases'), 0)
        self.assertEqual(self.formatter_invocations(), [])

    def test_stale_std_index_fails_without_changing_it(self):
        index = self.write('core/std/API-INDEX.md', 'stale')
        self.assertEqual(self.run_ci('--changed'), 1)
        self.assertEqual(index.read_text(), 'stale')

    def test_compiler_metadata_isolates_xdg_config_home_and_preserves_cache_env(self):
        broken_config = self.root / 'broken-xdg-config'
        (broken_config / 'hirsel').mkdir(parents=True)
        (broken_config / 'hirsel' / 'config.hcfg').write_text('user_v1.Config(routes: [], contexts: [])\n')
        observed = self.root / 'compiler-env.jsonl'
        probe_script = f'''import json, os, sys
from pathlib import Path

xdg_config = os.environ.get('XDG_CONFIG_HOME')
assert xdg_config, 'XDG_CONFIG_HOME must be set'
config_dir = Path(xdg_config)
assert config_dir.is_dir(), f'missing XDG_CONFIG_HOME dir: {{xdg_config}}'
if (config_dir / 'hirsel' / 'config.hcfg').exists():
    sys.stderr.write('unknown field `contexts` in config.hcfg\\n')
    sys.exit(2)
with open({str(observed)!r}, 'a') as log:
    log.write(json.dumps({{
        'script': Path(__file__).name,
        'xdg_config': xdg_config,
        'xdg_cache': os.environ.get('XDG_CACHE_HOME'),
        'hirsel_cache': os.environ.get('HIRSEL_CACHE_DIR'),
    }}) + '\\n')
'''
        self.write('core/tools/std_api_index.py', probe_script)
        self.write('core/tools/check_std_api_recipes.py', probe_script)
        self.write('core/tools/settings_reference.py', f'''import sys

def operator_inputs():
    return ['docs/operator-settings.md']

if __name__ == '__main__':
{chr(10).join("    " + line for line in probe_script.splitlines())}
''')
        cache_home = str(self.root / 'persistent-xdg-cache')
        cache_dir = str(self.root / 'persistent-hirsel-cache')
        env = {
            'XDG_CONFIG_HOME': str(broken_config),
            'XDG_CACHE_HOME': cache_home,
            'HIRSEL_CACHE_DIR': cache_dir,
        }
        with patch.dict(os.environ, env):
            self.assertEqual(ci_gates.check_compiler_metadata(), 0)
            self.assertEqual(ci_gates.check_settings_reference(launch=True, operator=False), 0)
        records = [json.loads(line) for line in observed.read_text().splitlines()]
        self.assertEqual([r['script'] for r in records],
                         ['std_api_index.py', 'check_std_api_recipes.py', 'settings_reference.py'])
        for record in records:
            self.assertNotEqual(record['xdg_config'], str(broken_config))
            self.assertFalse(Path(record['xdg_config']).exists(), 'temporary XDG_CONFIG_HOME must be cleaned up')
            self.assertEqual(record['xdg_cache'], cache_home)
            self.assertEqual(record['hirsel_cache'], cache_dir)

    def test_refusal_fixtures_are_preserved_even_when_their_syntax_parses(self):
        for text in ['// expect: refuse LANG-5 at 2:7\nfn f(\n',
                     '// expect: refuse LANG-15 at 2:16\nfn f(){continue}\n',
                     '// expect: gap OWN-1 at 2:7\nfn f(){}\n']:
            with self.subTest(text=text):
                path = self.write('core/front/cases/case.hirsel', text)
                self.assertEqual(self.run_ci('--cases'), 0)
                self.assertEqual(path.read_text(), text)

    def test_unmarked_syntax_error_is_refused_without_modification(self):
        path = self.write('core/std/broken.hirsel', 'fn broken(')
        self.assertEqual(self.run_ci('--cases'), 1)
        self.assertEqual(path.read_text(), 'fn broken(')

    def test_modified_program_source_is_reported(self):
        path = 'core/programs/store/cache.hirsel'
        self.write(path, 'fn f(){1}')
        status, output = self.run_ci_result('--cases')
        self.assertEqual(status, 1)
        self.assertIn(path, output)
        self.assertTrue(any('--signatures' not in args for args in self.formatter_invocations_with(path)))

    def test_modified_program_refusal_fixture_is_skipped(self):
        path = 'core/programs/store/refusal.hirsel'
        self.write(path, '// expect: refuse LANG-5 at 2:7\nfn f(\n')
        status, _output = self.run_ci_result('--cases')
        self.assertEqual(status, 0)
        self.assertEqual(self.formatter_invocations_with(path), [])

    def test_foreign_source_reaches_the_restrictive_foreign_parser(self):
        path = 'core/programs/ffi_laws/native.hirsel'
        manifest = self.write('core/programs/ffi_laws/hirsel.hcfg', '''pkg_v1.Package(
    name: "hirsel.ai/ffi_laws",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("native.hirsel", "native")],
    dependencies: [],
    foreign: Some([("native", Native(symbols: "hfl_", archives: []))]),
)
''')
        projection = {'version': 1, 'root': 'pkg_v1.Package', 'value': {
            'sources': [('native.hirsel', 'native')],
            'foreign': {'case': 'Some', 'fields': [[('native', {})]]},
        }}
        key = ci_gates.hcfg.projection_key('--auto', manifest.read_bytes())
        self.write(ci_gates.hcfg.PROJECTIONS, json.dumps({
            key: {'status': 0, 'stdout': json.dumps(projection), 'stderr': ''},
        }))
        self.write(path, 'pub fn f(x: u64) -> u64\n')
        status, output = self.run_ci_result('--cases')
        self.assertEqual(status, 0, output)
        self.assertEqual(self.formatter_invocations_with(path), [['--check', '--foreign', path]])

        if 'HIRSEL_TEST_CASE_FORMATTER' in os.environ:
            # This is canonical and legal in Signatures, but Foreign forbids function bodies.
            self.write(path, 'pub fn f(x: u64) -> u64 {\n    x\n}\n')
            self.assertEqual(self.run_ci('--cases'), 1)

    def test_all_modes_are_dispatched_from_their_actual_file_roles(self):
        cases = {
            'core/core/int.hirsel': ('signatures', 'pub fn f(x: u64) -> u64\n'),
            'core/core/tests/int.hirsel': ('source', 'fn f() {}\n'),
            'core/std/int.hirsel': ('source', 'fn f() {}\n'),
            'core/programs/m1/files/main.hirsel': ('source', 'fn f() {}\n'),
            'core/langarena/sort.hirsel': ('source', 'fn f() {}\n'),
            'deploy/example.hcfg': ('data', 'settings.Config(\n    enabled: true,\n)\n'),
        }
        for path, (_, source) in cases.items():
            self.write(path, source)
        self.assertEqual(ci_gates.case_modes(Changes(self.root).paths), {path: mode for path, (mode, _) in cases.items()})
        status, output = self.run_ci_result('--cases')
        self.assertEqual(status, 0, output)
        expected = [
            ['--check', '--signatures', 'core/core/int.hirsel'],
            ['--check', *sorted(path for path, (mode, _) in cases.items() if mode == 'source')],
            ['--check', '--data', 'deploy/example.hcfg'],
        ]
        self.assertEqual(self.formatter_invocations(), expected)


class NoticeRecords(Fixture):
    """The default check owns the notice records: a stale `NOTICES.md`, or a record a shipped-file
    change left behind, fails it without the packaging gate's whole-toolchain build."""

    def setUp(self):
        super().setUp()
        for module, result in ((lint.check_doc_refs, ()), (lint.doc_gate, ()), (lint.check_spec_narration, True)):
            substitute = patch.object(module, 'check', return_value=result)
            substitute.start()
            self.addCleanup(substitute.stop)

    STALE = ('# Distribution notices\n\n| `hirsel` | the compiler |\n'
             '| `libexec/hirsel/store_open` | the sealed store restore and repair helper |\n')

    def test_a_stale_record_fails_the_default_check(self):
        self.write('NOTICES.md', self.STALE)
        status, output = self.run_result(lint.main)
        self.assertEqual(status, 1, output)
        self.assertIn('notices: NOTICES.md is stale', output)

    def test_a_changed_inventory_requires_every_host_record(self):
        self.write('tools/toolchain-dist/inventory.txt', self.STALE)
        status, output = self.run_result(lint.main)
        self.assertEqual(status, 1, output)
        self.assertIn('notices: NOTICES.md, NOTICES-aarch64.md is stale', output)

    def test_a_fresh_record_passes(self):
        self.write('tools/toolchain-dist/inventory.txt', (self.root / 'NOTICES.md').read_text() + '\n')
        for path in ('NOTICES.md', 'NOTICES-aarch64.md'):
            self.write(path, (self.root / 'tools/toolchain-dist/inventory.txt').read_text())
        status, output = self.run_result(lint.main)
        self.assertEqual(status, 0, output)
        self.assertIn('lint: notices: pass', output)


class GateSelection(Fixture):
    def setUp(self):
        super().setUp()
        self.source_calls = []
        checks = (
            lint.check_boundaries, lint.check_bug_classes, lint.check_env_vars,
            lint.check_pool_budgets, lint.check_repo_hygiene, lint.check_spec_narration,
            lint.check_target, lint.check_test_runners, lint.check_unreachable_rationale,
            lint.check_workflows,
        )
        patches = ExitStack()
        self.addCleanup(patches.close)
        for module in checks:
            patches.enter_context(patch.object(module, 'check', self.record(module.__name__, True)))
        patches.enter_context(patch.object(lint.check_file_lengths, 'check_changed', self.record('lengths', True)))
        for module in (lint.check_doc_refs, lint.doc_gate):
            patches.enter_context(patch.object(module, 'check', self.record(module.__name__, ())))

    def record(self, name, result):
        def check(*args, **kwargs):
            self.source_calls.append(name)
            return result
        return check

    def test_fmt_and_lint_use_no_buck_in_any_mode(self):
        self.write('crates/example/src/lib.rs', 'fn new() {}\n')
        run = subprocess.run
        with patch('subprocess.run', wraps=run) as commands:
            for args in ([], ['--check'], ['--sync'], ['--full-tree'], ['--check', '--full-tree']):
                self.assertEqual(fmt.main(args), 0)
            for args in ([], ['--full-tree']):
                self.assertEqual(lint.main(args), 0)
        self.assertFalse(any(Path(call.args[0][0]).name == 'buck2' for call in commands.call_args_list))
        self.assertEqual(self.log_rows(self.buck_log), [])

    def test_rust_workflow_and_notices_use_independent_paths(self):
        path = self.write('crates/example/src/lib.rs', 'fn new() {}\n')
        status, output = self.run_result(lint.main)
        self.assertEqual(status, 0, output)
        self.assertIn('check_target', self.source_calls)
        self.assertNotIn('check_workflows', self.source_calls)
        self.assertNotIn('lint: notices', output)
        self.assertNotIn('check_test_runners', self.source_calls)

        self.git('checkout', '--', str(path))
        self.source_calls.clear()
        self.write('.github/workflows/test.yml', 'name: test\n')
        status, output = self.run_result(lint.main)
        self.assertEqual(status, 0, output)
        self.assertIn('check_workflows', self.source_calls)
        self.assertNotIn('check_target', self.source_calls)
        self.assertNotIn('lint: notices', output)

    def test_sync_runs_only_for_a_build_input_or_explicit_sync(self):
        script = self.root / 'tools/buck2/sync.py'
        path = self.write('docs/design.md', 'Design notes\n')
        run = subprocess.run
        with patch('subprocess.run', wraps=run) as commands:
            self.assertEqual(fmt.main(['--check']), 0)
            self.assertFalse(any(str(script) in call.args[0] for call in commands.call_args_list))
            path.unlink()
            self.write('crates/example/Cargo.toml', '[package]\nname = "example"\nedition = "2024"\n')
            self.assertEqual(fmt.main(['--check']), 0)
        self.assertIn([sys.executable, str(script), '--if-stale'], [call.args[0] for call in commands.call_args_list])

    def test_editor_checks_only_changed_corpus_paths(self):
        for file in ('core/front/cases/new.hirsel', 'docs/spec/syntax.md', 'docs/COOKBOOK.md',
                     'docs/place-store.md', 'core/std/api/config.md', 'deploy/example.hcfg',
                     'editors/tree-sitter-hirsel/grammar.js', 'docs/gated-documents.txt'):
            previous = (self.root / file).read_text() if (self.root / file).exists() else None
            path = self.write(file, (previous or '') + 'changed\n')
            with self.subTest(path=file), patch.object(lint, 'script', return_value=False) as script:
                self.assertEqual(lint.main([]), 1)
                full = file.startswith('editors/') or file == 'docs/gated-documents.txt'
                args = [] if full else ['--paths', './' + file]
                script.assert_called_once_with('editors/tree-sitter-hirsel/check-local', '--check-only', *args)
            if previous is None:
                path.unlink()
            else:
                self.write(file, previous)

        exempt = self.write('third-party/NOTICES.md', 'exempt change\n')
        with patch.object(lint, 'script', return_value=False) as script:
            self.assertEqual(lint.main([]), 0)
            script.assert_not_called()
        exempt.unlink()

    def test_ci_reach_queries_only_when_the_test_universe_changes(self):
        use_query = lambda root: subprocess.run([str(ci_gates.BUCK2), 'uquery', 'tests(root//:)'], cwd=root).returncode == 0
        paths = ('docs/design.md', '.github/workflows/test.yml', 'tools/ci/reach.toml',
                 'crates/example/Cargo.toml', 'crates/example/src/new.rs')
        with patch.object(ci_gates, 'check_ci_reach', side_effect=use_query):
            for file in paths:
                path = self.root / file
                previous = path.read_text() if path.exists() else None
                with self.subTest(path=file):
                    self.write(file, (previous or '') + '# changed\n')
                    self.buck_log.unlink(missing_ok=True)
                    self.assertEqual(self.run_ci('--changed'), 0)
                    self.assertEqual(self.log_rows(self.buck_log),
                                     [] if file == 'docs/design.md' else [['uquery', 'tests(root//:)']])
                if previous is None:
                    path.unlink()
                else:
                    self.write(file, previous)

    def test_full_ci_runs_every_gate_and_builds_the_compiler_once(self):
        self.write('docs/operator-settings.md', 'Settings\n')
        with patch.object(ci_gates, 'check_ci_reach', return_value=True) as reach:
            status, output = self.run_ci_result('--full-tree')
        self.assertEqual(status, 0, output)
        reach.assert_called_once_with(self.root)
        self.assertEqual(self.log_rows(self.buck_log), [
            ['build', '--keep-going', '--materializations', 'none', 'root//:apple-check'],
            ['test', ci_gates.DARWIN_IMPORT_LAW],
            ['test', '-j4', ci_gates.OPENAT2_SUITE],
            ['build', '--target-platforms', '//tools/buck2:release', '--materializations', 'none',
             'root//:native-host-release-archives'],
            ['build', '--show-json-output', ci_gates.COMPILER],
            ['build', '--show-json-output', ci_gates.RUNTIME_PIC],
            ['build', '--show-json-output', ci_gates.SYNTAX],
        ])

    def test_explicit_heavy_gate_propagates_buck_failure(self):
        with patch.dict(os.environ, {'FIXTURE_DARWIN_STATUS': '7'}):
            self.assertEqual(self.run_ci('--heavy'), 7)
        self.assertEqual(self.log_rows(self.buck_log)[-1], ['test', ci_gates.DARWIN_IMPORT_LAW])


class CorpusInventory(Fixture):
    def test_inventory_reads_one_exact_git_tree_and_its_original_blobs(self):
        import fmt_corpus

        unusual = 'core/front/cases/space and newline\nname.hirsel'
        source = self.write(unusual, '')
        original = b'fn f() {}\r\n'
        source.write_bytes(original)
        self.write('config.hcfg', 'demo.Config()\n')
        (self.root / 'link.hirsel').symlink_to(source)
        self.git('add', '.')
        self.git('commit', '-qm', 'inventory fixture')
        candidate = self.git('rev-parse', 'HEAD').strip()
        source.write_text('worktree bytes')
        self.write('untracked.hirsel', 'untracked bytes')

        with patch.object(fmt_corpus, 'ci_gates', ci_gates):
            sha, paths = fmt_corpus.tracked_corpus(candidate)
            self.assertEqual(sha, candidate)
            self.assertEqual(set(paths), {
                'config.hcfg', 'core/front/cases/case.hirsel', 'core/front/cases/deleted.hirsel',
                'core/front/cases/legacy.hirsel', unusual,
            })
            self.assertEqual(fmt_corpus.committed_bytes(paths)[unusual], original)


if __name__ == '__main__':
    unittest.main()
