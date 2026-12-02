#!/usr/bin/env python3
"""Generate a neutral 168-ES-module web fixture for the Edge Front latency gate (E-latency).

The fixture is a deterministic 6-level ES module DAG (1 entry + 6 layer-1 + 21 layer-2 +
42 layer-3 + 56 layer-4 + 42 layer-5 = 168 modules) wired through a standard browser
import map and `<script type="module">`. Every module exports a pure contribution to a
deterministic 32-bit FNV-1a checksum so a browser run proves all 168 modules downloaded,
decoded, linked, and executed before signaling `window.__esmBenchReady`.

Preparing the directory with `core/tools/http_assets.py` (A1) rewrites the import map and
static imports to immutable fingerprinted aliases, injects all 168 `<link rel="modulepreload">`
tags in dependency order into `index.html`, and generates deterministic `.gz` sidecars.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import json
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'core/tools'))
import http_assets  # noqa: E402

MODULE_COUNT = 168
LAYERS = (
    ('entry', 1),
    ('shell', 6),
    ('panel', 21),
    ('widget', 42),
    ('helper', 56),
    ('util', 42),
)
assert sum(count for _, count in LAYERS) == MODULE_COUNT

FNV_OFFSET = 0x811C9DC5
FNV_PRIME = 0x01000193


@dataclass(frozen=True)
class FixtureSummary:
    raw_dir: Path
    prepared_dir: Path | None
    module_count: int
    depth: int
    expected_checksum: int
    raw_total_bytes: int
    prepared_total_bytes: int
    prepared_gzip_bytes: int
    preload_count: int


def _fnv1a_step(acc: int, value: int) -> int:
    acc ^= value & 0xFFFFFFFF
    return (acc * FNV_PRIME) & 0xFFFFFFFF


def _module_spec(layer_name: str, index: int) -> tuple[str, str]:
    """Return (bare specifier, relative posix path) for one module."""
    if layer_name == 'entry':
        return '@bench/entry', 'modules/entry.js'
    return f'@bench/{layer_name}/{index:02d}', f'modules/{layer_name}/m{index:02d}.js'


def _children_for(layer_idx: int, index: int) -> list[tuple[str, int]]:
    """Deterministic DAG fan-out ensuring every module in layers 1..5 is reachable."""
    if layer_idx + 1 >= len(LAYERS):
        return []
    next_name, next_count = LAYERS[layer_idx + 1]
    _, cur_count = LAYERS[layer_idx]
    # Guarantee full reachability by partitioning the next layer cleanly across parents,
    # plus 2 deterministic cross-edges per node to mirror realistic shared module graphs.
    children: list[int] = []
    for child in range(next_count):
        if child % cur_count == index:
            children.append(child)
    if next_count > 1:
        for offset in (1, 3):
            extra = (index * 5 + offset) % next_count
            if extra not in children:
                children.append(extra)
    return [(next_name, child) for child in sorted(children)]


def _payload_table(module_id: int) -> str:
    """Realistic compressible JS body (~1.8 KiB per module, ~300 KiB total across 168 modules)."""
    rows = []
    for row in range(16):
        code = (module_id * 131 + row * 17 + 23) & 0xFFFF
        rows.append(
            f'  {{ id: {module_id * 100 + row}, key: "item_{module_id:03d}_{row:02d}", '
            f'weight: {code}, tag: "layer_{module_id % 6}_slot_{row % 4}" }}'
        )
    return 'const RECORDS = [\n' + ',\n'.join(rows) + '\n];\n'


def generate_raw_fixture(raw_dir: Path) -> tuple[int, int]:
    """Write the neutral 168-module raw fixture into `raw_dir`.

    Returns `(expected_checksum, raw_total_bytes)`.
    """
    raw_dir.mkdir(parents=True, exist_ok=True)
    import_map: dict[str, str] = {}
    module_ids: dict[tuple[str, int], int] = {}
    seq = 0
    for layer_name, count in LAYERS:
        for idx in range(count):
            spec, rel_path = _module_spec(layer_name, idx)
            import_map[spec] = '/' + rel_path
            module_ids[(layer_name, idx)] = seq
            seq += 1

    # Compute the expected bottom-up checksum matching the generated JS exactly.
    memo: dict[tuple[str, int], int] = {}

    def eval_checksum(layer_idx: int, idx: int) -> int:
        key = (LAYERS[layer_idx][0], idx)
        if key in memo:
            return memo[key]
        mid = module_ids[key]
        acc = _fnv1a_step(FNV_OFFSET, mid + 1)
        for row in range(16):
            acc = _fnv1a_step(acc, (mid * 131 + row * 17 + 23) & 0xFFFF)
        for child_layer, child_idx in _children_for(layer_idx, idx):
            acc = _fnv1a_step(acc, eval_checksum(layer_idx + 1, child_idx))
        memo[key] = acc
        return acc

    expected_checksum = eval_checksum(0, 0)
    total_bytes = 0

    for layer_idx, (layer_name, count) in enumerate(LAYERS):
        for idx in range(count):
            mid = module_ids[(layer_name, idx)]
            _, rel_path = _module_spec(layer_name, idx)
            children = _children_for(layer_idx, idx)
            lines = [f'// Synthetic benchmark module {mid:03d} ({layer_name}/{idx:02d}).']
            for c_pos, (c_layer, c_idx) in enumerate(children):
                c_spec, _ = _module_spec(c_layer, c_idx)
                lines.append(f'import {{ compute as child{c_pos} }} from "{c_spec}";')
            if children:
                lines.append('')
            lines.append(_payload_table(mid).rstrip('\n'))
            lines.extend([
                'let cached = null;',
                'export function compute() {',
                '  if (cached !== null) return cached;',
                f'  let acc = ({FNV_OFFSET} ^ {mid + 1}) >>> 0;',
                f'  acc = Math.imul(acc, {FNV_PRIME}) >>> 0;',
                '  for (let i = 0; i < RECORDS.length; i++) {',
                '    acc = (acc ^ RECORDS[i].weight) >>> 0;',
                f'    acc = Math.imul(acc, {FNV_PRIME}) >>> 0;',
                '  }',
            ])
            for c_pos in range(len(children)):
                lines.append(f'  acc = (acc ^ child{c_pos}()) >>> 0;')
                lines.append(f'  acc = Math.imul(acc, {FNV_PRIME}) >>> 0;')
            lines.extend([
                '  cached = acc;',
                '  return acc;',
                '}',
            ])
            if layer_name == 'entry':
                lines.extend([
                    '',
                    'export function boot() {',
                    '  const checksum = compute();',
                    '  const result = {',
                    f'    moduleCount: {MODULE_COUNT},',
                    f'    depth: {len(LAYERS)},',
                    '    checksum,',
                    '    readyMs: performance.now(),',
                    '  };',
                    '  window.__esmBenchReady = result;',
                    '  const el = document.getElementById("status");',
                    '  if (el) el.textContent = JSON.stringify(result);',
                    '  return result;',
                    '}',
                ])
            body = '\n'.join(lines) + '\n'
            dest = raw_dir / rel_path
            dest.parent.mkdir(parents=True, exist_ok=True)
            encoded = body.encode('utf-8')
            dest.write_bytes(encoded)
            total_bytes += len(encoded)

    importmap_json = json.dumps({'imports': import_map}, indent=2)
    index_html = (
        '<!doctype html>\n'
        '<html lang="en">\n'
        '<head>\n'
        '  <meta charset="utf-8">\n'
        '  <title>ESM 168-Module Latency Fixture</title>\n'
        '  <script type="importmap">\n'
        f'{importmap_json}\n'
        '  </script>\n'
        '</head>\n'
        '<body>\n'
        '  <pre id="status">loading</pre>\n'
        '  <script type="module">\n'
        '    import { boot } from "@bench/entry";\n'
        '    boot();\n'
        '  </script>\n'
        '</body>\n'
        '</html>\n'
    ).encode('utf-8')
    (raw_dir / 'index.html').write_bytes(index_html)
    total_bytes += len(index_html)
    return expected_checksum, total_bytes


def build_fixture(base_dir: Path, *, prepare: bool = True) -> FixtureSummary:
    """Create the raw 168-module fixture and optionally prepare it with A1 `http_assets.py`."""
    raw_dir = base_dir / 'raw'
    expected_checksum, raw_total = generate_raw_fixture(raw_dir)
    if not prepare:
        return FixtureSummary(
            raw_dir=raw_dir,
            prepared_dir=None,
            module_count=MODULE_COUNT,
            depth=len(LAYERS),
            expected_checksum=expected_checksum,
            raw_total_bytes=raw_total,
            prepared_total_bytes=raw_total,
            prepared_gzip_bytes=0,
            preload_count=0,
        )
    prepared_dir = base_dir / 'dist'
    result = http_assets.prepare_directory(raw_dir, prepared_dir, mount='/', gzip_sidecars=True)
    graph = result.graphs.get(Path('index.html'))
    if graph is None:
        raise RuntimeError('http_assets.py did not produce a module graph for index.html')
    if len(graph.modules) != MODULE_COUNT:
        raise RuntimeError(f'expected {MODULE_COUNT} prepared modules, got {len(graph.modules)}')
    if len(graph.preload_urls) != MODULE_COUNT:
        raise RuntimeError(f'expected {MODULE_COUNT} modulepreload links, got {len(graph.preload_urls)}')
    prepared_total = sum(len(data) for data in result.files.values())
    prepared_gzip = sum(len(data) for data in result.gzip_files.values())
    return FixtureSummary(
        raw_dir=raw_dir,
        prepared_dir=prepared_dir,
        module_count=MODULE_COUNT,
        depth=len(LAYERS),
        expected_checksum=expected_checksum,
        raw_total_bytes=raw_total,
        prepared_total_bytes=prepared_total,
        prepared_gzip_bytes=prepared_gzip,
        preload_count=len(graph.preload_urls),
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path, help='Directory in which to write raw/ and dist/')
    parser.add_argument('--raw-only', action='store_true', help='Skip A1 http_assets.py preparation')
    args = parser.parse_args()
    summary = build_fixture(args.output, prepare=not args.raw_only)
    print(json.dumps({
        'raw_dir': str(summary.raw_dir),
        'prepared_dir': str(summary.prepared_dir) if summary.prepared_dir else None,
        'module_count': summary.module_count,
        'depth': summary.depth,
        'expected_checksum': summary.expected_checksum,
        'raw_total_bytes': summary.raw_total_bytes,
        'prepared_total_bytes': summary.prepared_total_bytes,
        'prepared_gzip_bytes': summary.prepared_gzip_bytes,
        'preload_count': summary.preload_count,
    }, indent=2))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
