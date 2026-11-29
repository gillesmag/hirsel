#!/usr/bin/env python3
"""Run E6's generated Checkbox SDK against the same wire transcript in Node and Chromium."""

import argparse
import importlib.util
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
CHECKBOX = ROOT / 'core/programs/checkbox'
sys.path.insert(0, str(ROOT / 'tools/tests'))
from wire_process import stop_process

spec = importlib.util.spec_from_file_location('checkbox', CHECKBOX / 'run.py')
checkbox = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checkbox)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--compiler', type=Path, required=True)
    parser.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    parser.add_argument('--cc', type=Path, required=True)
    parser.add_argument('--playwright', type=Path, required=True,
                        help='path to the Playwright node package outside this checkout')
    args = parser.parse_args()
    compiler = args.compiler.resolve()
    with tempfile.TemporaryDirectory(prefix='hirsel-sdk-events-') as directory:
        work = Path(directory)
        web = work / 'web'
        web.mkdir()
        with socket.socket() as listener:
            listener.bind(('127.0.0.1', 0))
            port = listener.getsockname()[1]
        listen = f'127.0.0.1:{port}'
        executable = checkbox.build(compiler, work, web, listen,
                                    flags=('--runtime', args.runtime.resolve(), '--cc', args.cc.resolve()))
        subprocess.run([compiler, 'sdk', 'ts', executable, '--output', web,
                        '--set', f'place.n_place={checkbox.N_PLACE}'], check=True, cwd=work)
        entry = web / 'test.mjs'
        source = json.dumps(str(CHECKBOX / 'tests/events.mjs'))
        entry.write_text(f"""
import {{Client}} from {json.dumps(str(ROOT / 'sdk/client/live.ts'))};
import {{MemoryStorage}} from {json.dumps(str(ROOT / 'sdk/client/memory.ts'))};
import {{Frame}} from {json.dumps(str(ROOT / 'sdk/client/protocol/frame.js'))};
import {{signals}} from {json.dumps(str(ROOT / 'sdk/client/signals.ts'))};
import {{bind, want, kind}} from './entries.js';
import {{eventBatches}} from {source};
export function run() {{ return eventBatches({{Client, MemoryStorage, Frame, bind, want, kind, signals}}); }}
""")
        bundle = work / 'events.mjs'
        subprocess.run(['npm', 'exec', '--yes', '--package=esbuild@0.25.12', '--', 'esbuild',
                        entry, '--bundle', '--format=esm', f'--outfile={bundle}'], check=True, cwd=work)
        subprocess.run(['node', '--input-type=module', '--eval',
                        'const {run} = await import(process.argv[1]); await run(); console.log("E6 Node passed");',
                        bundle], check=True, cwd=work)
        browser = f"""
import {{createRequire}} from 'node:module';
import {{readFile}} from 'node:fs/promises';
const require = createRequire(import.meta.url);
const {{chromium}} = require({json.dumps(str(args.playwright.resolve()))});
const browser = await chromium.launch();
try {{
  const page = await browser.newPage();
  const source = await readFile(process.argv[1], 'utf8');
  await page.route('https://e6.test/', route => route.fulfill({{contentType:'text/html', body:'<!doctype html>'}}));
  await page.route('https://e6.test/events.mjs', route => route.fulfill({{contentType:'text/javascript', body:source}}));
  await page.goto('https://e6.test/');
  await page.evaluate(async () => {{ const {{run}} = await import('/events.mjs'); await run(); }});
  console.log('E6 Chromium passed');
}} finally {{
  await browser.close();
}}
"""
        subprocess.run(['node', '--input-type=module', '--eval', browser, bundle], check=True, cwd=work)
        with subprocess.Popen(checkbox.command(executable, listen, []), cwd=work) as server:
            try:
                checkbox.wait_for_listener(server, listen)
                subprocess.run(['node', CHECKBOX / 'wire-laws.mjs', 'toggle_smoke',
                                f'http://{listen}/', web], check=True, cwd=work)
            finally:
                stop_process(server)


if __name__ == '__main__':
    main()
