#!/usr/bin/env python3
"""Prepare a static HTTP asset directory for hirsel.ai/assets."""

import argparse
from dataclasses import dataclass
import gzip
import hashlib
import html
from html.parser import HTMLParser
import io
import json
from pathlib import Path
import posixpath
import re
import sys
import urllib.parse

_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)
from http_assets_js import (
    SpecifierOccurrence,
    append_js_comment,
    js_string_literal,
    parse_js_specifiers,
)


_ORIGIN = 'https://hirsel.invalid'
_SCHEME_RE = re.compile(r'^[A-Za-z][A-Za-z0-9+.-]*:')
_JS_SUFFIXES = frozenset({'.js', '.mjs', '.cjs'})
_HTML_SUFFIXES = frozenset({'.html', '.htm'})
_HEAD_TAGS = frozenset({
    'html', 'head', 'title', 'base', 'link', 'meta', 'style', 'script', 'noscript', 'template',
})
# Exact compressible extensions listed by file_type() in the hirsel.ai/assets package.
COMPRESSIBLE_EXTENSIONS = frozenset({
    'html', 'htm', 'css', 'js', 'mjs', 'json', 'map', 'wasm', 'svg', 'txt',
})


@dataclass(frozen=True)
class _ScriptBlock:
    tag_start: int
    tag_end: int
    body_start: int
    body_end: int
    raw_tag: str
    body: str
    src: str | None


@dataclass(frozen=True)
class _PreloadLink:
    tag_start: int
    tag_end: int
    href: str


@dataclass(frozen=True)
class HtmlGraph:
    modules: tuple[Path, ...]
    preload_urls: tuple[str, ...]
    import_map: dict
    injected_links_html: str


@dataclass(frozen=True)
class PrepareResult:
    files: dict[Path, bytes]
    aliases: dict[Path, Path]
    graphs: dict[Path, HtmlGraph]
    gzip_files: dict[Path, bytes]


def gzip_bytes(data):
    """Deterministic gzip matching `gzip -n` (empty filename, mtime=0)."""
    destination = io.BytesIO()
    with gzip.GzipFile(filename='', fileobj=destination, mode='wb', mtime=0) as output:
        output.write(data)
    return destination.getvalue()


def _name_parts(base):
    """Match std.path.name_parts in core/std/path.hirsel."""
    dot = base.rfind('.')
    if dot <= 0:
        return base, None
    return base[:dot], base[dot + 1:]


def is_compressible(path):
    """Match the compressible flag of file_type() in the hirsel.ai/assets package."""
    _, ext = _name_parts(path.name)
    return ext is not None and ext.lower() in COMPRESSIBLE_EXTENSIONS


def fingerprint(path, digest):
    """Use the same alias naming as the hirsel.ai/assets package."""
    stem, ext = _name_parts(path.name)
    suffix = '-' + digest[:8]
    if stem.endswith(suffix):
        return path
    alias_name = stem + suffix if ext is None else f'{stem}{suffix}.{ext}'
    return path.with_name(alias_name)


def parse_mount(mount):
    if mount in ('', '/'):
        return ()
    trimmed = mount.strip('/')
    if not trimmed:
        return ()
    segments = tuple(trimmed.split('/'))
    for seg in segments:
        if not seg or seg in ('.', '..') or '\0' in seg:
            raise ValueError(f'invalid mount prefix: {mount!r}')
    return segments


def _path_to_url(path, mount_segments):
    parts = [*mount_segments, *path.parts]
    return '/' + '/'.join(urllib.parse.quote(part, safe='') for part in parts)


def _full_url(path, mount_segments):
    return _ORIGIN + _path_to_url(path, mount_segments)


def _url_to_path(url, mount_segments):
    parts = urllib.parse.urlsplit(url)
    if parts.scheme != 'https' or parts.netloc != 'hirsel.invalid':
        return None
    if parts.query or parts.fragment or not parts.path.startswith('/'):
        return None
    decoded = urllib.parse.unquote(parts.path)
    normalized = posixpath.normpath(decoded)
    if not normalized.startswith('/') or normalized == '/':
        return None
    rel = normalized[1:]
    if rel.startswith('..') or '/../' in normalized:
        return None
    segments = tuple(rel.split('/'))
    if len(segments) <= len(mount_segments) or segments[:len(mount_segments)] != mount_segments:
        return None
    return Path(*segments[len(mount_segments):])


class _HtmlScanner(HTMLParser):
    def __init__(self, source):
        super().__init__(convert_charrefs=True)
        self.source = source
        self.line_starts = [0]
        pos = 0
        while True:
            nl = source.find('\n', pos)
            if nl == -1:
                break
            self.line_starts.append(nl + 1)
            pos = nl + 1

        self.head_close = None
        self.body_start = None
        self.html_tag_end = None
        self.first_module_script = None
        self.importmaps = []
        self.module_scripts = []
        self.preloads = []
        self._open_script = None

    def _offset(self):
        line, col = self.getpos()
        return self.line_starts[line - 1] + col

    def handle_starttag(self, tag, attrs):
        tag_lower = tag.lower()
        start = self._offset()
        raw_tag = self.get_starttag_text() or ''
        end = start + len(raw_tag)
        attr_map = {k.lower(): v for k, v in attrs}

        if tag_lower == 'html' and self.html_tag_end is None:
            self.html_tag_end = end
        if self.body_start is None and tag_lower not in _HEAD_TAGS:
            self.body_start = start

        if tag_lower == 'link':
            rel = (attr_map.get('rel') or '').lower().split()
            href = attr_map.get('href')
            if 'modulepreload' in rel and href is not None:
                self.preloads.append(_PreloadLink(start, end, href))
        elif tag_lower == 'script':
            script_type = (attr_map.get('type') or '').strip().lower()
            if script_type in ('module', 'importmap'):
                if script_type == 'module' and self.first_module_script is None:
                    self.first_module_script = start
                self._open_script = (script_type, start, end, raw_tag, attr_map.get('src'))

    def handle_endtag(self, tag):
        tag_lower = tag.lower()
        start = self._offset()
        if tag_lower == 'head' and self.head_close is None:
            self.head_close = start
        elif tag_lower == 'script' and self._open_script is not None:
            script_type, tag_start, body_start, raw_tag, src = self._open_script
            self._open_script = None
            close_gt = self.source.find('>', start)
            tag_end = len(self.source) if close_gt == -1 else close_gt + 1
            block = _ScriptBlock(
                tag_start=tag_start,
                tag_end=tag_end,
                body_start=body_start,
                body_end=start,
                raw_tag=raw_tag,
                body=self.source[body_start:start],
                src=src,
            )
            if script_type == 'importmap':
                self.importmaps.append(block)
            else:
                self.module_scripts.append(block)


def _replace_attr(raw_tag, attr_name, new_value):
    n = len(raw_tag)
    i = 1
    while i < n and not raw_tag[i].isspace() and raw_tag[i] not in '/>':
        i += 1
    while i < n:
        while i < n and raw_tag[i].isspace():
            i += 1
        if i >= n or raw_tag[i] in '/>':
            break
        name_start = i
        while i < n and not raw_tag[i].isspace() and raw_tag[i] not in '=/>':
            i += 1
        name = raw_tag[name_start:i].lower()
        while i < n and raw_tag[i].isspace():
            i += 1
        if i < n and raw_tag[i] == '=':
            i += 1
            while i < n and raw_tag[i].isspace():
                i += 1
            if i < n and raw_tag[i] in ('"', "'"):
                quote = raw_tag[i]
                val_start = i
                i += 1
                while i < n and raw_tag[i] != quote:
                    i += 1
                val_end = min(i + 1, n)
                i = val_end
            else:
                val_start = i
                while i < n and not raw_tag[i].isspace() and raw_tag[i] not in '>':
                    i += 1
                val_end = i
            if name == attr_name:
                escaped = '"' + html.escape(new_value, quote=True) + '"'
                return raw_tag[:val_start] + escaped + raw_tag[val_end:]
    raise ValueError(f'attribute {attr_name!r} not found in tag {raw_tag!r}')


def _is_url_like(spec):
    return spec.startswith(('/', './', '../')) or bool(_SCHEME_RE.match(spec))


def _normalize_specifier_map(raw_map, base_url):
    normalized = []
    for key, value in raw_map.items():
        if not isinstance(key, str) or not isinstance(value, str):
            continue
        norm_key = urllib.parse.urljoin(base_url, key) if _is_url_like(key) else key
        norm_val = urllib.parse.urljoin(base_url, value)
        normalized.append((norm_key, norm_val, key))
    normalized.sort(key=lambda item: len(item[0]), reverse=True)
    return normalized


class _ImportMap:
    def __init__(self, raw_data, base_url):
        self.raw = raw_data
        self.base_url = base_url
        self.imports = _normalize_specifier_map(raw_data.get('imports', {}), base_url)
        scopes = []
        for scope_key, scope_map in raw_data.get('scopes', {}).items():
            if isinstance(scope_key, str) and isinstance(scope_map, dict):
                norm_scope = urllib.parse.urljoin(base_url, scope_key)
                scopes.append((norm_scope, _normalize_specifier_map(scope_map, base_url), scope_key))
        scopes.sort(key=lambda item: len(item[0]), reverse=True)
        self.scopes = scopes

    @staticmethod
    def _match_map(normalized, spec_map):
        for key, target, orig_key in spec_map:
            if key == normalized:
                return target, orig_key
            if key.endswith('/') and normalized.startswith(key) and target.endswith('/'):
                resolved = urllib.parse.urljoin(target, normalized[len(key):])
                if resolved.startswith(target):
                    return resolved, orig_key
        return None, None

    def resolve(self, specifier, referrer_url):
        if specifier.startswith(('/', './', '../')):
            as_url = urllib.parse.urljoin(referrer_url, specifier)
        elif _SCHEME_RE.match(specifier):
            as_url = specifier
        else:
            as_url = None
        normalized = as_url if as_url is not None else specifier

        for norm_scope, scope_map, orig_scope in self.scopes:
            if norm_scope == referrer_url or (
                norm_scope.endswith('/') and referrer_url.startswith(norm_scope)
            ):
                target, _ = self._match_map(normalized, scope_map)
                if target is not None:
                    return target, orig_scope
        target, _ = self._match_map(normalized, self.imports)
        if target is not None:
            return target, None
        return as_url, None


def _parse_importmaps(html_path, scanner):
    merged = {}
    for block in scanner.importmaps:
        if scanner.first_module_script is not None and block.tag_start > scanner.first_module_script:
            raise ValueError(
                f'import map appears after module script in {html_path.as_posix()}'
            )
        try:
            data = json.loads(block.body)
        except json.JSONDecodeError as error:
            raise ValueError(f'invalid import map in {html_path.as_posix()}: {error}') from error
        if not isinstance(data, dict):
            raise ValueError(f'import map must be a JSON object in {html_path.as_posix()}')
        if 'imports' in data:
            if not isinstance(data['imports'], dict):
                raise ValueError(f'import map "imports" must be an object in {html_path.as_posix()}')
            merged.setdefault('imports', {}).update(data['imports'])
        if 'scopes' in data:
            if not isinstance(data['scopes'], dict):
                raise ValueError(f'import map "scopes" must be an object in {html_path.as_posix()}')
            for scope, mapping in data['scopes'].items():
                if not isinstance(mapping, dict):
                    raise ValueError(
                        f'import map scope {scope!r} must be an object in {html_path.as_posix()}'
                    )
                merged.setdefault('scopes', {}).setdefault(scope, {}).update(mapping)
        for key, value in data.items():
            if key not in ('imports', 'scopes'):
                merged[key] = value
    return merged


def _tarjan_scc(nodes, edges):
    """Return strongly connected components in reverse topological order (sinks first)."""
    index_counter = 0
    indices = {}
    lowlinks = {}
    on_stack = set()
    stack = []
    sccs = []

    def strongconnect(node):
        nonlocal index_counter
        indices[node] = index_counter
        lowlinks[node] = index_counter
        index_counter += 1
        stack.append(node)
        on_stack.add(node)

        for dep in edges.get(node, ()):
            if dep not in indices:
                strongconnect(dep)
                lowlinks[node] = min(lowlinks[node], lowlinks[dep])
            elif dep in on_stack:
                lowlinks[node] = min(lowlinks[node], indices[dep])

        if lowlinks[node] == indices[node]:
            component = []
            while True:
                member = stack.pop()
                on_stack.remove(member)
                component.append(member)
                if member == node:
                    break
            sccs.append(component)

    for node in sorted(nodes):
        if node not in indices:
            strongconnect(node)
    return sccs


def _apply_replacements(text, edits):
    for start, end, replacement in sorted(edits, key=lambda item: (item[0], item[1]), reverse=True):
        text = text[:start] + replacement + text[end:]
    return text


def _rewrite_module_graph(raw_files, mount_segments):
    """Resolve ES module graphs for every HTML entry, rewrite modules & HTML, and return final bytes."""
    js_specifiers = {}
    html_scanners = {}
    html_importmaps = {}
    html_raw_maps = {}

    for path, data in sorted(raw_files.items()):
        if path.suffix.lower() not in _HTML_SUFFIXES:
            continue
        try:
            text = data.decode('utf-8')
        except UnicodeDecodeError as error:
            raise ValueError(f'HTML asset is not valid UTF-8: {path.as_posix()}') from error
        scanner = _HtmlScanner(text)
        scanner.feed(text)
        scanner.close()
        html_scanners[path] = scanner
        raw_map = _parse_importmaps(path, scanner)
        html_raw_maps[path] = raw_map
        html_importmaps[path] = _ImportMap(raw_map, _full_url(path, mount_segments))

    def get_js_specifiers(mod_path):
        if mod_path not in js_specifiers:
            if mod_path.suffix.lower() not in _JS_SUFFIXES:
                js_specifiers[mod_path] = []
            else:
                try:
                    text = raw_files[mod_path].decode('utf-8')
                except UnicodeDecodeError as error:
                    raise ValueError(
                        f'JS module is not valid UTF-8: {mod_path.as_posix()}'
                    ) from error
                js_specifiers[mod_path] = parse_js_specifiers(text)
        return js_specifiers[mod_path]

    html_order = {}
    html_entry_targets = {}
    html_inline_targets = {}
    html_resolved_specs = {}
    module_occ_targets = {}
    module_edges = {}

    for html_path, scanner in sorted(html_scanners.items()):
        imap = html_importmaps[html_path]
        html_base = _full_url(html_path, mount_segments)
        roots = []
        entry_targets = {}
        inline_targets = {}
        resolved_specs = []

        for block in scanner.module_scripts:
            if block.src is not None:
                resolved_url = urllib.parse.urljoin(html_base, block.src)
                target = _url_to_path(resolved_url, mount_segments)
                if target is None or target not in raw_files:
                    raise ValueError(
                        f'unresolvable module specifier in {html_path.as_posix()}: {block.src!r}'
                    )
                entry_targets[block] = target
                roots.append(target)
            else:
                inline_edits = []
                for occ in parse_js_specifiers(block.body):
                    resolved_url, scope_key = imap.resolve(occ.specifier, html_base)
                    target = (
                        _url_to_path(resolved_url, mount_segments)
                        if resolved_url is not None
                        else None
                    )
                    if target is None or target not in raw_files:
                        raise ValueError(
                            f'unresolvable module specifier in {html_path.as_posix()}: '
                            f'{occ.specifier!r}'
                        )
                    inline_edits.append((occ, target))
                    resolved_specs.append((occ.specifier, scope_key, target))
                    roots.append(target)
                inline_targets[block] = inline_edits

        if not roots:
            continue

        visited = set()
        post_order = []

        def dfs(mod_path):
            if mod_path in visited:
                return
            visited.add(mod_path)
            mod_url = _full_url(mod_path, mount_segments)
            edges_for_mod = module_edges.setdefault(mod_path, set())
            occs_for_mod = module_occ_targets.setdefault(mod_path, {})
            for occ in get_js_specifiers(mod_path):
                resolved_url, scope_key = imap.resolve(occ.specifier, mod_url)
                target = (
                    _url_to_path(resolved_url, mount_segments)
                    if resolved_url is not None
                    else None
                )
                if target is None or target not in raw_files:
                    raise ValueError(
                        f'unresolvable module specifier in {mod_path.as_posix()}: {occ.specifier!r}'
                    )
                edges_for_mod.add(target)
                occs_for_mod.setdefault((occ.start, occ.end), set()).add(target)
                resolved_specs.append((occ.specifier, scope_key, target))
                dfs(target)
            post_order.append(mod_path)

        for root_mod in roots:
            dfs(root_mod)

        html_order[html_path] = tuple(post_order)
        html_entry_targets[html_path] = entry_targets
        html_inline_targets[html_path] = inline_targets
        html_resolved_specs[html_path] = resolved_specs

    final_bytes = dict(raw_files)
    rewritten_paths = set()
    aliases = {}
    fingerprinted_urls = {}

    reachable_modules = set(module_edges.keys())
    for order in html_order.values():
        reachable_modules.update(order)

    for scc in _tarjan_scc(reachable_modules, module_edges):
        scc_set = set(scc)
        is_cycle = len(scc) > 1 or any(m in module_edges.get(m, ()) for m in scc)

        partial_texts = {}
        for mod_path in sorted(scc):
            if mod_path.suffix.lower() not in _JS_SUFFIXES:
                continue
            source_text = raw_files[mod_path].decode('utf-8')
            edits = []
            ambiguous_dep_urls = []
            for (start, end), targets in module_occ_targets.get(mod_path, {}).items():
                if len(targets) == 1:
                    target = next(iter(targets))
                    if target in scc_set:
                        # In-SCC edge stays mapped via the HTML import map.
                        continue
                    edits.append((start, end, js_string_literal(fingerprinted_urls[target])))
                else:
                    for target in sorted(targets):
                        if target not in scc_set:
                            ambiguous_dep_urls.append(fingerprinted_urls[target])
            rewritten = _apply_replacements(source_text, edits)
            if ambiguous_dep_urls:
                dep_hash = hashlib.sha256('\0'.join(ambiguous_dep_urls).encode('utf-8')).hexdigest()[:8]
                rewritten = append_js_comment(rewritten, f'//# hirsel-deps={dep_hash}')
            partial_texts[mod_path] = rewritten

        scc_tag = None
        if is_cycle:
            hasher = hashlib.sha256()
            for member in sorted(scc):
                hasher.update(member.as_posix().encode('utf-8'))
                hasher.update(b'\0')
                body_bytes = (
                    partial_texts[member].encode('utf-8')
                    if member in partial_texts
                    else raw_files[member]
                )
                hasher.update(body_bytes)
                hasher.update(b'\0')
            scc_tag = hasher.hexdigest()[:8]

        for mod_path in sorted(scc):
            if mod_path in partial_texts:
                text = partial_texts[mod_path]
                if scc_tag is not None:
                    text = append_js_comment(text, f'//# hirsel-scc={scc_tag}')
                data = text.encode('utf-8')
            else:
                data = raw_files[mod_path]
            if data != raw_files[mod_path]:
                rewritten_paths.add(mod_path)
            final_bytes[mod_path] = data
            alias = fingerprint(mod_path, hashlib.sha256(data).hexdigest())
            aliases[mod_path] = alias
            fingerprinted_urls[mod_path] = _path_to_url(alias, mount_segments)

    graphs = {}
    for html_path, modules in sorted(html_order.items()):
        scanner = html_scanners[html_path]
        html_base = _full_url(html_path, mount_segments)
        module_set = set(modules)
        preload_urls = tuple(fingerprinted_urls[m] for m in modules)

        new_map = json.loads(json.dumps(html_raw_maps[html_path]))
        imports_section = new_map.setdefault('imports', {})
        for key, value in list(imports_section.items()):
            if isinstance(value, str):
                resolved = _url_to_path(urllib.parse.urljoin(html_base, value), mount_segments)
                if resolved in module_set:
                    imports_section[key] = fingerprinted_urls[resolved]
        for scope_key, scope_map in list(new_map.get('scopes', {}).items()):
            for key, value in list(scope_map.items()):
                if isinstance(value, str):
                    resolved = _url_to_path(urllib.parse.urljoin(html_base, value), mount_segments)
                    if resolved in module_set:
                        scope_map[key] = fingerprinted_urls[resolved]
            resolved_scope = _url_to_path(
                urllib.parse.urljoin(html_base, scope_key), mount_segments
            )
            if resolved_scope in module_set:
                new_map['scopes'][fingerprinted_urls[resolved_scope]] = dict(scope_map)

        for spec, scope_key, target in html_resolved_specs[html_path]:
            if scope_key is not None:
                scopes = new_map.setdefault('scopes', {})
                scopes.setdefault(scope_key, {})[spec] = fingerprinted_urls[target]
                resolved_scope = _url_to_path(
                    urllib.parse.urljoin(html_base, scope_key), mount_segments
                )
                if resolved_scope in module_set:
                    scopes.setdefault(fingerprinted_urls[resolved_scope], {})[spec] = (
                        fingerprinted_urls[target]
                    )
            elif not _is_url_like(spec):
                imports_section[spec] = fingerprinted_urls[target]

        for mod_path in modules:
            imports_section[_path_to_url(mod_path, mount_segments)] = fingerprinted_urls[mod_path]

        importmap_json = json.dumps(new_map, indent=2, sort_keys=True).replace('</', '<\\/')
        links_html = ''.join(
            f'<link rel="modulepreload" href="{html.escape(url, quote=True)}">\n'
            for url in preload_urls
        )

        edits = []
        for block, target in html_entry_targets[html_path].items():
            new_tag = _replace_attr(block.raw_tag, 'src', fingerprinted_urls[target])
            edits.append((block.tag_start, block.tag_start + len(block.raw_tag), new_tag))
        for block, inline_edits in html_inline_targets[html_path].items():
            for occ, target in inline_edits:
                edits.append((
                    block.body_start + occ.start,
                    block.body_start + occ.end,
                    js_string_literal(fingerprinted_urls[target]),
                ))
        for link in scanner.preloads:
            resolved = _url_to_path(urllib.parse.urljoin(html_base, link.href), mount_segments)
            if resolved in module_set:
                edits.append((link.tag_start, link.tag_end, ''))

        has_importmap = bool(scanner.importmaps)
        if has_importmap:
            first_map = scanner.importmaps[0]
            edits.append((first_map.body_start, first_map.body_end, importmap_json))
            for extra in scanner.importmaps[1:]:
                edits.append((extra.tag_start, extra.tag_end, ''))

        if scanner.head_close is not None:
            insert_at = scanner.head_close
        elif scanner.body_start is not None:
            insert_at = scanner.body_start
        elif scanner.html_tag_end is not None:
            insert_at = scanner.html_tag_end
        else:
            insert_at = 0

        if scanner.first_module_script is not None and scanner.first_module_script < insert_at:
            insert_at = scanner.first_module_script

        injection = ''
        if not has_importmap:
            injection += f'<script type="importmap">\n{importmap_json}\n</script>\n'
        injection += links_html
        if insert_at > 0 and scanner.source[insert_at - 1] != '\n':
            injection = '\n' + injection
        edits.append((insert_at, insert_at, injection))

        rewritten_html = _apply_replacements(scanner.source, edits)
        final_bytes[html_path] = rewritten_html.encode('utf-8')
        rewritten_paths.add(html_path)
        graphs[html_path] = HtmlGraph(
            modules=modules,
            preload_urls=preload_urls,
            import_map=new_map,
            injected_links_html=links_html,
        )

    return final_bytes, rewritten_paths, graphs


def _split_input_sidecars(all_files):
    """Separate compressible .gz sidecars matching gzip_sidecar() in the hirsel.ai/assets package."""
    assets = {}
    sidecars = {}
    for path, data in sorted(all_files.items()):
        name = path.as_posix()
        if name.endswith('.gz'):
            base = Path(name[:-3])
            if base in all_files and is_compressible(base):
                sidecars[base] = data
                continue
        assets[path] = data
    return assets, sidecars


def prepare_directory(src_dir, out_dir, *, mount='/', gzip_sidecars=False):
    """Rewrite ES module graphs from src_dir into out_dir for the hirsel.ai/assets package's assets.from_dir."""
    if not src_dir.is_dir():
        raise ValueError(f'source asset directory does not exist: {src_dir}')
    src_resolved = src_dir.resolve()
    out_resolved = out_dir.resolve()
    if out_resolved == src_resolved or src_resolved in out_resolved.parents:
        raise ValueError(f'output directory must be distinct from and outside source: {out_dir}')
    if out_dir.exists() and not out_dir.is_dir():
        raise ValueError(f'output path exists and is not a directory: {out_dir}')

    mount_segments = parse_mount(mount)

    all_files = {}
    for source in sorted(src_dir.rglob('*')):
        if source.is_symlink():
            raise ValueError(f'asset directory contains a symlink: {source.relative_to(src_dir)}')
        if not source.is_file():
            continue
        all_files[source.relative_to(src_dir)] = source.read_bytes()

    raw_assets, input_sidecars = _split_input_sidecars(all_files)
    final_bytes, rewritten_paths, graphs = _rewrite_module_graph(raw_assets, mount_segments)

    aliases = {}
    urls = {}
    for path in sorted(final_bytes):
        data = final_bytes[path]
        alias = fingerprint(path, hashlib.sha256(data).hexdigest())
        aliases[path] = alias
        for name in (path, alias):
            if name in urls and urls[name] != path:
                raise ValueError(f'asset URL collision: {name.as_posix()}')
            urls[name] = path

    gzip_outputs = {}
    if gzip_sidecars:
        for path in sorted(final_bytes):
            if is_compressible(path):
                gzip_outputs[Path(path.as_posix() + '.gz')] = gzip_bytes(final_bytes[path])
    else:
        for base, data in sorted(input_sidecars.items()):
            if base not in rewritten_paths:
                gzip_outputs[Path(base.as_posix() + '.gz')] = data

    out_dir.mkdir(parents=True, exist_ok=True)
    for path, data in sorted(final_bytes.items()):
        dest = out_dir / path
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(data)
    for gz_path, gz_data in sorted(gzip_outputs.items()):
        dest = out_dir / gz_path
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(gz_data)

    return PrepareResult(
        files=final_bytes,
        aliases=aliases,
        graphs=graphs,
        gzip_files=gzip_outputs,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source', type=Path, help='Source asset directory')
    parser.add_argument('output', type=Path, help='Output directory to prepare for assets.from_dir')
    parser.add_argument('--mount', default='/', help='URL mount prefix matching assets.from_dir (default: /)')
    parser.add_argument('--gzip', action='store_true',
                        help='Write deterministic .gz sidecars for compressible media types')
    options = parser.parse_args()
    try:
        prepare_directory(options.source, options.output, mount=options.mount, gzip_sidecars=options.gzip)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    return 0


if __name__ == '__main__':
    sys.exit(main())
