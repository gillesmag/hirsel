#!/usr/bin/env python3
"""Run the generated Checkbox SDK laws in Node and Chromium."""

import argparse
import importlib.util
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
CHECKBOX = ROOT / 'core/programs/checkbox'
sys.path.insert(0, str(ROOT / 'tools/tests'))
from wire_process import stop_process

spec = importlib.util.spec_from_file_location('checkbox', CHECKBOX / 'qualify.py')
checkbox = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checkbox)


def missing_compute_kit(compiler, work):
    prefix = work / 'no-compute'
    prefix.mkdir()
    copy = prefix / compiler.name
    shutil.copy2(compiler, copy)
    for name in ('lib', 'hirsel-core-toolchain.json'):
        original = compiler.parent / name
        if original.exists():
            (prefix / name).symlink_to(original)
    out = work / 'compute-sdk'
    result = subprocess.run(
        [copy, 'sdk', 'ts', CHECKBOX.parent / 'checkbox_rules', '--target', 'wasm32-unknown-unknown',
         '--output', out], capture_output=True, text=True)
    if (result.returncode == 0 or str(prefix / 'compute') not in result.stderr
            or 'install a Hirsel toolchain with the wasm32 compute kit' not in result.stderr
            or out.exists()):
        raise AssertionError(f'expected an actionable missing-kit refusal: {result.stderr}')
    print('Missing wasm32 compute kit named its location and provider', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--compiler', type=Path, required=True)
    parser.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    parser.add_argument('--cc', type=Path, required=True)
    parser.add_argument('--playwright', type=Path, required=True,
                        help='path to the Playwright node package outside this checkout')
    parser.add_argument('--chrome', type=Path,
                        default=Path.home() / '.local/share/hirsel-browser/current/chrome')
    args = parser.parse_args()
    compiler = args.compiler.resolve()
    with tempfile.TemporaryDirectory(prefix='hirsel-sdk-events-') as directory:
        work = Path(directory)
        missing_compute_kit(compiler, work)
        with socket.socket() as listener:
            listener.bind(('127.0.0.1', 0))
            port = listener.getsockname()[1]
        listen = f'127.0.0.1:{port}'
        executable = checkbox.build(compiler, work,
                                    flags=('--runtime', args.runtime.resolve(), '--cc', args.cc.resolve()))
        sdk = checkbox.prepare_web(compiler, executable, work)
        other = sdk.with_name('other')
        subprocess.run([compiler, 'sdk', 'ts', executable, '--output', other,
                        '--set', f'place.n_place={checkbox.N_PLACE}'], check=True, cwd=work)
        (other / 'private.js').write_text('export default "not published";\n')
        entry = sdk / 'events.mjs'
        source = json.dumps((CHECKBOX / 'tests/events.mjs').as_uri())
        entry.write_text(f"""
import {{Client}} from '../client/live.js';
import {{MemoryStorage}} from '../client/memory.js';
import {{Frame}} from '../client/protocol/frame.js';
import {{signals}} from '../client/signals.js';
import {{bind, want, kind, stub}} from './entries.js';
import {{eventBatches}} from {source};
await eventBatches({{Client, MemoryStorage, Frame, bind, want, kind, stub, signals}});
console.log('SDK events and connection queue passed in Node');
""")
        subprocess.run(['node', entry], check=True, cwd=work)
        with subprocess.Popen(checkbox.command(executable, listen, []), cwd=work) as server:
            try:
                checkbox.wait_for_listener(server, listen)
                subprocess.run(['node', CHECKBOX / 'wire-laws.mjs', 'toggle_smoke',
                                f'http://{listen}/', sdk], check=True, cwd=work)
                browser_laws(args, listen)
            finally:
                stop_process(server)


def browser_laws(args, listen):
    browser = f"""
import assert from 'node:assert/strict';
import {{createRequire}} from 'node:module';
import {{readFile}} from 'node:fs/promises';
const require = createRequire(import.meta.url);
const {{chromium}} = require({json.dumps(str(args.playwright.resolve()))});
const browser = await chromium.launch({{
  executablePath: {json.dumps(str(args.chrome.absolute()))}, chromiumSandbox: true,
}});
try {{
  const base = 'http://{listen}';
  const page = await browser.newPage();
  await page.route(base + '/events.mjs', async route => route.fulfill({{
    contentType:'text/javascript', body:await readFile(process.argv[1], 'utf8'),
  }}));
  await page.goto(base + '/');
  const result = await page.evaluate(async () => {{
    await Promise.all([
      import('/sdk/client/live.js'), import('/sdk/client/memory.js'),
      import('/sdk/client/protocol/frame.js'), import('/sdk/client/signals.js'), import('/sdk/board/entries.js'),
    ]).then(async ([{{Client}}, {{MemoryStorage}}, {{Frame}}, {{signals}}, {{bind, want, kind, stub}}]) => {{
      const {{eventBatches}} = await import('/events.mjs');
      await eventBatches({{Client, MemoryStorage, Frame, bind, want, kind, stub, signals}});
    }});
    const [board, other] = await Promise.all([import('/sdk/board/place.js'), import('/sdk/other/place.js')]);
    const refusal = async (path, options) => {{
      try {{ const place = await board.openPlace(path, options); await place.close(); return 'Accepted'; }}
      catch (error) {{ return error.code; }}
    }};
    const options = {{profile:'dev', credential: async () => new Uint8Array(16).fill(51)}};
    const [first, second] = await Promise.all([board.openPlace('/hirsel', options), other.openPlace('/hirsel', options)]);
    try {{
      const [a, b] = await Promise.all([first.call.modules.main.entries.toggle(123), second.call.modules.main.entries.toggle(124)]);
      return {{
        a, b,
        production: await refusal('/hirsel', {{credential: options.credential}}),
        crossOrigin: await refusal('http://localhost:{listen.rsplit(':', 1)[1]}/hirsel', options),
        privateFile: (await fetch('/sdk/other/private.js')).status,
        liveModules: performance.getEntriesByType('resource')
          .map(entry => new URL(entry.name).pathname).filter(path => path.endsWith('/client/live.js')),
      }};
    }} finally {{
      await Promise.all([first.close(), second.close()]);
    }}
  }});
  const toggled = {{tag:'Returned', value:{{tag:'Ok', value:true}}}};
  assert.deepEqual(result, {{a:toggled, b:toggled, production:'InvalidPlaceOrigin',
    crossOrigin:'InvalidPlaceOrigin', privateFile:404, liveModules:['/sdk/client/live.js']}});
  console.log('SDK events, loopback profile and shared manifest routes passed in Chromium');
}} finally {{
  await browser.close();
}}
"""
    subprocess.run(['node', '--input-type=module', '--eval', browser, CHECKBOX / 'tests/events.mjs'],
                   check=True, cwd=ROOT)


if __name__ == '__main__':
    main()
