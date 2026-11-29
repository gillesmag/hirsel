import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {mkdtemp, writeFile, rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {pathToFileURL} from 'node:url';
import {promisify} from 'node:util';

const execute = promisify(execFile);

export async function openBrowser(origin) {
  const work = await mkdtemp(join(tmpdir(), 'checkbox-playwright-'));
  const session = `-s=checkbox-${process.pid}`;
  const run = async (...args) => {
    const {stdout} = await execute('playwright-cli', [session, ...args], {cwd: work});
    assert(!/^### Error/m.test(stdout), stdout);
    return stdout;
  };
  async function close() {
    try { await run('close'); }
    finally { await rm(work, {recursive: true, force: true}); }
  }
  try {
    await run('open', origin, '--browser=chromium');
  } catch (error) {
    await close().catch(() => {});
    throw error;
  }
  return {
    close,
    async check(callback, args = {}) {
      const code = join(work, 'check.js');
      await writeFile(code, `async page => { await (${callback})(page, ${JSON.stringify(args)}); return "CHECKBOX_PASS"; }`);
      assert.match(await run('run-code', '--filename=' + code), /### Result\s+"CHECKBOX_PASS"/);
    },
  };
}

// Box #4 is bit 3: the fourth box of the first grid row and pixel (3, 0) of the overview.
export async function boxClick(page, {observer: mirror = false}) {
  const observer = mirror ? await page.context().newPage() : page;
  await page.setViewportSize({width: 1200, height: 1100});
  if (mirror) await observer.goto(page.url());
  for (const active of new Set([page, observer])) {
    await active.locator('#status[data-state="live"]').waitFor();
  }
  const isChecked = () => {
    const probe = document.createElement('canvas').getContext('2d');
    probe.fillStyle = getComputedStyle(document.documentElement).getPropertyValue('--map-on').trim();
    probe.fillRect(0, 0, 1, 1);
    const on = probe.getImageData(0, 0, 1, 1).data;
    const pixel = document.getElementById('overview').getContext('2d').getImageData(3, 0, 1, 1).data;
    return [0, 1, 2].every(k => pixel[k] === on[k]);
  };
  if (await observer.evaluate(isChecked)) throw Error('box #4 should start unchecked');
  const {x, y} = await page.evaluate(() => {
    const style = getComputedStyle(document.getElementById('grid'));
    const metric = name => parseFloat(style.getPropertyValue(name));
    const cell = metric('--cell');
    return {x: metric('--gutter') + 3.5 * cell, y: metric('--pad') + cell / 2};
  });
  // Poll on a timer: a background tab may get no animation frames to poll on.
  const tick = observer.waitForFunction(isChecked, undefined, {polling: 25, timeout: 1000});
  await page.locator('#grid').click({position: {x, y}});
  await tick;
  await observer.locator('#count').getByText('1', {exact: true}).waitFor();
}

export async function overviewMatches(page, {bitmap}) {
  // Build the oracle from readback, with an independent byte/bit loop.
  await page.waitForFunction(expected => {
    const probe = document.createElement('canvas').getContext('2d');
    const color = name => {
      probe.fillStyle = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
      probe.fillRect(0, 0, 1, 1);
      return probe.getImageData(0, 0, 1, 1).data.slice(0, 3);
    };
    const on = color('--map-on');
    const off = color('--map-off');
    const rgba = document.getElementById('overview').getContext('2d').getImageData(0, 0, 1000, 1000).data;
    const bits = atob(expected);
    for (let offset = 0; offset < bits.length; offset++) {
      const mask = bits.charCodeAt(offset);
      for (let j = 0; j < 8; j++) {
        const at = (offset * 8 + j) * 4;
        const want = mask & (1 << j) ? on : off;
        if (rgba[at] !== want[0] || rgba[at + 1] !== want[1] || rgba[at + 2] !== want[2] ||
            rgba[at + 3] !== 255) return false;
      }
    }
    return true;
  }, bitmap, {polling: 25});
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [name, origin] = process.argv.slice(2);
  assert(['box_click', 'browser_ticks'].includes(name), `unknown law: ${name}`);
  const browser = await openBrowser(origin);
  try {
    await browser.check(boxClick, {observer: name === 'browser_ticks'});
    console.log(`PASS ${name}`);
  } finally {
    await browser.close();
  }
}
