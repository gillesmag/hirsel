"""Seeded sources for the target check. Run with python3 tools/test_check_target.py."""

import contextlib
import io
import unittest
from unittest.mock import patch

import check_target


def rules(source, path='crates/hirsel-llvm/src/core/x.rs'):
    return sorted(check_target.source_violations(path, source))


class TargetDecisions(unittest.TestCase):
    def test_hidden_target_decisions_are_red(self):
        red = {
            'equality': 'fn f(t: Target) -> bool { t == Target::Aarch64Linux }',
            'qualified fact': 'fn f(t: Target) -> bool {\n    t.os() != hirsel_core_layout::Os::Linux\n}',
            'from_triple': 'let x86 = Target::from_triple(s)\n    == Some(Target::X86_64Linux);',
            'triple string': 'if target == "aarch64-unknown-linux-gnu" { arm() }',
            'matches!': 'let arm = matches!(\n    target,\n    Target::Aarch64Linux | Target::Aarch64Darwin\n);',
            'let else': 'let CAbi::SysV64 = target.c_abi() else { return };',
            'wildcard arm': ('let cpu = match target {\n    Target::X86_64Linux => "x86-64",\n'
                             '    _ => "generic",\n};'),
            'wildcard on triple': ('match triple {\n    "x86_64-unknown-linux-gnu" => {\n        x()\n    }\n'
                                   '    _ => return None,\n}'),
            'guarded wildcard': 'match t.arch() {\n    Arch::X86_64 => 1,\n    _ if fast => 2,\n    _ => 3,\n}',
        }
        for name, source in red.items():
            with self.subTest(name):
                self.assertEqual({rule for _, rule in rules(source)}, {'target-match'}, source)

    def test_exhaustive_decisions_are_green(self):
        green = [
            'match target.arch() {\n    Arch::X86_64 => a(),\n    Arch::Aarch64 => {\n        b()\n    }\n}',
            # A `_` inside an arm's pattern or body is not a wildcard arm.
            'match (code, target.arch()) {\n    (true, Arch::X86_64) => 32,\n    (false, _) | (true, Arch::Aarch64) => 64,\n}',
            'match target {\n    Target::X86_64Linux => match op { _ => 1 },\n'
            '    Target::Aarch64Linux | Target::Aarch64Darwin => 2,\n}',
            # Data and prose, not decisions.
            'for target in [Target::X86_64Linux, Target::Aarch64Linux] { run(target) }',
            'assert_eq!(Target::from_triple(t), Some(Target::Aarch64Darwin));',
            '// t == Target::Aarch64Linux used to hide Darwin\nlet s = "x == Target::X86_64Linux";',
            'match kind {\n    Kind::A => 1,\n    _ => 2,\n}',
        ]
        for source in green:
            with self.subTest(source):
                self.assertEqual(rules(source), [])

    def test_host_cfg_outside_a_seam_is_red(self):
        red = [
            '#[cfg(target_os = "linux")]\nfn memory_file() {}',
            '#[cfg(all(\n    test,\n    target_os = "linux",\n))]\nmod t {}',
            '#[cfg_attr(not(target_os = "linux"), allow(dead_code))]\nfn f() {}',
            'let path = if cfg!(target_os = "linux") { a } else { b };',
            'let machine = if cfg!(target_arch = "x86_64") { 62 } else { 183 };',
        ]
        for source in red:
            with self.subTest(source):
                self.assertEqual({rule for _, rule in rules(source)}, {'host-cfg'})
        self.assertEqual(rules(red[1]), [(1, 'host-cfg')])

    def test_host_cfg_rules_and_seams(self):
        green = [
            # Arch cfgs compile host SIMD and are outside the rule; so is a cfg_attr's body.
            '#[cfg(target_arch = "x86_64")]\nuse std::arch::x86_64::*;',
            '#[cfg_attr(test, doc = "target_os")]\nfn f() {}',
            '/* #[cfg(target_os = "linux")] */ fn f() {}',
        ]
        for source in green:
            with self.subTest(source):
                self.assertEqual(rules(source), [])
        seam = '#[cfg(target_os = "macos")]\nmod darwin;'
        self.assertEqual(rules(seam, 'crates/hirsel-rt-host/src/host/mod.rs'), [])
        self.assertEqual(rules(seam, next(iter(check_target.HOST_FILES))), [])

    def test_proc_paths_outside_a_seam_are_red(self):
        red = [
            'let s = std::fs::read_to_string("/proc/self/statm");',
            'let gone = !Path::new("/proc").join(pid).exists();',
            'let maps = format!("/proc/{pid}/maps");',
            'let status = c"/proc/self/status";',
            'const C: &str = r#"DIR *d = opendir("/proc/self/fd");"#;',
            'const SH: &str = "read -r pid name < /proc/$$/stat";',
        ]
        for source in red:
            with self.subTest(source):
                self.assertEqual(rules(source), [(1, 'host-proc')])
        green = [
            '/// Linux reads /proc/self/statm.\nfn f() {}',
            '// "/proc/self/fd"\nlet d = "/dev/fd";',
            'let p = "/usr/proc/x"; let q = "a/proc/b"; let r = "/process";',
        ]
        for source in green:
            with self.subTest(source):
                self.assertEqual(rules(source), [])
        seam = 'let s = std::fs::read_to_string("/proc/self/statm");'
        self.assertEqual(rules(seam, 'crates/hirsel-core-driver/src/host/linux/mod.rs'), [])


class ChangedPaths(unittest.TestCase):
    """Each rule reads one file, so a change's check covers its own files and nothing else."""

    def run_check(self, files, paths):
        errors = io.StringIO()
        def fake_snapshot(_root, _rev, selected):
            return {p: files[p] for p in selected if p in files}
        with (patch.object(check_target, 'sources', return_value=files),
              patch.object(check_target, 'snapshot', side_effect=fake_snapshot),
              contextlib.redirect_stderr(errors)):
            return check_target.check(None, paths=paths), errors.getvalue()

    def test_a_change_checks_its_files_and_its_stale_host_entries(self):
        red = b'fn f(t: Target) -> bool { t == Target::X86_64Linux }\n'
        host = sorted(check_target.HOST_FILES)[0]
        files = {'crates/a/src/red.rs': red, 'crates/a/src/green.rs': b'fn g() {}\n', host: b'fn h() {}\n'}
        self.assertEqual(self.run_check(files, ['crates/a/src/green.rs', 'docs/x.md']), (True, ''))
        ok, errors = self.run_check(files, ['crates/a/src/red.rs'])
        self.assertFalse(ok)
        self.assertIn('crates/a/src/red.rs:1: target-match', errors)
        ok, errors = self.run_check(files, [host])
        self.assertFalse(ok)
        self.assertIn(f'{host}: no longer reads the host', errors)
        ok, errors = self.run_check(files, None)
        self.assertIn('crates/a/src/red.rs:1', errors)
        self.assertEqual(errors.count('no longer reads the host'), len(check_target.HOST_FILES))


if __name__ == '__main__':
    unittest.main()
