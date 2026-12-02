#!/usr/bin/env python3
"""Laws for core/tools/http_assets.py directory preparation for std.assets.from_dir."""

import gzip
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import http_assets


LINK_RE = re.compile(r'<link\s+rel="modulepreload"\s+href="([^"]+)">')
IMPORTMAP_RE = re.compile(r'<script\s+type="importmap">\s*(.*?)\s*</script>', re.DOTALL)
MODULE_SRC_RE = re.compile(r'<script\s+type="module"\s+src="([^"]+)"></script>')


def write_fixture(root, overrides=None, *, mount='/'):
    """Write the hand-derived fixture:
    - diamond: entry.js -> left.js, right.js -> leaf.js
    - bare specifier via import map: left.js -> 'pkg' -> lib/pkg.js
    - cycle: right.js -> cycle_a.js <-> cycle_b.js
    - static dynamic import: entry.js -> import('./lazy.js')
    - computed dynamic import: entry.js -> import('./plugins/' + name + '.js')
    """
    prefix = '' if mount == '/' else '/' + mount.strip('/')
    files = {
        'index.html': (
            '<!doctype html>\n'
            '<html>\n'
            '<head>\n'
            '  <meta charset="utf-8">\n'
            '  <title>Fixture</title>\n'
            f'  <script type="importmap">{{"imports": {{"pkg": "{prefix}/lib/pkg.js"}}}}</script>\n'
            '</head>\n'
            '<body>\n'
            f'  <script type="module" src="{prefix}/entry.js"></script>\n'
            '</body>\n'
            '</html>\n'
        ),
        'entry.js': (
            "import { left } from './left.js';\n"
            "import { right } from './right.js';\n"
            "// import './commented_missing.js';\n"
            "/* export * from './block_comment_missing.js'; */\n"
            "const fake = \"import './string_missing.js'\";\n"
            "const re = /import '.\\/regex_missing.js'/;\n"
            "const url = import.meta.url;\n"
            "class Loader { import(p) { return p; } }\n"
            "const ignored = new Loader().import('./method_missing.js');\n"
            "export const loadLazy = () => import('./lazy.js');\n"
            "export const loadPlugin = (name) => import('./plugins/' + name + '.js');\n"
            "export const loadTpl = (name) => import(`./plugins/${name}.js`);\n"
            "export const loadVar = (spec) => import(spec);\n"
            "export const run = () => [left(), right(), fake, re, url, ignored];\n"
        ),
        'left.js': (
            "import { leaf } from './leaf.js';\n"
            "import { pkg } from 'pkg';\n"
            "export const left = () => leaf + pkg;\n"
        ),
        'right.js': (
            "export { leaf } from './leaf.js';\n"
            "import { a } from './cycle_a.js';\n"
            "export const right = () => a();\n"
        ),
        'leaf.js': "export const leaf = 'leaf-v1';\n",
        'lib/pkg.js': "export const pkg = 'pkg-v1';\n",
        'cycle_a.js': (
            "import { b } from './cycle_b.js';\n"
            "export const a = () => b;\n"
        ),
        'cycle_b.js': (
            "import { a } from './cycle_a.js';\n"
            "export const b = () => a;\n"
        ),
        'lazy.js': "export const lazy = 'lazy-v1';\n",
    }
    if overrides:
        files.update(overrides)
    for rel, content in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(content, bytes):
            path.write_bytes(content)
        else:
            path.write_text(content, encoding='utf-8')


def read_out_dir(out_dir):
    return {
        p.relative_to(out_dir).as_posix(): p.read_bytes()
        for p in sorted(out_dir.rglob('*'))
        if p.is_file()
    }


def alias_of(rel_posix, body):
    return http_assets.fingerprint(Path(rel_posix), hashlib.sha256(body).hexdigest()).as_posix()


class HttpAssetsModuleGraphLaws(unittest.TestCase):
    def test_preloads_in_dependency_order_and_no_alias_copies(self):
        """Bug caught: a missed transitive module costs an extra flight, an original-name
        reference causes a 304 on repeat visit, or alias-named copies collide in from_dir."""
        with tempfile.TemporaryDirectory() as src_tmp, tempfile.TemporaryDirectory() as out_tmp:
            src, out = Path(src_tmp), Path(out_tmp)
            write_fixture(src)
            result = http_assets.prepare_directory(src, out)
            written = read_out_dir(out)

            # Output directory contains ONLY original relative paths — zero alias-named copies.
            expected_paths = {
                'index.html', 'entry.js', 'left.js', 'right.js',
                'leaf.js', 'lib/pkg.js', 'cycle_a.js', 'cycle_b.js', 'lazy.js',
            }
            self.assertEqual(set(written.keys()), expected_paths)

            # Every predicted alias matches from_dir's sha256[:8] rule over the final bytes on disk.
            aliases = {}
            for orig, body in written.items():
                computed = alias_of(orig, body)
                self.assertEqual(result.aliases[Path(orig)].as_posix(), computed)
                aliases[orig] = computed

            html = written['index.html'].decode('utf-8')
            head = html[:html.index('</head>')]

            # Hand-derived dependency-first order for the fixture graph.
            expected_order = [
                'leaf.js',
                'lib/pkg.js',
                'left.js',
                'cycle_b.js',
                'cycle_a.js',
                'right.js',
                'lazy.js',
                'entry.js',
            ]
            expected_hrefs = ['/' + aliases[m] for m in expected_order]
            actual_hrefs = LINK_RE.findall(head)
            self.assertEqual(actual_hrefs, expected_hrefs)

            # Hand-derived partial order check (every non-cycle dependency precedes its importer).
            pos = {href: i for i, href in enumerate(actual_hrefs)}
            for dep, importer in [
                ('leaf.js', 'left.js'),
                ('lib/pkg.js', 'left.js'),
                ('leaf.js', 'right.js'),
                ('cycle_a.js', 'right.js'),
                ('cycle_b.js', 'right.js'),
                ('left.js', 'entry.js'),
                ('right.js', 'entry.js'),
                ('lazy.js', 'entry.js'),
            ]:
                self.assertLess(
                    pos['/' + aliases[dep]],
                    pos['/' + aliases[importer]],
                    f'{dep} must be preloaded before {importer}',
                )

            # Entry script src is rewritten to the fingerprinted alias.
            self.assertEqual(MODULE_SRC_RE.findall(html), ['/' + aliases['entry.js']])

            # Import map maps bare specifier and every module URL to its fingerprinted alias.
            imap = json.loads(IMPORTMAP_RE.search(head).group(1))
            self.assertEqual(imap['imports']['pkg'], '/' + aliases['lib/pkg.js'])
            for m in expected_order:
                self.assertEqual(imap['imports']['/' + m], '/' + aliases[m])

            # Acyclic importers reference fingerprinted aliases directly in their module text.
            left_js = written['left.js'].decode('utf-8')
            self.assertIn('/' + aliases['leaf.js'], left_js)
            self.assertIn('/' + aliases['lib/pkg.js'], left_js)
            self.assertNotIn("'./leaf.js'", left_js)
            self.assertNotIn("'pkg'", left_js)

            right_js = written['right.js'].decode('utf-8')
            self.assertIn('/' + aliases['leaf.js'], right_js)
            self.assertIn('/' + aliases['cycle_a.js'], right_js)

            entry_js = written['entry.js'].decode('utf-8')
            self.assertIn('/' + aliases['left.js'], entry_js)
            self.assertIn('/' + aliases['right.js'], entry_js)
            self.assertIn('/' + aliases['lazy.js'], entry_js)

    def test_dependency_change_refingerprints_importers_transitively(self):
        """Bug caught: an immutable importer keeps pointing at the stale module after a deploy."""
        def run_with(overrides=None):
            with tempfile.TemporaryDirectory() as s, tempfile.TemporaryDirectory() as o:
                write_fixture(Path(s), overrides)
                http_assets.prepare_directory(Path(s), Path(o))
                written = read_out_dir(Path(o))
                return {k: (alias_of(k, v), v) for k, v in written.items()}

        m1 = run_with()
        m2 = run_with({'leaf.js': "export const leaf = 'leaf-v2';\n"})
        for mod in ('leaf.js', 'left.js', 'right.js', 'entry.js', 'index.html'):
            self.assertNotEqual(m1[mod][0], m2[mod][0], f'{mod} must re-fingerprint')
        for mod in ('lib/pkg.js', 'cycle_a.js', 'cycle_b.js', 'lazy.js'):
            self.assertEqual(m1[mod][0], m2[mod][0], f'{mod} must keep its fingerprint')
        for importer in ('left.js', 'right.js'):
            text = m2[importer][1].decode('utf-8')
            self.assertIn('/' + m2['leaf.js'][0], text)
            self.assertNotIn('/' + m1['leaf.js'][0], text)

        # Cycle dependency change re-fingerprints every member of the cycle and its importers.
        m3 = run_with({
            'cycle_b.js': (
                "import { a } from './cycle_a.js';\n"
                "export const b = () => [a, 'v2'];\n"
            ),
        })
        for mod in ('cycle_b.js', 'cycle_a.js', 'right.js', 'entry.js', 'index.html'):
            self.assertNotEqual(m1[mod][0], m3[mod][0], f'{mod} must re-fingerprint')
        for mod in ('leaf.js', 'lib/pkg.js', 'left.js', 'lazy.js'):
            self.assertEqual(m1[mod][0], m3[mod][0], f'{mod} must keep its fingerprint')

        # Bare specifier target change re-fingerprints importers transitively.
        m4 = run_with({'lib/pkg.js': "export const pkg = 'pkg-v2';\n"})
        for mod in ('lib/pkg.js', 'left.js', 'entry.js', 'index.html'):
            self.assertNotEqual(m1[mod][0], m4[mod][0], f'{mod} must re-fingerprint')
        for mod in ('leaf.js', 'cycle_a.js', 'cycle_b.js', 'right.js', 'lazy.js'):
            self.assertEqual(m1[mod][0], m4[mod][0], f'{mod} must keep its fingerprint')

    def test_unresolvable_static_specifier_refused_by_name(self):
        """Bug caught: an unresolvable module specifier is silently skipped and missing in prod."""
        cases = [
            ('left.js', "import { x } from './missing.js';\n", 'left.js', './missing.js'),
            ('left.js', "import { x } from 'no-such-pkg';\n", 'left.js', 'no-such-pkg'),
            ('right.js', "export * from './gone.js';\n", 'right.js', './gone.js'),
            ('entry.js', "const m = import('./vanished.js');\n", 'entry.js', './vanished.js'),
            (
                'index.html',
                '<!doctype html><html><head></head><body>'
                '<script type="module" src="/missing-entry.js"></script></body></html>\n',
                'index.html',
                '/missing-entry.js',
            ),
        ]
        for file_path, content, expected_module, expected_spec in cases:
            with self.subTest(file_path=file_path, spec=expected_spec):
                with tempfile.TemporaryDirectory() as s, tempfile.TemporaryDirectory() as o:
                    write_fixture(Path(s), {file_path: content})
                    with self.assertRaises(ValueError) as ctx:
                        http_assets.prepare_directory(Path(s), Path(o))
                    msg = str(ctx.exception)
                    self.assertIn(expected_module, msg)
                    self.assertIn(expected_spec, msg)

        # CLI must also fail non-zero and name the module and specifier on stderr.
        with tempfile.TemporaryDirectory() as s, tempfile.TemporaryDirectory() as o:
            write_fixture(Path(s), {'left.js': "import './missing-cli.js';\n"})
            result = subprocess.run(
                [sys.executable, str(Path(__file__).resolve().with_name('http_assets.py')), s, o],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('left.js', result.stderr)
            self.assertIn('./missing-cli.js', result.stderr)

    def test_computed_dynamic_import_left_untouched(self):
        """Bug caught: a computed dynamic import() is misparsed as a build error or mangled."""
        with tempfile.TemporaryDirectory() as s, tempfile.TemporaryDirectory() as o:
            write_fixture(Path(s))
            http_assets.prepare_directory(Path(s), Path(o))
            entry_js = (Path(o) / 'entry.js').read_text(encoding='utf-8')
            self.assertIn("import('./plugins/' + name + '.js')", entry_js)
            self.assertIn('import(`./plugins/${name}.js`)', entry_js)
            self.assertIn('import(spec)', entry_js)
            self.assertIn("// import './commented_missing.js';", entry_js)
            self.assertIn("/* export * from './block_comment_missing.js'; */", entry_js)
            self.assertIn("\"import './string_missing.js'\"", entry_js)

    def test_inline_module_implicit_head_mount_gzip_and_std_path_parity(self):
        """Bug caught: implicit-head HTML5, inline module scripts, --mount prefixes,
        deterministic --gzip sidecars, or std.path fingerprint edge cases diverge from from_dir."""
        # Parity with std.path.name_parts + std.assets.fingerprint edge cases.
        digest = '2cf24dba' + '0' * 56
        for raw, expected in [
            ('app.js', 'app-2cf24dba.js'),
            ('dir/app.min.mjs', 'dir/app.min-2cf24dba.mjs'),
            ('.bashrc', '.bashrc-2cf24dba'),
            ('.config.toml', '.config-2cf24dba.toml'),
            ('a.', 'a-2cf24dba.'),
            ('README', 'README-2cf24dba'),
            ('app-2cf24dba.js', 'app-2cf24dba.js'),
        ]:
            self.assertEqual(http_assets.fingerprint(Path(raw), digest).as_posix(), expected)

        with tempfile.TemporaryDirectory() as s, tempfile.TemporaryDirectory() as o1, tempfile.TemporaryDirectory() as o2:
            src = Path(s)
            (src / 'leaf.js').write_text("export const x = 1;\n", encoding='utf-8')
            (src / 'app.js').write_text(
                "import { x } from './leaf.js';\nexport const y = x + 1;\n",
                encoding='utf-8',
            )
            (src / 'icon.png').write_bytes(b'\x89PNG\r\n\x1a\n' + b'\x00' * 16)
            (src / 'index.html').write_text(
                '<!doctype html>\n'
                '<html lang="en">\n'
                '<meta charset="utf-8">\n'
                '<title>No Head Tags</title>\n'
                '<h1>Hi</h1>\n'
                '<script type="module">\n'
                "  import { y } from './app.js';\n"
                '  console.log(y);\n'
                '</script>\n'
                '</html>\n',
                encoding='utf-8',
            )
            http_assets.prepare_directory(src, Path(o1), mount='/vm/assets/r1', gzip_sidecars=True)
            http_assets.prepare_directory(src, Path(o2), mount='/vm/assets/r1', gzip_sidecars=True)
            w1 = read_out_dir(Path(o1))
            w2 = read_out_dir(Path(o2))

            # Deterministic output including .gz sidecars (-n semantics: zero mtime/filename).
            self.assertEqual(w1, w2)
            self.assertIn('index.html.gz', w1)
            self.assertIn('app.js.gz', w1)
            self.assertIn('leaf.js.gz', w1)
            self.assertNotIn('icon.png.gz', w1)
            for name in ('index.html', 'app.js', 'leaf.js'):
                gz = w1[name + '.gz']
                self.assertEqual(gz[4:8], b'\x00\x00\x00\x00', f'nonzero gzip mtime for {name}')
                self.assertEqual(gzip.decompress(gz), w1[name])

            html = w1['index.html'].decode('utf-8')
            meta_pos = html.index('<meta charset="utf-8">')
            imap_pos = html.index('<script type="importmap">')
            h1_pos = html.index('<h1>Hi</h1>')
            self.assertLess(meta_pos, imap_pos)
            self.assertLess(imap_pos, h1_pos)

            leaf_alias = '/vm/assets/r1/' + alias_of('leaf.js', w1['leaf.js'])
            app_alias = '/vm/assets/r1/' + alias_of('app.js', w1['app.js'])
            self.assertEqual(LINK_RE.findall(html[:h1_pos]), [leaf_alias, app_alias])
            self.assertIn(app_alias, html[h1_pos:])


if __name__ == '__main__':
    unittest.main()
