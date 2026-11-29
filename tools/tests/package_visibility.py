#!/usr/bin/env python3
"""PROG-2 across mapped files, workspace edges, published content and checked images."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


TYPES = """type Cellar { n: u64 }
pkg type Count = u64
pkg const ONE: Count = 1u64
pkg type Open { n: Count }
pkg opaque type Secret { n: Count }
pkg resource type Ticket { n: u64 } drop(t) {}
pkg type Pick = Left(u64) | Right
fn pkg() -> Count { ONE }
"""
HELPERS = """pkg cold fn secret() -> Secret { Secret(n: Cellar(n: pkg()).n) }
pkg fn amount(s: Secret) -> Count { s.n }
pub fn sample() -> Cellar { Cellar(n: 1) }
"""
SIBLING = """pub fn answer() -> u64 {
    let point = nest.pkg.Open(n: nest.pkg.ONE)
    let choice: nest.pkg.Pick = Left(point.n)
    match choice { Left(n) => n + nest.pkg.amount(nest.pkg.secret()), Right => 0 }
}
pub fn sample_count() -> u64 { nest.pkg.sample().n }
pub fn observe(d: Dir, rx: Receiver[u64]) -> Result[(), IoError] waits { nest.pkg.observe(d, rx) }
"""
PROBE = 'pkg fn observe(d: Dir, rx: Receiver[u64]) -> Result[(), IoError] waits { let _ = channel.receive(rx); Ok(()) }\n'
PROVIDER = 'fixture.test/scope'
ALIAS = 'Path(package: "fixture.test/scope", major: 1, path: "../provider", authority: [])'


class PackageVisibility(unittest.TestCase):
    def setUp(self):
        self.compiler = Path(os.environ['HIRSEL_PACK_COMPILER']).resolve()
        self.runtime = Path(os.environ['HIRSEL_CORE_RT_ARCHIVE']).resolve()
        self.libraries = Path('core').resolve()
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.provider = self.root / 'workspace' / 'provider'
        self.consumer = self.root / 'workspace' / 'consumer'
        self.provider.mkdir(parents=True)
        self.consumer.mkdir()
        (self.provider.parent / 'hirsel.hcfg').write_text('pkg_v1.Workspace(members: ["provider", "consumer"])')
        self.provider_manifest()
        self.consumer_manifest()
        (self.provider / 'types.hirsel').write_text(TYPES)
        (self.provider / 'helpers.hirsel').write_text(HELPERS + PROBE)
        (self.provider / 'scope.hirsel').write_text(SIBLING)
        (self.provider / 'owner-test.hirsel').write_text(
            'pub fn test_helper() -> u64 { secret().n }\n'
            '@test\nfn owner() -> Result[(), ()] { if test_helper() == 1 { Ok(()) } else { Error(()) } }\n')
        (self.provider / 'sibling-test.hirsel').write_text(
            '@test\nfn sibling() -> Result[(), ()] { if answer() == 2 { Ok(()) } else { Error(()) } }\n')
        self.reader = self.consumer / 'reader.hirsel'
        self.reader.write_text('pub fn accepted() -> u64 { first.answer() + second.answer() }\n')

    def provider_manifest(self, extra=''):
        (self.provider / 'hirsel.hcfg').write_text(
            f'pkg_v1.Package(name: "{PROVIDER}", version: "1.0.0", charge: ChargeV1, '
            'sources: [("types.hirsel","nest.pkg"), ("helpers.hirsel","nest.pkg"), ("scope.hirsel","scope")], '
            'dependencies: [], tests: Some(Tests(sources: [("owner-test.hirsel","nest.pkg"), '
            '("sibling-test.hirsel","scope")], grants: [], runs: [], root_limit: Some(67108864))),'
            f'{extra})')

    def consumer_manifest(self, dependency=ALIAS, directory=None):
        bindings = f'("first",{dependency})'
        if dependency == ALIAS:
            bindings += f',("second",{dependency})'
        ((directory or self.consumer) / 'hirsel.hcfg').write_text(
            f'pkg_v1.Package(name: "{PROVIDER}", version: "2.0.0", charge: ChargeV1, '
            f'sources: [("reader.hirsel","nest.pkg")], dependencies: [{bindings}])')

    def invoke(self, command, *args, cwd=None, error=None, store='checks'):
        argv = [self.compiler, command, *args, '--package-store', self.root / 'packages']
        if command in ('inspect', 'check', 'test'):
            argv.extend(['--libraries', self.libraries, '--store', self.root / store])
        if command == 'pack':
            argv.extend(['--libraries', self.libraries])
        if command == 'test':
            argv.extend(['--runtime', self.runtime, '--test-timeout', '300'])
        result = subprocess.run(argv, cwd=cwd or self.root, capture_output=True, text=True,
                                env={**os.environ, 'XDG_CACHE_HOME': str(self.root / 'cache')})
        output = result.stdout + result.stderr
        if error is None:
            self.assertEqual(result.returncode, 0, f'{argv}\n{output}')
        else:
            self.assertNotEqual(result.returncode, 0, f'{argv}\n{output}')
            self.assertIn(error, output, f'{argv}\n{output}')
        return result.stdout if error is None or '--json' in args else output

    def test_formatter(self):
        def fmt(source):
            return subprocess.run([self.compiler, 'fmt', '--stdin'], input=source, capture_output=True, text=True)

        formatted = fmt('@compact(u32)\npkg type Point {x:u64}\npkg cold fn pkg()->u64{pkg.member()}')
        self.assertEqual(formatted.returncode, 0, formatted.stderr)
        self.assertIn('pkg cold fn pkg() -> u64', formatted.stdout)
        self.assertIn('pkg.member()', formatted.stdout)
        self.assertEqual(fmt(formatted.stdout).stdout, formatted.stdout)
        for invalid in ['pkg pub fn f() {}', 'pub pkg fn f() {}', 'pkg pkg type T = u64',
                        'pkg const _: bool = true', 'pkg clone(x: u64) -> u64 { x }',
                        'pkg opaque fn f() {}', 'pkg opaque const X: u64 = 1',
                        'pkg type T { pkg x: u64 }', 'pkg type V = pkg V(u64)']:
            with self.subTest(source=invalid):
                self.assertNotEqual(fmt(invalid).returncode, 0)

    def test_package_visibility(self):
        self.invoke('check', self.consumer, '--source-core')
        self.invoke('check', self.consumer)
        for name in ['nest/pkg/owner', 'scope/sibling']:
            path = PROVIDER + '@1/' + name
            tests = json.loads(self.invoke('test', self.provider, '--json', '--exact', path))
            self.assertEqual([(row['definition'], row['passed']) for row in tests['tests']], [(path, True)])

        helpers = self.provider / 'helpers.hirsel'
        # Exercise the same caller and store as the owner narrows and widens its declaration.
        self.reader.write_text('pub fn read() -> u64 { first.nest.pkg.probe() + second.nest.pkg.probe() }\n')
        for modifier, error in [('pub ', None), ('pkg ', 'PROG-2'), ('', 'PROG-2'), ('pub ', None)]:
            helpers.write_text(HELPERS + PROBE + modifier + 'fn probe() -> u64 { 3 }\n')
            output = self.invoke('check', self.consumer, '--json', error=error)
            if error:
                sites = [d['primary'] for d in json.loads(output)['diagnostics'] if d['rule'] == error]
                source = self.reader.read_text()
                self.assertEqual([source[s['span']['start']:s['span']['end']] for s in sites],
                                 ['first.nest.pkg.probe', 'second.nest.pkg.probe'])
        self.reader.write_text('fn try_test() -> u64 { first.nest.pkg.test_helper() }\n')
        self.invoke('check', self.consumer, error='LANG-7')

    def test_representation(self):
        # Owner-only operations remain refused even with a package-visible name and a known type.
        sibling = self.provider / 'scope.hirsel'
        for source, rule in [
            ('fn bad() -> u64 { nest.pkg.secret().n }', 'PROG-2'),
            ('fn bad() -> nest.pkg.Secret { nest.pkg.Secret(n: 1) }', 'PROG-2'),
            ('fn bad(take t: nest.pkg.Ticket) -> u64 { let nest.pkg.Ticket(n: n) = take t; n }', 'OWN-14'),
        ]:
            sibling.write_text(SIBLING + source + '\n')
            output = self.invoke('check', self.provider, '--json', error=rule)
            if rule == 'OWN-14':
                [error] = [d for d in json.loads(output)['diagnostics'] if d['rule'] == rule]
                self.assertIn('resource type Ticket', error['causal'][0]['site']['line_text'])

    def test_signatures(self):
        helpers = self.provider / 'helpers.hirsel'
        for signature in [
            'pub type Leak = Intermediate',
            'pub fn leak(f: fn(Option[Hidden]) -> u64) {}',
            'pub fn leak() -> (u64, Hidden) { (0, 1) }',
            'pub const LEAK: Hidden = 1u64',
            'pub type Leak { hidden: Hidden }',
            'pub type Leak = Leak(Hidden)',
            'pkg fn leak(x: Cellar) {}',
        ]:
            helpers.write_text(HELPERS + PROBE + 'pkg type Hidden = u64\ntype Intermediate = Hidden\n' + signature + '\n')
            output = self.invoke('check', self.provider, '--json', error='PROG-2')
            errors = [d for d in json.loads(output)['diagnostics'] if d['rule'] == 'PROG-2']
            self.assertEqual(len(errors), 1, output)
            error = errors[0]
            span = error['primary']['span']
            name = 'Cellar' if 'Cellar' in signature else 'Hidden'
            self.assertEqual(helpers.read_text()[span['start']:span['end']],
                             'Intermediate' if 'Intermediate' in signature else name)
            self.assertIn('type ' + name, error['causal'][0]['site']['line_text'])

    def test_program_exports(self):
        helpers = self.provider / 'helpers.hirsel'
        helpers.write_text(HELPERS + PROBE + 'pkg fn entry() -> Result[(), ()] { Ok(()) }\n')
        self.provider_manifest('program: Some(Program(module: Some("nest.pkg"), function: Some("entry"))),')
        self.invoke('check', self.provider, error='entry requires a pub fn')
        for role in ['Replay', 'Publish']:
            self.provider_manifest(f'program: Some(Program(exports: Some([("hidden", Export(role: {role}, '
                                   'module: Some("nest.pkg"), function: "entry"))]))),')
            self.invoke('check', self.provider, error='export requires a pub fn')

    def test_archive(self):
        helpers = self.provider / 'helpers.hirsel'
        installed = self.root / 'installed'
        installed.mkdir()
        (installed / 'reader.hirsel').write_text('pub fn accepted() -> u64 { first.answer() }\n')
        archive = installed / 'scope.hpkg'

        def select(root, kinds=''):
            self.consumer_manifest(f'Published(package: "{PROVIDER}", major: 1, root: "{root}", '
                                   f'locator: Archive("scope.hpkg"), authority: [{kinds}])', installed)

        def pack():
            return self.invoke('pack', self.provider, '--output', archive).split()[-1]

        def interface(package, *args, cwd=None):
            obj = json.loads(self.invoke('inspect', package, '--interface', '--json', *args, cwd=cwd))
            return {item['definition'].removeprefix(PROVIDER + '@1/'): item['signature']
                    for module in obj['modules'] for item in module['items']}

        def card(consumer):
            audit = json.loads(self.invoke('audit', consumer, '--json'))
            return next(p['card'] for p in audit['packages'] if p['id'] == PROVIDER + '@1')

        for modifier in ['pub ', 'pkg ']:
            helpers.write_text(HELPERS + PROBE + modifier + 'fn probe() -> u64 { 3 }\n')
            root = pack()
            source = interface(self.provider, '--source-core')
            self.assertEqual(source, interface(archive))
            self.assertEqual('nest/pkg/probe' in source, modifier == 'pub ')
            self.assertNotIn('nest/pkg/secret', source)
            if modifier == 'pub ':
                previous = source
                old_root = root
            else:
                self.assertNotEqual(old_root, root)
                plan = json.loads(self.invoke('update', 'first', '--plan', '--json', cwd=installed))
                self.assertEqual(plan['result']['plan']['exports'][PROVIDER + '@1'],
                                 {'nest/pkg/probe': {'change': 'removed', 'before': previous['nest/pkg/probe'],
                                                     'after': None}})
                self.assertEqual(source, {k: v for k, v in previous.items() if k != 'nest/pkg/probe'})
            select(root)
            self.invoke('check', installed)
            self.assertEqual(source, interface('first', cwd=installed))
            self.assertEqual(card(self.consumer), card(installed))

        before = card(installed)
        self.assertEqual(before['reached']['scope/observe']['kinds'], [])
        helpers.write_text(helpers.read_text().replace('let _ = channel.receive(rx); Ok(())', 'host.sync_dir(d)'))
        self.invoke('check', self.consumer, error='reaches Dir')
        self.consumer_manifest(ALIAS.replace('authority: []', 'authority: [Dir]'))
        self.reader.write_text('pub fn accepted() -> u64 { first.answer() }\n')
        changed = pack()
        self.assertNotEqual(root, changed)
        self.assertEqual(source, interface(archive))
        select(changed)
        self.invoke('check', installed, error='reaches Dir')
        select(changed, 'Dir')
        after = card(installed)
        self.assertEqual(card(self.consumer), after)
        self.assertEqual(after['reached']['scope/observe']['kinds'], ['Dir'])
        self.assertNotIn('nest/pkg/observe', after['reached'])
        self.assertEqual(source, interface('first', cwd=installed))


if __name__ == '__main__':
    unittest.main()
