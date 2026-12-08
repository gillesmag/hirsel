#!/usr/bin/env python3
"""Changed corpus cases share the formatter gate without sweeping old debt. The local check leaves
heavy Buck stages to `--heavy`/`--full-tree`, where each check that builds the compiler or runs
the driver runs whenever the change touches what it reads; write mode only formats."""
import contextlib
import importlib.util
import io
import json
import os
import re
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
from types import SimpleNamespace
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location('buck2_fmt', ROOT / 'tools/buck2/fmt.py')
fmt = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(fmt)

# The tree checks fmt imports from tools/ read the real checkout's sources and baselines, which a
# fixture tree lacks; each passes here. Derived from fmt's imports, so a new check is covered.
SOURCE_CHECKS = {name: lambda *args, **kwargs: True for name, value in vars(fmt).items()
                 if name.startswith('check_') and callable(value) and value.__module__ != fmt.__name__}

# What the fixture's Buck claims each gated target reads. The law below asks that a change to any
# of them, or to the build graph or a file the check script reads, runs that target's check.
BUCK_INPUTS = {
    'root//:core-driver-static-pie-openat2': ['crates/hirsel-core-rt/src/runtime.rs', 'core/programs/store/cache.hirsel',
                                              'crates/hirsel-config-schema/src/launch.rs'],
    'root//:hirsel-cli-bin-hirsel': ['crates/hirsel-core-rt/src/runtime.rs', 'crates/hirsel-cli/src/args.rs',
                                     'crates/hirsel-config-schema/src/launch.rs'],
    'root//:hirsel-config-schema': ['crates/hirsel-config-schema/src/launch.rs'],
    'root//:hirsel-core-rt-archives-darwin-import-law': [
        'crates/hirsel-core-rt/src/lib.rs', 'crates/hirsel-rt-host/src/lib.rs',
        'crates/hirsel-core-layout/src/show/abort.c', 'tools/buck2/runtime_parts.py',
        'tools/native-toolchain/darwin/libSystem.symbols',
        'tools/buck2/native-toolchain/darwin_import_law.py',
    ],
}
GATED = ('static-PIE openat2 suite', 'launch settings reference', 'API signatures')
# The stages that build or test Buck targets, which the local `--check` never runs on a Rust edit.
HEAVY = ('apple check', 'darwin import law', 'openat2 suite', 'release archives', 'settings reference',
         'compiler metadata')


class Fixture(unittest.TestCase):
    """A checkout whose Buck, compiler, formatters and check scripts are fakes that print their
    names and exit with the status their FIXTURE_* variable names."""

    receipts = False

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.git('init', '-q', '-b', 'main')
        self.git('config', 'user.name', 'test')
        self.git('config', 'user.email', 'test@example.invalid')
        self.write('.gitignore', '.buck2/\n')
        self.write('src/lib.rs', '')
        self.write('Cargo.toml', '[workspace.package]\nedition = "2024"\n')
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
        self.formatter_log = self.root / 'formatter-invocations.jsonl'
        wrapper = self.write('.buck2/bin/case-formatter', f'''#!/usr/bin/env python3
import json, os, sys
with open({str(self.formatter_log)!r}, 'a') as log:
 log.write(json.dumps(sys.argv[1:]) + '\\n')
os.execv({formatter!r}, [{formatter!r}, *sys.argv[1:]])
''')
        wrapper.chmod(0o755)
        compiler = self.write('.buck2/bin/hirsel', '#!/bin/sh\nexit 0\n')
        compiler.chmod(0o755)
        buck = self.write('.buck2/bin/buck2', '''#!/usr/bin/env python3
import json, os, sys
if sys.argv[1:4] == ['uquery', '--json', 'inputs(deps(%s))']:
 print(json.dumps({target: INPUTS.get(target, []) for target in sys.argv[4:]}))
elif sys.argv[1] == 'uquery':
 print(json.dumps({'root//:test': {'crate_root': 'src/lib.rs', 'edition': '2024'}}))
elif sys.argv[1:] == ['test', 'root//:hirsel-core-rt-archives-darwin-import-law']:
 print('Darwin archive import law')
 sys.exit(int(os.environ.get('FIXTURE_IMPORT_STATUS', '0')))
elif sys.argv[1] == 'build' and sys.argv[-1] == 'root//:native-host-release-archives':
 print('release archives build')
else:
 assert sys.argv[1:] == ['test', '-j4', 'root//:core-driver-static-pie-openat2'] or sys.argv[1] == 'build', sys.argv
 if sys.argv[1] == 'test':
  print('static-PIE openat2 suite', flush=True)
  if pause := os.environ.get('FIXTURE_OPENAT2_PAUSE'):
   import time
   time.sleep(float(pause))
   open(os.environ['FIXTURE_OPENAT2_FINISHED'], 'w').close()
  sys.exit(int(os.environ.get('FIXTURE_OPENAT2_STATUS', '0')))
 target = sys.argv[-1]
 executables = {'root//:hirsel-core-syntax-bin-hirsel-core-syntax': FORMATTER,
                'root//:hirsel-cli-bin-hirsel': COMPILER}
 print(json.dumps({target: executables[target]}))
'''.replace('INPUTS', repr(BUCK_INPUTS)).replace('FORMATTER', repr(str(wrapper))).replace('COMPILER', repr(str(compiler))))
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
        self.write('tools/check_doc_refs.py', '')
        self.write('tools/skill_primer.py', '')
        self.write('tools/doc_gate.py', '')
        self.write('core/tools/settings_reference.py', '''import os, sys

def operator_inputs():
    return ['docs/operator-settings.md']

if __name__ == '__main__':
    assert '--check' in sys.argv and 'operator' not in sys.argv
    if 'launch' in sys.argv:
        print('launch settings reference')
        sys.exit(int(os.environ.get('FIXTURE_LAUNCH_STATUS', '0')))
''')
        self.write('editors/tree-sitter-hirsel/check-local', '''import os, sys
if status := os.environ.get('FIXTURE_PARSER_STATUS'):
    print('parser corpus')
    sys.exit(int(status))
''')
        self.write('core/std/API-INDEX.md', 'current')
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
        rustfmt = self.write('.buck2/bin/rustfmt', '#!/bin/sh\nexit 0\n')
        buck.chmod(0o755)
        rustfmt.chmod(0o755)
        self.git('add', '.')
        self.git('commit', '-qm', 'base')
        self.base = self.git('rev-parse', 'HEAD').strip()
        self.git('update-ref', 'refs/remotes/origin/main', self.base)
        self.preflights = dict(SOURCE_CHECKS,
                               apple_check=SimpleNamespace(rust_changed=lambda: True, command=lambda: ['true']))
        actives = [patch.multiple(fmt, **self.preflights),
                   patch.multiple(fmt, ROOT=self.root, BUCK2=buck, RUSTFMT=rustfmt)]
        if not self.receipts:
            # These cases vary a fake check's status, which no receipt keys on, between runs of one tree.
            actives.append(patch.object(fmt.Receipts, 'passed', return_value=False))
        for active in actives:
            active.start()
            self.addCleanup(active.stop)

    def git(self, *args):
        return subprocess.check_output(['git', *args], cwd=self.root, text=True)

    def write(self, path, text):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)
        return file

    def run_fmt_result(self, *args):
        output = io.StringIO()
        read, write = os.pipe()
        duplicate = os.dup(1)
        try:
            os.dup2(write, 1)
            with patch.object(sys, 'argv', ['fmt.py', *args]), contextlib.redirect_stdout(output):
                status = fmt.main()
        finally:
            os.dup2(duplicate, 1)
            os.close(duplicate)
            os.close(write)
        chunks = []
        while chunk := os.read(read, 65536):
            chunks.append(chunk)
        os.close(read)
        return status, output.getvalue() + b''.join(chunks).decode(errors='replace')

    def run_fmt(self, *args):
        return self.run_fmt_result(*args)[0]

    @staticmethod
    def ran(output):
        """The stages a run started, by the verdict line each prints."""
        return {match[1] for match in re.finditer(r'^fmt: (.+?): (?:pass|fail) in ', output, re.MULTILINE)}

    def formatter_invocations(self):
        if not self.formatter_log.exists():
            return []
        return [json.loads(line) for line in self.formatter_log.read_text().splitlines()]

    def formatter_invocations_with(self, path):
        return [args for args in self.formatter_invocations() if path in args]


class ChangedCases(Fixture):
    def test_documentation_runs_doc_checks_without_compiler_or_driver_checks(self):
        self.write('tools/check_doc_refs.py', 'print("doc references")\n')
        self.git('add', '.')
        self.git('commit', '-qm', 'checks')
        self.git('update-ref', 'refs/remotes/origin/main', 'HEAD')
        self.write('docs/INSTALL.md', 'Updated installation instructions\n')
        self.write('tools/buck2/toolchains/README.md', 'Updated toolchain documentation\n')
        self.git('add', '.')
        with patch.dict(os.environ, {'FIXTURE_PARSER_STATUS': '7'}):
            status, output = self.run_fmt_result('--check')
        self.assertEqual(status, 0)
        self.assertIn('doc references', output)
        for check in GATED + ('Darwin archive import law', 'parser corpus'):
            self.assertNotIn(check, output)

    def test_editor_and_corpus_changes_propagate_parser_failure(self):
        for path in ('editors/tree-sitter-hirsel/grammar.js', 'core/front/cases/new.hirsel',
                     'docs/spec/syntax.md', 'docs/PRIMER.md', 'core/programs/new/hirsel.hcfg'):
            with self.subTest(path=path):
                changed = self.write(path, 'changed\n')
                try:
                    with patch.dict(os.environ, {'FIXTURE_PARSER_STATUS': '7'}):
                        status, output = self.run_fmt_result('--check')
                    self.assertEqual(status, 7, output)
                    self.assertIn('parser corpus', output)
                finally:
                    changed.unlink()
        (self.root / 'core/front/cases/deleted.hirsel').unlink()
        with patch.dict(os.environ, {'FIXTURE_PARSER_STATUS': '7'}):
            self.assertEqual(self.run_fmt('--check'), 7)

    def test_full_run_runs_every_gated_check(self):
        with patch.dict(os.environ, {'FIXTURE_PARSER_STATUS': '0'}):
            status, output = self.run_fmt_result('--check', '--full-tree')
        self.assertEqual(status, 0, output)
        self.assertEqual(self.formatter_invocations(), [[
            '--check', 'core/front/cases/case.hirsel', 'core/front/cases/deleted.hirsel',
            'core/front/cases/legacy.hirsel',
        ]])
        for check in GATED + ('Darwin archive import law', 'parser corpus'):
            self.assertIn(check, output)

    def test_change_to_what_a_gated_check_reads_runs_it_and_its_red_fails(self):
        # The bug: a gate narrower than what its check reads lets that check's violation land.
        # `--heavy` follows every Buck input; the local check follows only direct edits to the
        # settings and std metadata sources and never runs the openat2 suite.
        reds = {'static-PIE openat2 suite': 'FIXTURE_OPENAT2_STATUS',
                'launch settings reference': 'FIXTURE_LAUNCH_STATUS', 'API signatures': 'FIXTURE_RECIPES_STATUS'}
        launch, api = {'launch settings reference'}, {'API signatures'}
        cases = [  # path, gated under --heavy, gated by the local --check
            ('crates/hirsel-core-rt/src/runtime.rs', {'static-PIE openat2 suite', 'API signatures'}, set()),
            ('core/programs/store/cache.hirsel', {'static-PIE openat2 suite'}, set()),
            ('crates/hirsel-cli/src/args.rs', api, set()),
            ('crates/hirsel-config-schema/src/launch.rs', set(GATED), set()),
            ('crates/hirsel-cli/src/request/dispatch.rs', launch, launch),
            ('docs/launch-settings.md', launch, launch),
            ('core/std/api/file.md', api, api),
            ('core/core/int.hirsel', api, api),
            ('crates/hirsel-core-rt/BUCK', set(GATED), set()),
            ('tools/buck2/pins.json', set(GATED), set()),
            ('crates/hirsel-core-rt/rules.bzl', set(GATED), set()),
        ]
        for path, heavy, local in cases:
            for args, gated in ((('--check', '--heavy'), heavy), (('--check',), local)):
                for check in GATED:
                    with self.subTest(path=path, args=args, check=check):
                        environment = dict.fromkeys(reds.values(), '0')
                        environment[reds[check]] = '7'
                        self.write(path, {'core/core/int.hirsel': 'pub fn f(x: u64) -> u64\n',
                                          'core/programs/store/cache.hirsel': 'fn f() {}\n'}.get(path, 'changed\n'))
                        try:
                            with patch.dict(os.environ, environment):
                                status, output = self.run_fmt_result(*args)
                        finally:
                            self.git('reset', '-q', '--hard')
                            self.git('clean', '-qfd')
                        self.assertEqual((status != 0, check in output), (check in gated, check in gated), output)

    def test_local_check_leaves_heavy_stages_to_heavy_and_full_tree(self):
        # The bug: a Rust edit made the local pre-land check build Apple, Darwin, openat2, release
        # and compiler targets, minutes past its budget, for checks hosted CI already runs.
        for path in ('crates/hirsel-config-schema/src/launch.rs', 'crates/hirsel-core-rt/src/lib.rs',
                     'crates/hirsel-pack/src/lib.rs'):
            self.write(path, 'fn changed() {}\n')
        status, output = self.run_fmt_result('--check')
        self.assertEqual(status, 0, output)
        self.assertIn('rustfmt', self.ran(output))
        self.assertEqual(self.ran(output) & set(HEAVY), set(), output)
        for args in (('--check', '--heavy'), ('--check', '--full-tree')):
            with self.subTest(args=args):
                status, output = self.run_fmt_result(*args)
                self.assertEqual(status, 0, output)
                self.assertLessEqual(set(HEAVY), self.ran(output), output)
                for check in (*GATED, 'Darwin archive import law', 'release archives build'):
                    self.assertIn(check, output)

    def test_write_mode_only_formats(self):
        self.write('crates/hirsel-config-schema/src/launch.rs', 'fn changed() {}\n')
        self.write('docs/launch-settings.md', 'changed\n')
        self.write('core/front/cases/case.hirsel', 'fn f(){1}')
        for args in ((), ('--full-tree',)):
            with self.subTest(args=args):
                status, output = self.run_fmt_result(*args)
                self.assertEqual(status, 0, output)
                self.assertEqual(self.ran(output), {'rustfmt', 'build inputs'}, output)
                self.assertEqual(self.formatter_invocations(), [])
        with self.assertRaises(SystemExit):
            with contextlib.redirect_stderr(io.StringIO()):
                self.run_fmt('--heavy')

    def test_archive_inputs_run_darwin_import_law_and_propagate_its_failure(self):
        paths = (*BUCK_INPUTS['root//:hirsel-core-rt-archives-darwin-import-law'],
                 'Cargo.lock', 'tools/buck2/runtime_archives.bzl', 'tools/buck2/distribution_gates.py',
                 'tools/native-toolchain/apple-targets.json', 'tools/toolchain-dist/product.hcfg',
                 'third-party/fixups/aws-lc-sys/fixups.toml')
        for path in paths:
            with self.subTest(path=path):
                changed = self.write(path, 'changed\n')
                try:
                    with patch.dict(os.environ, {'FIXTURE_IMPORT_STATUS': '9'}):
                        status, output = self.run_fmt_result('--check', '--heavy')
                    self.assertEqual(status, 9, output)
                    self.assertIn('Darwin archive import law', output)
                finally:
                    changed.unlink()

    def test_unrelated_sources_skip_darwin_import_law(self):
        for path in ('crates/hirsel-cli/src/args.rs', 'bench/store-transfer/costs.c',
                     'tools/buck2/native-toolchain/apple_sysroot.c', 'tools/native-toolchain/wasm32/verify.cpp'):
            with self.subTest(path=path):
                changed = self.write(path, 'changed\n')
                try:
                    with patch.dict(os.environ, {'FIXTURE_IMPORT_STATUS': '9'}):
                        status, output = self.run_fmt_result('--check', '--heavy')
                    self.assertEqual(status, 0, output)
                    self.assertNotIn('Darwin archive import law', output)
                    if path == 'crates/hirsel-cli/src/args.rs':
                        self.assertIn('API signatures', output)
                finally:
                    changed.unlink()

    def test_moving_a_file_out_of_the_runtime_src_glob_runs_darwin_import_law(self):
        path = 'crates/hirsel-core-rt/src/old/module.rs'
        self.write(path, 'fn f() {}\n')
        self.git('add', path)
        self.git('commit', '-qm', 'runtime module')
        self.git('update-ref', 'refs/remotes/origin/main', 'HEAD')
        self.git('mv', path, 'unrelated.rs')
        with patch.dict(os.environ, {'FIXTURE_IMPORT_STATUS': '9'}):
            status, output = self.run_fmt_result('--check', '--heavy')
        self.assertEqual(status, 9, output)
        self.assertIn('Darwin archive import law', output)

    def test_direct_darwin_import_law_runs_without_changed_paths(self):
        with patch.dict(os.environ, {'FIXTURE_IMPORT_STATUS': '9'}):
            status, output = self.run_fmt_result('--darwin-import-law')
        self.assertEqual((status, sorted(output.splitlines())), (9, ['Darwin archive import law', 'fmt: fail']))

    def test_noncanonical_changed_case_fails_the_check_and_is_never_rewritten(self):
        case = self.write('core/front/cases/case.hirsel', 'fn f(){1}')
        before = case.read_bytes()
        for args, expected in [([], 0), (['--check'], 1)]:
            with self.subTest(args=args):
                self.assertEqual(self.run_fmt(*args), expected)
                self.assertEqual(case.read_bytes(), before, 'case diagnostics must not move')

    def test_changed_canonical_case_does_not_check_unchanged_noncanonical_neighbor(self):
        legacy = self.write('core/front/cases/legacy.hirsel', 'fn old(){1}')
        self.git('add', str(legacy))
        self.git('commit', '-qm', 'unchanged canonical debt')
        self.git('update-ref', 'refs/remotes/origin/main', 'HEAD')
        self.write('core/front/cases/case.hirsel', 'fn g() -> u64 {\n    1\n}\n')
        self.assertEqual(self.run_fmt('--check'), 0)
        self.assertEqual(self.formatter_invocations(), [['--check', 'core/front/cases/case.hirsel']])
        self.assertEqual(legacy.read_text(), 'fn old(){1}')
        status, output = self.run_fmt_result('--check', '--full-tree')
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
        self.assertEqual(list(fmt.case_modes(True)), [
            'core/front/cases/branch.hirsel', 'core/front/cases/case.hirsel',
            'core/front/cases/staged.hirsel', 'core/front/cases/untracked.hirsel'])

    def test_no_changed_cases_do_not_build_a_formatter(self):
        self.assertEqual(self.run_fmt('--check'), 0)
        self.assertEqual(self.formatter_invocations(), [])

    def test_stale_std_index_fails_without_changing_it(self):
        index = self.write('core/std/API-INDEX.md', 'stale')
        self.assertEqual(self.run_fmt('--check'), 1)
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
            self.assertEqual(fmt.check_compiler_metadata(), 0)
            self.assertEqual(fmt.check_settings_reference(launch=True, operator=False), 0)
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
                self.assertEqual(self.run_fmt('--check'), 0)
                self.assertEqual(path.read_text(), text)

    def test_unmarked_syntax_error_is_refused_without_modification(self):
        path = self.write('core/std/broken.hirsel', 'fn broken(')
        self.assertEqual(self.run_fmt('--check'), 1)
        self.assertEqual(path.read_text(), 'fn broken(')

    def test_modified_program_source_is_reported(self):
        path = 'core/programs/store/cache.hirsel'
        self.write(path, 'fn f(){1}')
        status, output = self.run_fmt_result('--check')
        self.assertEqual(status, 1)
        self.assertIn(path, output)
        self.assertTrue(any('--signatures' not in args for args in self.formatter_invocations_with(path)))

    def test_modified_program_refusal_fixture_is_skipped(self):
        path = 'core/programs/store/refusal.hirsel'
        self.write(path, '// expect: refuse LANG-5 at 2:7\nfn f(\n')
        status, _output = self.run_fmt_result('--check')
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
        key = fmt.hcfg.projection_key('--auto', manifest.read_bytes())
        self.write(fmt.hcfg.PROJECTIONS, json.dumps({
            key: {'status': 0, 'stdout': json.dumps(projection), 'stderr': ''},
        }))
        self.write(path, 'pub fn f(x: u64) -> u64\n')
        status, output = self.run_fmt_result('--check')
        self.assertEqual(status, 0, output)
        self.assertEqual(self.formatter_invocations_with(path), [['--check', '--foreign', path]])

        if 'HIRSEL_TEST_CASE_FORMATTER' in os.environ:
            # This is canonical and legal in Signatures, but Foreign forbids function bodies.
            self.write(path, 'pub fn f(x: u64) -> u64 {\n    x\n}\n')
            self.assertEqual(self.run_fmt('--check'), 1)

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
        self.assertEqual(fmt.case_modes(True), {path: mode for path, (mode, _) in cases.items()})
        status, output = self.run_fmt_result('--check')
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

    STALE = ('# Distribution notices\n\n| `hirsel` | the compiler |\n'
             '| `libexec/hirsel/store_open` | the sealed store restore and repair helper |\n')

    def test_a_stale_record_fails_the_default_check(self):
        self.write('NOTICES.md', self.STALE)
        status, output = self.run_fmt_result('--check')
        self.assertEqual(status, 1, output)
        self.assertIn('notices: NOTICES.md is stale', output)

    def test_a_changed_inventory_requires_every_host_record(self):
        self.write('tools/toolchain-dist/inventory.txt', self.STALE)
        status, output = self.run_fmt_result('--check')
        self.assertEqual(status, 1, output)
        self.assertIn('notices: NOTICES.md, NOTICES-aarch64.md is stale', output)

    def test_a_fresh_record_passes(self):
        status, output = self.run_fmt_result('--check')
        self.assertEqual(status, 0, output)
        self.assertIn('notices: pass', output)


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

        with patch.object(fmt_corpus, 'fmt', fmt):
            sha, paths = fmt_corpus.tracked_corpus(candidate)
            self.assertEqual(sha, candidate)
            self.assertEqual(set(paths), {
                'config.hcfg', 'core/front/cases/case.hirsel', 'core/front/cases/deleted.hirsel',
                'core/front/cases/legacy.hirsel', unusual,
            })
            self.assertEqual(fmt_corpus.committed_bytes(paths)[unusual], original)


class StagesAndReceipts(Fixture):
    """A passing stage is not rerun for the exact inputs and tools it passed with; a failure or a
    stopped stage is never remembered; a budget stops the running stage and names what never ran."""

    receipts = True
    OPENAT2 = 'static-PIE openat2 suite'

    def test_a_pass_is_reused_only_for_the_same_inputs_and_tools(self):
        self.write('crates/hirsel-core-rt/src/runtime.rs', 'fn one() {}\n')
        status, output = self.run_fmt_result('--check', '--heavy')
        self.assertEqual(status, 0, output)
        self.assertIn(self.OPENAT2, output)
        # Preparing a second checkout changes the shared executable's link metadata.
        os.link(fmt.BUCK2, self.root / '.buck2/other-checkout-tool')
        status, output = self.run_fmt_result('--check', '--heavy')
        self.assertEqual(status, 0, output)
        self.assertNotIn(self.OPENAT2, output)
        self.assertIn('openat2 suite: passed before', output)
        for change in (lambda: self.write('crates/hirsel-core-rt/src/runtime.rs', 'fn two() {}\n'),
                       lambda: self.write('.buckconfig.local', '[hirsel]\nremote_properties = worker-2\n'),
                       lambda: self.write('BUCK', '# regenerated build file\n'),
                       lambda: fmt.BUCK2.chmod(0o754),
                       lambda: fmt.BUCK2.write_text(fmt.BUCK2.read_text() + '\n# changed executable\n')):
            change()
            status, output = self.run_fmt_result('--check', '--heavy')
            self.assertEqual(status, 0, output)
            self.assertIn(self.OPENAT2, output)

    def test_incomplete_if_a_tool_link_changes_during_the_stage(self):
        self.write('crates/hirsel-core-rt/src/runtime.rs', 'fn one() {}\n')
        tool = fmt.BUCK2.with_name('fixture-buck2')
        fmt.BUCK2.rename(tool)
        fmt.BUCK2.symlink_to(tool.name)
        call = fmt.call

        def change_link_after_test(command, *args, **kwargs):
            result = call(command, *args, **kwargs)
            if command[-1] == fmt.OPENAT2_SUITE and 'test' in command:
                fmt.BUCK2.unlink()
                fmt.BUCK2.symlink_to(tool)
            return result

        with patch.object(fmt, 'call', change_link_after_test):
            status, output = self.run_fmt_result('--check', '--heavy')
        self.assertEqual(status, fmt.INCOMPLETE, output)
        self.assertIn('openat2 suite: inputs changed during the check', output)

    def test_budget_stops_an_in_process_check(self):
        def stalled(_root):
            time.sleep(10)
            self.fail('the stage ran past its budget')

        with patch.object(fmt, 'check_file_lengths', stalled):
            status, output = self.run_fmt_result('--check', '--budget', '1')
        self.assertEqual(status, fmt.INCOMPLETE, output)
        self.assertIn('exhausted during file lengths', output)

    def test_source_checks_run_together_and_report_every_red_with_its_output(self):
        def red(name):
            def check(_root):
                print(f'{name} violation')
                return False
            return check

        with patch.object(fmt, 'check_boundaries', red('boundaries')), \
                patch.object(fmt, 'check_runners', red('runners')):
            status, output = self.run_fmt_result('--check')
        self.assertEqual(status, 1, output)
        lines = output.splitlines()
        for name in ('boundaries', 'runners'):
            verdict = next(at for at, line in enumerate(lines) if line.startswith(f'fmt: {name}: fail in '))
            self.assertEqual(lines[verdict - 1], f'{name} violation', output)
        self.assertIn('fmt: target: pass in ', output)
        self.assertNotIn('every stage passed', output)

    def test_a_failure_is_never_remembered(self):
        self.write('crates/hirsel-core-rt/src/runtime.rs', 'fn one() {}\n')
        with patch.dict(os.environ, {'FIXTURE_OPENAT2_STATUS': '7'}):
            self.assertEqual(self.run_fmt('--check', '--heavy'), 7)
        with patch.dict(os.environ, {'FIXTURE_OPENAT2_STATUS': '7'}):
            status, output = self.run_fmt_result('--check', '--heavy')
        self.assertEqual(status, 7, output)
        self.assertIn(self.OPENAT2, output)

    def test_the_budget_stops_the_running_stage_and_remembers_nothing(self):
        self.write('crates/hirsel-core-rt/src/runtime.rs', 'fn one() {}\n')
        finished = self.root / 'openat2-finished'
        environment = {'FIXTURE_OPENAT2_PAUSE': '30', 'FIXTURE_OPENAT2_FINISHED': str(finished)}
        began = time.monotonic()
        with patch.dict(os.environ, environment):
            status, output = self.run_fmt_result('--check', '--heavy', '--budget', '3')
        self.assertLess(time.monotonic() - began, 20)
        self.assertEqual(status, fmt.INCOMPLETE, output)
        self.assertRegex(output, r'exhausted during openat2 suite .*not run: release archives, settings reference')
        self.assertIn('fmt: incomplete', output.splitlines())
        time.sleep(1)
        self.assertFalse(finished.exists(), 'the stopped stage kept running')
        status, output = self.run_fmt_result('--check', '--heavy')
        self.assertEqual(status, 0, output)
        self.assertIn(self.OPENAT2, output)


if __name__ == '__main__':
    unittest.main()
