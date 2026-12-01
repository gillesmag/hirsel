import {Client} from './sdk/client/live.js';
import {BrowserStorage} from './sdk/client/durable-browser.js';
import {signals} from './sdk/client/signals.js';
import {bind, identity, kind, stub, want} from './sdk/board/entries.js';

// The Place stores the board as rows of 64 bytes, 512 boxes each, bit i & 7 of byte i >> 3.
const TOTAL = 1_000_000;
const CHUNK = 64;
const MAP = 1000;
const OWN_MS = 260;
const REMOTE_MS = 1100;
const BLIP_MS = 1600;

const $ = id => document.getElementById(id);
const scroller = $('scroller');
const grid = $('grid');
const spacer = $('spacer');
const overview = $('overview');
const overlay = $('overlay');
const mapBox = $('map');
const status = $('status');
const counter = $('count');
const note = $('note');
const feed = $('feed');
const announce = $('announce');
const jumpForm = $('jump');
const jumpInput = $('jump-to');
const themeButton = $('theme');

const ctx = grid.getContext('2d');
const mapCtx = overview.getContext('2d', {alpha: false, willReadFrequently: true});
const overlayCtx = overlay.getContext('2d');
const mapImage = mapCtx.createImageData(MAP, MAP);
const fmt = n => n.toLocaleString('en-US');
const reduced = matchMedia('(prefers-reduced-motion: reduce)');

const bits = new Uint8Array(TOTAL / 8);
const empty = new Uint8Array(CHUNK);
const flips = new Map();
const blips = [];
const mine = new Map();
let count = 0;
let ready = false;
let focus = 0;
let keyboard = false;
let hover = -1;
let ping = 0;
let frame = 0;
let mapDirty = [MAP, -1];
let layout;
let theme;

const checked = i => (bits[i >> 3] >> (i & 7)) & 1;
const isMine = i => (mine.get(i) ?? 0) > performance.now();

// Theme: tokens live in CSS; the canvases read them back.
const probe = document.createElement('canvas').getContext('2d', {willReadFrequently: true});
function rgb(color) {
  probe.clearRect(0, 0, 1, 1);
  probe.fillStyle = color;
  probe.fillRect(0, 0, 1, 1);
  return probe.getImageData(0, 0, 1, 1).data.slice(0, 3);
}

function readTheme() {
  const style = getComputedStyle(document.documentElement);
  const token = name => style.getPropertyValue('--' + name).trim();
  theme = Object.fromEntries(['paper', 'ink', 'ink-soft', 'rule', 'face', 'edge', 'edge-hover', 'lip',
    'check', 'mark', 'remote', 'focus', 'mono'].map(name => [name, token(name)]));
  theme.on = rgb(token('map-on'));
  theme.off = rgb(token('map-off'));
}

const modes = ['system', 'light', 'dark'];
const icons = {
  system: '<circle cx="12" cy="12" r="8.5"/><path d="M12 3.5v17a8.5 8.5 0 0 0 0-17z" fill="currentColor" stroke="none"/>',
  light: '<circle cx="12" cy="12" r="4.2"/><path d="M12 2.8v2.4M12 18.8v2.4M2.8 12h2.4M18.8 12h2.4M5.5 5.5l1.7 1.7M16.8 16.8l1.7 1.7M5.5 18.5l1.7-1.7M16.8 7.2l1.7-1.7"/>',
  dark: '<path d="M19.5 14.6A8 8 0 0 1 9.4 4.5a8 8 0 1 0 10.1 10.1z"/>',
};
let mode = 'system';
try { mode = modes.includes(localStorage.getItem('checkbox-theme')) ? localStorage.getItem('checkbox-theme') : 'system'; } catch {}

function applyTheme() {
  if (mode === 'system') delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = mode;
  themeButton.querySelector('svg').innerHTML = icons[mode];
  themeButton.setAttribute('aria-label', `Colour theme: ${mode}`);
  readTheme();
  paintMap();
  if (layout) showFocus();
  schedule();
}
themeButton.addEventListener('click', () => {
  mode = modes[(modes.indexOf(mode) + 1) % modes.length];
  try { localStorage.setItem('checkbox-theme', mode); } catch {}
  applyTheme();
});
matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => mode === 'system' && applyTheme());

// Layout: as many columns of at least --cell as fit, rounded down to a multiple of five so rows
// start at round numbers, then widened to fill the board. Only the visible rows are drawn, onto
// one sticky canvas. The canvas publishes the cell and column count it drew with.
function measure() {
  const style = getComputedStyle(scroller);
  const base = parseFloat(style.getPropertyValue('--cell'));
  const gutter = parseFloat(style.getPropertyValue('--gutter'));
  const pad = parseFloat(style.getPropertyValue('--pad'));
  const width = scroller.clientWidth;
  const height = scroller.clientHeight;
  let cols = Math.max(1, Math.floor((width - gutter - pad) / base));
  if (cols >= 10) cols -= cols % 5;
  const cell = Math.max(1, Math.min(Math.round(base * 1.3), Math.floor((width - gutter - pad) / cols)));
  grid.style.setProperty('--cols', cols);
  grid.style.setProperty('--cell', `${cell}px`);
  const rows = Math.ceil(TOTAL / cols);
  const dpr = window.devicePixelRatio || 1;
  const anchor = layout ? firstVisible() : 0;
  layout = {cell, gutter, pad, width, height, cols, rows, dpr};
  grid.style.height = `${height}px`;
  grid.width = Math.round(width * dpr);
  grid.height = Math.round(height * dpr);
  spacer.style.height = `${Math.max(0, pad * 2 + rows * cell - height)}px`;
  scroller.scrollTop = anchor ? pad + Math.floor(anchor / cols) * cell : 0;
  const side = mapBox.clientWidth;
  overlay.width = Math.round(side * dpr);
  overlay.height = Math.round(side * dpr);
  schedule();
}

function visibleRows() {
  const {cell, pad, height, rows} = layout;
  const top = scroller.scrollTop;
  return [Math.max(0, Math.floor((top - pad) / cell)), Math.min(rows - 1, Math.floor((top + height - pad - 1) / cell))];
}
const firstVisible = () => visibleRows()[0] * layout.cols;

function boxAt(clientX, clientY) {
  const {cell, gutter, pad, cols} = layout;
  const rect = grid.getBoundingClientRect();
  const col = Math.floor((clientX - rect.left - gutter) / cell);
  const row = Math.floor((clientY - rect.top + scroller.scrollTop - pad) / cell);
  const index = row * cols + col;
  return col >= 0 && col < cols && row >= 0 && index < TOTAL ? index : -1;
}

function reveal(index, center) {
  const {cell, pad, height, cols} = layout;
  const top = pad + Math.floor(index / cols) * cell;
  if (center) scroller.scrollTop = top - (height - cell) / 2;
  else if (top < scroller.scrollTop + pad) scroller.scrollTop = top - pad;
  else if (top + cell > scroller.scrollTop + height - pad) scroller.scrollTop = top + cell - height + pad;
}

// Drawing.
function schedule() {
  if (!frame && layout) frame = requestAnimationFrame(draw);
}

function boxPath(path, x, y, s) {
  path.roundRect(x, y, s, s, s * 0.24);
}

function tick(path, x, y, s, progress = 1) {
  const a = [x + s * 0.26, y + s * 0.53];
  const b = [x + s * 0.43, y + s * 0.7];
  const c = [x + s * 0.76, y + s * 0.33];
  const first = Math.hypot(b[0] - a[0], b[1] - a[1]);
  const second = Math.hypot(c[0] - b[0], c[1] - b[1]);
  let reach = progress * (first + second);
  path.moveTo(...a);
  if (reach <= first) {
    path.lineTo(a[0] + (b[0] - a[0]) * reach / first, a[1] + (b[1] - a[1]) * reach / first);
    return;
  }
  path.lineTo(...b);
  reach -= first;
  path.lineTo(b[0] + (c[0] - b[0]) * reach / second, b[1] + (c[1] - b[1]) * reach / second);
}

function draw(now) {
  frame = 0;
  const {cell, gutter, pad, width, height, cols, dpr} = layout;
  const top = scroller.scrollTop;
  const [r0, r1] = visibleRows();
  const size = Math.round(cell * 0.72);
  const inset = (cell - size) / 2;
  const line = Math.max(1.25, size * 0.06);
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.fillStyle = theme.paper;
  ctx.fillRect(0, 0, width, height);

  ctx.font = `500 10.5px ${theme.mono}`;
  ctx.textAlign = 'right';
  ctx.textBaseline = 'middle';
  for (let row = r0; row <= r1; row++) {
    const first = row * cols;
    ctx.fillStyle = first % (cols * 10) === 0 ? theme.ink : theme['ink-soft'];
    ctx.fillText(fmt(first + 1), gutter - 12, pad + row * cell - top + cell / 2 + 0.5);
  }
  ctx.fillStyle = theme.rule;
  ctx.fillRect(gutter - 5, 0, 1, height);

  const lips = new Path2D();
  const faces = new Path2D();
  const fills = new Path2D();
  const ticks = new Path2D();
  const special = [];
  for (let row = r0; row <= r1; row++) {
    const y = pad + row * cell - top + inset;
    const end = Math.min(TOTAL, (row + 1) * cols);
    for (let i = row * cols, x = gutter + inset; i < end; i++, x += cell) {
      if (flips.has(i) || i === hover) { special.push([i, x, y]); continue; }
      if (checked(i)) {
        boxPath(fills, x, y + 1, size);
        tick(ticks, x, y + 1, size);
      } else {
        boxPath(lips, x, y + 1.5, size);
        boxPath(faces, x, y, size);
      }
    }
  }
  ctx.lineWidth = line;
  ctx.fillStyle = theme.lip;
  ctx.fill(lips);
  ctx.fillStyle = theme.face;
  ctx.fill(faces);
  ctx.strokeStyle = theme.edge;
  ctx.stroke(faces);
  ctx.fillStyle = theme.check;
  ctx.fill(fills);
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  ctx.lineWidth = size * 0.135;
  ctx.strokeStyle = theme.mark;
  ctx.stroke(ticks);

  let busy = false;
  for (const [i, x, y] of special) {
    const flip = flips.get(i);
    const on = checked(i);
    const age = flip ? now - flip.at : Infinity;
    const press = flip && age < OWN_MS ? Math.sin(Math.PI * Math.min(1, age / OWN_MS)) : 0;
    const s = size * (1 - 0.16 * press);
    const bx = x + (size - s) / 2;
    const by = y + (size - s) / 2 + (on ? 1 : 0);
    const shape = new Path2D();
    boxPath(shape, bx, by, s);
    if (!on) {
      const lip = new Path2D();
      boxPath(lip, bx, by + 1.5, s);
      ctx.fillStyle = theme.lip;
      ctx.fill(lip);
    }
    ctx.fillStyle = theme.face;
    ctx.fill(shape);
    const fade = flip && !flip.on && age < OWN_MS ? 1 - age / OWN_MS : 0;
    if (on || fade) {
      ctx.globalAlpha = on ? 1 : fade;
      ctx.fillStyle = theme.check;
      ctx.fill(shape);
      ctx.globalAlpha = 1;
    }
    if (!on) {
      ctx.lineWidth = line;
      ctx.strokeStyle = i === hover ? theme['edge-hover'] : theme.edge;
      ctx.stroke(shape);
    }
    if (on) {
      const mark = new Path2D();
      // The stroke starts a third drawn so even the first frame reads as a check.
      tick(mark, bx, by, s, flip ? 0.35 + 0.65 * (1 - (1 - Math.min(1, age / (OWN_MS * 0.8))) ** 2) : 1);
      ctx.lineWidth = s * 0.135;
      ctx.strokeStyle = theme.mark;
      ctx.stroke(mark);
    } else if (i === hover) {
      const mark = new Path2D();
      tick(mark, bx, by, s);
      ctx.globalAlpha = 0.22;
      ctx.lineWidth = s * 0.135;
      ctx.strokeStyle = theme.check;
      ctx.stroke(mark);
      ctx.globalAlpha = 1;
    }
    if (flip?.remote && age < REMOTE_MS) {
      const q = age / REMOTE_MS;
      const ring = new Path2D();
      const grow = 2 + 7 * q;
      ring.roundRect(x - grow, y - grow, size + grow * 2, size + grow * 2, size * 0.3 + grow);
      ctx.globalAlpha = (1 - q) ** 1.6;
      ctx.lineWidth = 2;
      ctx.strokeStyle = theme.remote;
      ctx.stroke(ring);
      ctx.globalAlpha = 1;
    }
    if (flip) {
      if (age < (flip.remote ? REMOTE_MS : OWN_MS)) busy = true;
      else flips.delete(i);
    }
  }

  const row = Math.floor(focus / cols);
  if (keyboard && document.activeElement === scroller && row >= r0 && row <= r1) {
    const x = gutter + (focus % cols) * cell + inset;
    const y = pad + row * cell - top + inset + (checked(focus) ? 1 : 0);
    const ring = new Path2D();
    ring.roundRect(x - 4, y - 4, size + 8, size + 8, size * 0.3 + 3);
    ctx.lineWidth = 2;
    ctx.strokeStyle = theme.focus;
    ctx.stroke(ring);
    const age = now - ping;
    if (age < 700) {
      const q = age / 700;
      const wave = new Path2D();
      const grow = 4 + 14 * q;
      wave.roundRect(x - grow, y - grow, size + grow * 2, size + grow * 2, size * 0.3 + grow);
      ctx.globalAlpha = 1 - q;
      ctx.stroke(wave);
      ctx.globalAlpha = 1;
      busy = true;
    }
  }

  for (const [i, flip] of flips) {
    if (now - flip.at > REMOTE_MS) flips.delete(i);
  }
  flushMap();
  busy = drawOverlay(now, r0, r1) || busy;
  if (busy) schedule();
}

// Overview: one pixel per box, 1000 boxes a row.
function setPixel(i, on) {
  const colour = on ? theme.on : theme.off;
  mapImage.data[i * 4] = colour[0];
  mapImage.data[i * 4 + 1] = colour[1];
  mapImage.data[i * 4 + 2] = colour[2];
}

function paintMap() {
  for (let i = 0; i < TOTAL; i++) {
    setPixel(i, checked(i));
    mapImage.data[i * 4 + 3] = 255;
  }
  mapDirty = [0, MAP - 1];
}

function flushMap() {
  const [first, last] = mapDirty;
  if (first > last) return;
  mapCtx.putImageData(mapImage, 0, 0, 0, first, MAP, last - first + 1);
  mapDirty = [MAP, -1];
}

function drawOverlay(now, r0, r1) {
  const {cols, dpr} = layout;
  const side = overlay.width / dpr;
  const scale = side / MAP;
  overlayCtx.setTransform(dpr, 0, 0, dpr, 0, 0);
  overlayCtx.clearRect(0, 0, side, side);
  const first = r0 * cols;
  const last = Math.min(TOTAL - 1, (r1 + 1) * cols - 1);
  const y0 = Math.floor(first / MAP) * scale;
  const y1 = Math.max(y0 + 2, (Math.floor(last / MAP) + 1) * scale);
  // "You are here": a band at least 6px tall, kept inside the map.
  const top = Math.max(1, Math.min(side - 7, y0 - 2));
  const height = Math.min(side - 1 - top, Math.max(6, y1 - y0 + 4));
  overlayCtx.fillStyle = theme.ink;
  overlayCtx.globalAlpha = 0.12;
  overlayCtx.fillRect(0, top, side, height);
  overlayCtx.globalAlpha = 1;
  overlayCtx.strokeStyle = theme.ink;
  overlayCtx.lineWidth = 1.5;
  overlayCtx.strokeRect(0.75, top, side - 1.5, height);
  $('map-range').textContent = `#${fmt(first + 1)} – #${fmt(last + 1)}`;

  let busy = false;
  for (let k = blips.length - 1; k >= 0; k--) {
    const {i, at, remote} = blips[k];
    const q = (now - at) / BLIP_MS;
    if (q >= 1) { blips.splice(k, 1); continue; }
    busy = true;
    overlayCtx.globalAlpha = (1 - q) ** 1.4;
    overlayCtx.strokeStyle = remote ? theme.remote : theme.check;
    overlayCtx.lineWidth = 1.5;
    overlayCtx.beginPath();
    overlayCtx.arc((i % MAP + 0.5) * scale, (Math.floor(i / MAP) + 0.5) * scale, 2 + 8 * q, 0, Math.PI * 2);
    overlayCtx.stroke();
  }
  overlayCtx.globalAlpha = 1;
  return busy;
}

// Board state.
function noteFlip(i, on) {
  if (!ready || reduced.matches) return;
  const now = performance.now();
  const remote = !isMine(i);
  const [r0, r1] = visibleRows();
  const row = Math.floor(i / layout.cols);
  if (row >= r0 && row <= r1) flips.set(i, {at: now, on, remote});
  if (blips.length < 64) blips.push({i, at: now, remote});
}

function updateChunk(start, bytes) {
  for (let offset = 0; offset < CHUNK && start + offset < bits.length; offset++) {
    const at = start + offset;
    const changed = bits[at] ^ bytes[offset];
    if (!changed) continue;
    for (let shift = 0; shift < 8; shift++) {
      if (!((changed >> shift) & 1)) continue;
      const i = at * 8 + shift;
      const on = (bytes[offset] >> shift) & 1;
      count += on ? 1 : -1;
      setPixel(i, on);
      noteFlip(i, on);
    }
    bits[at] = bytes[offset];
    const row = Math.floor(at * 8 / MAP);
    mapDirty = [Math.min(mapDirty[0], row), Math.max(mapDirty[1], Math.floor((at * 8 + 7) / MAP))];
  }
}

function setStatus(state, text) {
  status.dataset.state = state;
  status.textContent = text;
}

function onChange(_, {invalidated, rows}) {
  if (invalidated) {
    ready = false;
    for (let start = 0; start < bits.length; start += CHUNK) updateChunk(start, empty);
    setStatus('wait', 'Loading board…');
  } else {
    for (const {old, new: row} of rows) updateChunk((row ?? old).key * CHUNK, row ? row.value.value : empty);
    if (!ready) {
      ready = true;
      setStatus('live', 'Live');
    }
  }
  counter.textContent = fmt(count);
  // The overview is data, not animation: write it now, even when frames are throttled.
  flushMap();
  showFocus();
  schedule();
}

// Focus and announcements.
function showFocus() {
  const on = checked(focus);
  $('focus-number').textContent = `#${fmt(focus + 1)}`;
  $('focus-state').textContent = on ? 'checked' : 'unchecked';
  $('focus-icon').innerHTML = on
    ? `<rect x="2" y="2" width="22" height="22" rx="5.5" fill="${theme.check}"/><path d="M7.7 13.6l3.8 3.8 7-7.8" fill="none" stroke="${theme.mark}" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/>`
    : `<rect x="2.75" y="2.75" width="20.5" height="20.5" rx="5" fill="${theme.face}" stroke="${theme.edge}" stroke-width="1.5"/>`;
  $('focus-text').textContent = `Checkbox ${fmt(focus + 1)} of 1,000,000, ${on ? 'checked' : 'unchecked'}.`;
}

let speaking;
function say(text) {
  clearTimeout(speaking);
  speaking = setTimeout(() => { announce.textContent = text; }, 120);
}

function moveTo(index, {center = false, pulse = false} = {}) {
  focus = Math.max(0, Math.min(TOTAL - 1, index));
  keyboard = true;
  reveal(focus, center);
  if (pulse) ping = performance.now();
  showFocus();
  say($('focus-text').textContent);
  schedule();
}

function setNote(text, tone) {
  note.textContent = text;
  if (tone) note.dataset.tone = tone;
  else delete note.dataset.tone;
}

// Feed of recent flips from the board's event stream.
const pending = [];
let feeding = 0;
function pushFeed(index, on, own) {
  pending.push({index, on, own});
  if (pending.length > 7) pending.shift();
  feeding ||= requestAnimationFrame(renderFeed);
}
function renderFeed() {
  feeding = 0;
  feed.querySelector('.empty')?.remove();
  for (const {index, on, own} of pending.splice(0)) {
    const item = document.createElement('li');
    const button = document.createElement('button');
    button.type = 'button';
    button.innerHTML = `<i class="${on ? 'on' : ''}"></i><span></span><span class="who"></span>`;
    button.children[1].textContent = `#${fmt(index + 1)} ${on ? 'checked' : 'cleared'}`;
    button.children[2].textContent = own ? 'you' : 'someone';
    button.addEventListener('click', () => { moveTo(index, {center: true, pulse: true}); scroller.focus({preventScroll: true}); });
    item.append(button);
    feed.prepend(item);
  }
  while (feed.children.length > 7) feed.lastElementChild.remove();
}

// Connection.
const url = new URL('/hirsel', location.href);
url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
const credential = await navigator.locks.request('checkbox-credential', () => {
  try {
    const stored = localStorage.getItem('checkbox-credential');
    if (stored) return Uint8Array.from(JSON.parse(stored));
  } catch {}
  const created = crypto.getRandomValues(new Uint8Array(16));
  try { localStorage.setItem('checkbox-credential', JSON.stringify([...created])); } catch {}
  return created;
});

readTheme();
paintMap();
applyTheme();
measure();
const resized = new ResizeObserver(measure);
resized.observe(scroller);
resized.observe(mapBox);
showFocus();

const client = await Client.open({
  url: url.href, crashDurable: true, wants: want, kinds: kind, stubs: stub, identity, credential: async () => credential,
  storage: new BrowserStorage(),
});
const showState = state => {
  if (state === 'Backoff' || state === 'Connecting') setStatus('wait', ready ? 'Reconnecting…' : 'Connecting…');
  else if (state === 'Ready') { if (!ready) setStatus('wait', 'Loading board…'); }
  else setStatus('down', `Offline · ${state}`);
};
showState(client.state);
client.observeState(showState);
const api = bind(client);
// A toggle shows flipped from the calling tick, and again after a reload, until its Fate.
const source = api.subscribeDecoded.main.board(undefined);
const adapter = signals(client, {previews: {'main.toggle': (i, projection, live) => {
  const board = live(source), key = i >> 9;
  const row = projection.get(board, 'chunks', key);
  const data = (row?.value.value ?? empty).slice();
  data[(i >> 3) & (CHUNK - 1)] ^= 1 << (i & 7);
  projection.put(board, 'chunks', key, {slot: 'chunks', key, value: {tag: 'Some', value: data}});
}}, onError: console.warn});
const board = adapter.track(source, onChange);
client.observe(unit => {
  if (unit.tag !== 'Batch') return;
  for (const {handle, occurrence: {payload}} of unit.events) {
    if (handle === board.id) pushFeed(payload.index, payload.checked, isMine(payload.index));
  }
});

let queue = Promise.resolve();
function toggle(i) {
  if (!ready || client.state !== 'Ready') {
    setNote('Still connecting — try again in a moment.');
    return;
  }
  const now = performance.now();
  if (mine.size > 512) for (const [index, until] of mine) if (until < now) mine.delete(index);
  mine.set(i, now + 5000);
  queue = queue.then(() => send(i));
}

async function send(i) {
  try {
    const outcome = await api.call.main.toggle(i);
    if (outcome.tag !== 'Returned' || outcome.value.tag !== 'Ok') {
      setNote(`Toggle failed (${outcome.value?.tag ?? outcome.tag}).`, 'bad');
    } else {
      say(`Checkbox ${fmt(i + 1)} ${checked(i) ? 'checked' : 'unchecked'}.`);
    }
  } catch (error) {
    setNote(`Toggle failed (${error.message}).`, 'bad');
  }
}

// Input.
grid.addEventListener('click', event => {
  const i = boxAt(event.clientX, event.clientY);
  if (i < 0) return;
  focus = i;
  keyboard = false;
  scroller.focus({preventScroll: true});
  showFocus();
  toggle(i);
  schedule();
});
grid.addEventListener('pointermove', event => {
  const i = event.pointerType === 'mouse' ? boxAt(event.clientX, event.clientY) : -1;
  if (i !== hover) { hover = i; schedule(); }
});
grid.addEventListener('pointerleave', () => { hover = -1; schedule(); });
scroller.addEventListener('scroll', schedule, {passive: true});
scroller.addEventListener('focus', schedule);
scroller.addEventListener('blur', schedule);
scroller.addEventListener('keydown', event => {
  const {cols} = layout;
  const [r0, r1] = visibleRows();
  const page = Math.max(1, r1 - r0 - 1) * cols;
  const ctrl = event.ctrlKey || event.metaKey;
  const step = {
    ArrowLeft: -1, ArrowRight: 1, ArrowUp: -cols, ArrowDown: cols, PageUp: -page, PageDown: page,
    Home: ctrl ? -focus : -(focus % cols), End: ctrl ? TOTAL - 1 - focus : Math.min(cols - 1 - focus % cols, TOTAL - 1 - focus),
  }[event.key];
  if (step !== undefined) {
    event.preventDefault();
    moveTo(focus + step);
  } else if (event.key === ' ' || event.key === 'Enter') {
    event.preventDefault();
    keyboard = true;
    toggle(focus);
    schedule();
  } else if ((event.key === 'g' || event.key === '/') && !ctrl && !event.altKey) {
    event.preventDefault();
    jumpInput.focus();
    jumpInput.select();
  }
});

jumpForm.addEventListener('submit', event => {
  event.preventDefault();
  const n = Number(jumpInput.value.replace(/[\s,_#.]/g, ''));
  if (!Number.isInteger(n) || n < 1 || n > TOTAL) {
    jumpInput.setAttribute('aria-invalid', 'true');
    setNote('Enter a whole number from 1 to 1,000,000.', 'bad');
    return;
  }
  jumpInput.removeAttribute('aria-invalid');
  setNote('');
  moveTo(n - 1, {center: true, pulse: true});
  scroller.focus({preventScroll: true});
});
jumpInput.addEventListener('input', () => jumpInput.removeAttribute('aria-invalid'));

function mapIndex(event) {
  const rect = overview.getBoundingClientRect();
  const x = Math.min(MAP - 1, Math.max(0, Math.floor((event.clientX - rect.left) / rect.width * MAP)));
  const y = Math.min(MAP - 1, Math.max(0, Math.floor((event.clientY - rect.top) / rect.height * MAP)));
  return y * MAP + x;
}
let scrubbing = false;
mapBox.addEventListener('pointerdown', event => {
  scrubbing = true;
  mapBox.setPointerCapture(event.pointerId);
  moveTo(mapIndex(event), {center: true, pulse: true});
});
mapBox.addEventListener('pointermove', event => {
  const i = mapIndex(event);
  $('map-hover').textContent = `#${fmt(i + 1)}`;
  if (scrubbing) moveTo(i, {center: true});
});
const stopScrub = () => {
  if (scrubbing) scroller.focus({preventScroll: true});
  scrubbing = false;
};
mapBox.addEventListener('pointerup', stopScrub);
mapBox.addEventListener('pointercancel', stopScrub);
mapBox.addEventListener('pointerleave', () => { $('map-hover').textContent = ''; });
