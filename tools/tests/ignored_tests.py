#!/usr/bin/env python3
"""Runner audit regressions with the same Buck and source inputs as the land gate."""
from pathlib import Path
from io import StringIO
import json
from collections import defaultdict
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_test_runners as runners


class IgnoredTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        subprocess.run(['git', 'init', '-q', str(self.root)], check=True)
        self.write('BUCK', 'hirsel_test(name="example", crate_root="crates/example/src/lib.rs")\n')
        self.write('crates/example/src/lib.rs', '')

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        return path

    def test_nested_includes_use_the_enclosing_module_path(self):
        self.write('crates/example/src/lib.rs', '''pub(crate) mod outer {
            mod inner;
        }
''')
        self.write('crates/example/src/outer/inner.rs', 'include!("entry.rs");\n')
        self.write('crates/example/src/outer/entry.rs', 'include!("laws/cases.rs");\n')
        self.write('crates/example/src/outer/laws/cases.rs', '''#[test]
#[ignore = "native"]
fn shared_name() {}
''')
        self.write('tools/buck2/defs.bzl', '''def hirsel_core_llvm_native_test(selection):
    _rust_test(args=selection)
def hirsel_test():
    pass
''')
        with (self.root / 'BUCK').open('a') as buck:
            buck.write('hirsel_core_llvm_native_test(binary="example", selection=["outer::other::shared_name", "--ignored", "--exact"])\n')
        self.assertEqual(runners.problems(self.root), [
            'crates/example/src/outer/laws/cases.rs::outer::inner::shared_name (ignored, no runner passes --ignored)',
        ])
        buck = self.root / 'BUCK'
        buck.write_text(buck.read_text().replace('outer::other', 'outer::inner'))
        self.assertEqual(runners.problems(self.root), [])

    def test_an_ignored_child_needs_a_caller_that_passes_the_flag(self):
        path = self.write('crates/example/src/lib.rs', '''mod laws {
    #[test]
    #[ignore = "needs a scope"]
    fn child() {
        const LAW: &str = "laws::child";
        Command::new(exe).args([LAW, "--ignored", "--exact"]);
    }
}
''')
        self.assertEqual(runners.problems(self.root), [
            'crates/example/src/lib.rs::laws::child (ignored, no runner passes --ignored)',
        ])
        with path.open('a') as source:
            source.write('fn parent() { Command::new(exe).args(["laws::child", "--ignored", "--exact"]); }\n')
        registrations = defaultdict(set)
        self.assertEqual(runners.problems(self.root, registrations), [])
        self.assertEqual(registrations, {(path, 'laws::child'): set()})

    def test_subpackage_script_registers_only_its_selected_ignored_case(self):
        path = self.write('crates/example/src/lib.rs', '''#[test]
#[ignore]
fn installed() {}
#[test]
#[ignore]
fn unrelated() {}
''')
        self.write('tools/dist/compute.py', '''import subprocess
subprocess.run([harness, '--exact', 'installed', '--ignored'], check=True)
''')
        with (self.root / 'BUCK').open('a') as buck:
            buck.write('hirsel_script_test(name="installed-compute", script="//tools/dist:compute.py", '
                       'files_env={"FIXTURE": "//:example-harness"})\n')
        registrations = defaultdict(set)
        self.assertEqual(runners.problems(self.root, registrations), [
            'crates/example/src/lib.rs::unrelated (ignored, no runner passes --ignored)',
        ])
        self.assertEqual(registrations, {(path, 'installed'): {'installed-compute'}})

    def test_ignored_macro_templates_name_invocations_instead_of_the_next_helper(self):
        text = '\n'.join([
            'macro_rules! controls { ($name:ident) => {',
            '#[test]', '#[ignore = "manual"]', 'fn $name() {}', '} }',
            'controls!(first);', 'controls!(second);', 'fn ordinary_helper() {}'])
        found = runners.ignored_declarations(runners.blank_rust(text))
        self.assertEqual([name for name, _ in found], ['first', 'second'])

    def test_execution_audit_joins_the_registered_target_body_and_clean_sha(self):
        self.write('crates/example/src/lib.rs', '#[test]\n#[ignore]\nfn selected_body() {}\n')
        self.write('tools/buck2/defs.bzl', 'def hirsel_core_llvm_native_test(selection):\n    _rust_test(args=selection)\n')
        with (self.root / 'BUCK').open('a') as buck:
            buck.write('hirsel_core_llvm_native_test(name="native", binary="example", '
                       'selection=["selected_body", "--ignored", "--exact"])\n')
        sha = 'a' * 40
        check_output = subprocess.check_output

        def fixture_git(command, **kwargs):
            if command == ['git', 'rev-parse', 'HEAD']:
                return sha
            if command == ['git', 'status', '--porcelain']:
                return ''
            return check_output(command, **kwargs)

        def run_log(name, revision, details, *, label='native', status=1, cached=False, dirty=False):
            def event(kind, key, payload):
                return dict(Event=dict(data={kind: dict(data={key: payload})}))
            rows = [
                event('Instant', 'VersionControlRevision', dict(git_revision=revision, has_local_changes=dirty)),
                event('SpanEnd', 'TestRun', dict(
                    suite=dict(target_label=dict(label=dict(package='root//', name=label))),
                    command_report=dict(status={'Success': {}}, details=dict(
                        command_kind=dict(command={'RemoteCommand': dict(cache_hit=cached)}),
                    )),
                )),
                event('Instant', 'TestResult', dict(name='root//:' + label, status=status, details=details)),
            ]
            return self.write('.git/' + name, '\n'.join(map(json.dumps, rows)))

        passing = 'test selected_body ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored;\n'
        failed = 'test selected_body ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored;\n'
        zero = 'running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored;\n'
        accepted = run_log('accepted.jsonl', sha, passing)
        red = run_log('red.jsonl', sha, failed, status=2)
        logs = [
            ([accepted], 0, 'verified registered ignored bodies'), ([red, accepted], 1, 'FAILED, ok'),
            ([run_log('wrong-sha.jsonl', 'e' * 40, passing)], 1, 'expected clean execution'),
            ([run_log('dirty.jsonl', sha, passing, dirty=True)], 1, 'expected clean execution'),
            ([run_log('empty.jsonl', sha, zero)], 1, 'no executed result'),
            ([run_log('false-pass.jsonl', sha, 'test selected_body ... ok\n' + zero)], 1, 'no executed result'),
            ([run_log('skipped.jsonl', sha, passing, status=3)], 1, 'skipped at'),
            ([run_log('omitted.jsonl', sha, passing, status=4)], 1, 'omitted at'),
            ([run_log('cached.jsonl', sha, passing, cached=True)], 1, 'no executed result'),
            ([run_log('wrong-owner.jsonl', sha, passing, label='other')], 1, 'no executed result'),
            ([run_log('refused.jsonl', sha, 'test selected_body ... refused\n' + zero)], 1, 'refused at'),
        ]
        for receipts, code, message in logs:
            with self.subTest(receipts=receipts):
                argv = ['checker', '--target', '//:native', '--case', 'selected_body']
                argv += [word for log in receipts for word in ('--execution', str(log))]
                with patch.object(runners, 'ROOT', self.root), patch.object(sys, 'argv', argv), \
                        patch.object(runners.subprocess, 'check_output', fixture_git), \
                        patch('sys.stdout', new_callable=StringIO) as stdout:
                    self.assertEqual(runners.main(), code)
                    self.assertIn(message, stdout.getvalue())


    def test_python_data_and_uncompiled_rust_files_do_not_count_as_runners(self):
        self.write('tools/stray.py', 'def test_stray(): pass\n')
        self.write('tools/runner.py', 'print("hello")\n')
        self.write('crates/example/src/stray.rs', '#[test]\nfn stray() {}\n')
        self.write('test_stray.hirsel', '@test\nfn stray() {}\n')
        with (self.root / 'BUCK').open('a') as buck:
            buck.write('hirsel_script_test(script="tools/runner.py", data=["tools/stray.py"])\n')
        self.assertEqual(runners.problems(self.root), [
            'crates/example/src/stray.rs (#[test] file no harness compiles)',
            'test_stray.hirsel (@test outside [tests.sources])',
            'tools/stray.py (Python tests without a runner)',
        ])

    def test_a_requirement_case_must_name_a_test_body(self):
        # 934f8518: a case moved to another module kept its old path, so its --exact
        # target ran no body in tier N while fmt stayed green.
        self.write('crates/example/src/lib.rs', 'mod laws {\n    mod refunds {\n        #[test]\n        fn moved() {}\n    }\n}\n')
        requirements = self.write('tools/buck2/test_requirements.bzl',
                                  'OPENAT2_TEST_CASES = {"example": ["laws::kinds::moved"]}\n')
        self.assertEqual(runners.problems(self.root), [
            "tools/buck2/test_requirements.bzl: OPENAT2_TEST_CASES['example'] case laws::kinds::moved names no test body",
        ])
        requirements.write_text(requirements.read_text().replace('kinds', 'refunds'))
        self.assertEqual(runners.problems(self.root), [])

    def test_a_subpackage_script_label_names_its_runner(self):
        self.write('tools/fuzz/test_cases.py', 'def test_case(): pass\n')
        with (self.root / 'BUCK').open('a') as buck:
            buck.write('hirsel_script_test(script="//tools/fuzz:test_cases.py", data=[])\n')
        self.assertEqual(runners.problems(self.root), [])


if __name__ == '__main__':
    unittest.main()
