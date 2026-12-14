// @ts-nocheck
// Shared by generated browser and Node bindings. Descriptors follow std.codec.
export class Malformed extends Error {
  constructor(message = 'Malformed') { super(message); this.name = 'Malformed'; }
}
const utf8 = new TextDecoder('utf-8', {fatal: true, ignoreBOM: true});
const text = new TextEncoder();
const bad = m => { throw new TypeError(m); }, oor = m => { throw new RangeError(m); }, mf = m => { throw new Malformed(m); };
function stringBytes(value) {
  if (typeof value !== 'string') bad('expected String');
  const bytes = text.encode(value);
  if (utf8.decode(bytes) !== value) bad('unpaired surrogate');
  return bytes;
}
class Reader {
  reset(bytes) {
    if (!(bytes instanceof Uint8Array)) bad('expected Uint8Array');
    this.bytes = bytes; this.at = 0; this.inverted = false;
    if (!byteLength.call(bytes)) this.scalarView = new DataView(byteBuffer.call(bytes), byteOffset.call(bytes), 0);
  }
  get view() { return this.scalarView ??= new DataView(byteBuffer.call(this.bytes), byteOffset.call(this.bytes), byteLength.call(this.bytes)); }
  take(n) { if (n > byteLength.call(this.bytes) - this.at) mf('truncated'); const at = this.at; this.at += n; return at; }
  count() { const at = this.take(4), b = this.bytes; return (b[at] | b[at + 1] << 8 | b[at + 2] << 16 | b[at + 3] << 24) >>> 0; }
  byte() { return this.bytes[this.take(1)] ^ (this.inverted ? 255 : 0); }
  done() { if (this.at !== byteLength.call(this.bytes)) mf('trailing bytes'); }
}
class Writer {
  constructor() { this.bytes = new Uint8Array(64); this.view = new DataView(this.bytes.buffer); this.size = 0; this.inverted = false; }
  reserve(n) {
    const at = this.size, end = at + n;
    if (end > this.bytes.length) {
      const b = new Uint8Array(Math.max(end, this.bytes.length * 2));
      b.set(this.bytes.subarray(0, at));
      this.bytes = b; this.view = new DataView(b.buffer);
    }
    this.size = end; return at;
  }
  put(b) {
    const n = byteLength.call(b), at = this.reserve(n);
    if (!this.inverted) this.bytes.set(b, at);
    else for (let i = 0; i < n; i++) this.bytes[at + i] = b[i] ^ 255;
  }
  count(n) { checkCount(n); this.u32(n); }
  u32(n) { const at = this.reserve(4), b = this.bytes, v = this.inverted ? ~n : n; b[at] = v; b[at + 1] = v >>> 8; b[at + 2] = v >>> 16; b[at + 3] = v >>> 24; }
  u64(v) { this.scalar(8, dataView.setBigUint64, this.inverted ? ~v : v, true); }
  scalar(w, set, v, le) { const at = this.reserve(w); set.call(this.view, at, v, le); }
  string(v, key) { writeBytes(stringBytes(v), this, key); }
  identity(s) { return keyString(this.bytes.subarray(s, this.size)); }
  byte(n) { this.scalar(1, dataView.setUint8, this.inverted ? ~n : n); }
}
function checkCount(n) { if (!Number.isInteger(n) || n < 0 || n > 0xffffffff) oor('u32 count'); }

const typedArray = Object.getPrototypeOf(Uint8Array.prototype);
const typedGet = name => Object.getOwnPropertyDescriptor(typedArray, name).get;
const byteBuffer = typedGet('buffer'), byteOffset = typedGet('byteOffset'), byteLength = typedGet('byteLength');
const arrayBufferLength = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'byteLength').get;

export function stableSpan(bytes) {
  const buffer = byteBuffer.call(bytes);
  // The intrinsic getter accepts normal ArrayBuffers from any realm and
  // refuses SharedArrayBuffer. The span can then be read synchronously.
  arrayBufferLength.call(buffer);
  return new Uint8Array(buffer, byteOffset.call(bytes), byteLength.call(bytes));
}

class FixedPlan {
  constructor(maxBytes, maxNodes, maxDepth) {
    this.maxBytes = maxBytes; this.remaining = maxNodes; this.maxDepth = maxDepth;
    this.depth = 0; this.size = 0; this.inverted = false; this.writes = [];
  }
  enter() { if (--this.remaining < 0 || ++this.depth > this.maxDepth) oor('compute codec traversal limit'); }
  leave() { this.depth--; }
  reserve(w) { if (w > this.maxBytes - this.size) oor('compute wire size limit'); const at = this.size; this.size += w; return at; }
  scalar(width, set, value, little) { this.writes.push({at: this.reserve(width), width, set, value, little}); }
  byte(n) { this.scalar(1, dataView.setUint8, this.inverted ? n ^ 255 : n, true); }
  count(n) { checkCount(n); this.u32(n); }
  u32(n) { this.scalar(4, dataView.setUint32, this.inverted ? ~n : n, true); }
  u64(v) { this.scalar(8, dataView.setBigUint64, this.inverted ? ~v : v, true); }
  put(bytes) {
    const v = stableSpan(bytes), width = v.length, at = this.reserve(width);
    if (width) this.writes.push({at, width, value: new Uint8Array(v), inverted: this.inverted});
  }
  string(v) {
    if (typeof v !== 'string') bad('expected String');
    let width = 0; const room = this.maxBytes - this.size - 4;
    if (v.length > room) oor('compute wire size limit');
    for (let i = 0; i < v.length; i++) {
      const u = v.charCodeAt(i);
      if (u < 0x80) width++;
      else if (u < 0x800) width += 2;
      else if (u < 0xd800 || u >= 0xe000) width += 3;
      else { const l = v.charCodeAt(++i); if (u >= 0xdc00 || !(l >= 0xdc00 && l < 0xe000)) bad('unpaired surrogate'); width += 4; }
      if (width > room) oor('compute wire size limit');
    }
    this.count(width); const at = this.reserve(width);
    if (width) this.writes.push({at, width, value: v});
  }
  identity(start) {
    const key = new Uint8Array(this.size - start), view = new DataView(key.buffer);
    for (let i = this.writes.length - 1; i >= 0; i--) {
      const r = this.writes[i]; if (r.at < start) break; this.writeRow(r, key, view, r.at - start);
    }
    return keyString(key);
  }
  writeRow(r, b, view, at) {
    if (r.set) r.set.call(view, at, r.value, r.little);
    else if (typeof r.value === 'string') text.encodeInto(r.value, b.subarray(at, at + r.width));
    else if (!r.inverted) b.set(r.value, at);
    else for (let i = 0; i < r.width; i++) b[at + i] = r.value[i] ^ 255;
  }
  writeInto(b) {
    if (!(b instanceof Uint8Array) || b.byteLength !== this.size) bad('expected the measured frame destination');
    const view = new DataView(b.buffer, b.byteOffset, b.byteLength);
    for (const r of this.writes) this.writeRow(r, b, view, r.at);
  }
}

function checkInt(v, min, max) { if (!Number.isInteger(v)) bad('expected integer'); if (v < min || v > max) oor('integer out of range'); }
function checkBig(v, min, max) { if (typeof v !== 'bigint') bad('expected bigint'); if (v < min || v > max) oor('integer out of range'); }
function numberInteger(width, min, max, get, set) {
  const signed = min < 0, mask = signed ? -1 : max;
  return {
    reader(key) {
      if (!key && width === 4) return signed ? r => r.count() | 0 : r => r.count();
      if (!key && width === 1) return signed ? r => r.byte() << 24 >> 24 : r => r.byte();
      if (!key) return r => get.call(r.view, r.take(width), true);
      return r => { const v = get.call(r.view, r.take(width), false) ^ min ^ (r.inverted ? mask : 0); return signed ? v : v >>> 0; };
    },
    writer(key) {
      if (!key && width === 1) return (v, w) => { checkInt(v, min, max); w.byte(v); };
      if (!key && width === 4) return (v, w) => { checkInt(v, min, max); w.u32(v); };
      return (v, w) => {
        checkInt(v, min, max);
        const raw = key ? v ^ min : v;
        if (width === 1) w.byte(raw);
        else w.scalar(width, set, w.inverted ? ~raw : raw, !key);
      };
    }
  };
}
function bigInteger(min, max, get) {
  const mask = min < 0n ? -1n : max;
  return {
    reader(key) {
      if (!key) return r => {
        const lo = r.count(), hi = r.count();
        return hi === 0 ? BigInt(lo) : BigInt(min < 0n ? hi | 0 : hi) << 32n | BigInt(lo);
      };
      return r => get.call(r.view, r.take(8), false) ^ min ^ (r.inverted ? mask : 0n);
    },
    writer(key) {
      if (!key) return (v, w) => { checkBig(v, min, max); w.u64(v); };
      return (v, w) => { checkBig(v, min, max); w.scalar(8, dataView.setBigUint64, w.inverted ? ~(v ^ min) : v ^ min, false); };
    }
  };
}
const dataView = DataView.prototype;
const integers = {
  3: numberInteger(1, 0, 0xff, dataView.getUint8),
  4: numberInteger(2, 0, 0xffff, dataView.getUint16, dataView.setUint16),
  5: numberInteger(4, 0, 0xffffffff, dataView.getUint32, dataView.setUint32),
  6: bigInteger(0n, 0xffffffffffffffffn, dataView.getBigUint64),
  7: numberInteger(1, -0x80, 0x7f, dataView.getInt8),
  8: numberInteger(2, -0x8000, 0x7fff, dataView.getInt16, dataView.setUint16),
  9: numberInteger(4, -0x80000000, 0x7fffffff, dataView.getInt32, dataView.setUint32),
  10: bigInteger(-0x8000000000000000n, 0x7fffffffffffffffn, dataView.getBigInt64)
};
function readBytes(r, key, borrow = false) {
  if (!key) { const n = r.count(), b = r.bytes.subarray(r.take(n), r.at); return borrow ? b : new Uint8Array(b); }
  const b = [];
  for (;;) {
    const x = r.byte();
    if (x !== 0) b.push(x);
    else { const n = r.byte(); if (n === 0) return Uint8Array.from(b); if (n !== 255) mf('key escape'); b.push(0); }
  }
}
function writeBytes(bytes, w, key) {
  if (!(bytes instanceof Uint8Array)) bad('expected Uint8Array');
  if (!key) { w.count(byteLength.call(bytes)); w.put(bytes); return; }
  for (const b of bytes) { w.byte(b); if (b === 0) w.byte(255); } w.byte(0); w.byte(0);
}
function decodeString(b) { try { return utf8.decode(b); } catch { mf('invalid UTF-8'); } }
function keyString(b) { let k = ''; for (const x of b) k += x.toString(16).padStart(2, '0'); return k; }
function readBool(r) { const b = r.byte(); if (b > 1) mf('bool'); return b === 1; }
function readChar(r) { const c = r.count(); if (c > 0x10ffff || c >= 0xd800 && c <= 0xdfff) mf('char'); return String.fromCodePoint(c); }
function readF32(r) { const at = r.take(4), v = r.view.getFloat32(at, true); if (Number.isNaN(v) && r.view.getUint32(at, true) !== 0x7fc00000) mf('noncanonical NaN'); return v; }
function readF64(r) { const at = r.take(8), v = r.view.getFloat64(at, true); if (Number.isNaN(v) && r.view.getBigUint64(at, true) !== 0x7ff8000000000000n) mf('noncanonical NaN'); return v; }
function readParts(ps, r) { const vs = new Array(ps.length); for (let i = 0; i < ps.length; i++) vs[i] = ps[i](r); return vs; }
function compileReader(root, defs, key, bounded = false, borrow = false) {
  const rs = [];
  function def(i) {
    if (rs[i]) return rs[i];
    const d = defs[i]; let read; rs[i] = r => read(r);
    if (d.kind === 2) read = compile(d.body);
    else if (d.kind === 0) {
      const fs = d.body.filter(f => !f.removed).map(f => [f.name, compile(f.type)]);
      const shape = Object.fromEntries(fs.map(([n]) => [n, undefined]));
      read = r => { const o = {...shape}; for (let j = 0; j < fs.length; j++) o[fs[j][0]] = fs[j][1](r); return o; };
    } else {
      const vs = d.body.map(v => {
        if (v.removed) return undefined;
        const tag = v.name, ps = v.fields.map(compile);
        return !ps.length ? () => ({tag}) : ps.length === 1 ? r => ({tag, value: ps[0](r)}) : r => ({tag, values: readParts(ps, r)});
      });
      read = r => { const v = vs[r.count()]; if (!v) mf('variant'); return v(r); };
    }
    return rs[i] = read;
  }
  function compile(t) {
    const read = node(t);
    return bounded ? r => { if (--r.remaining < 0 || ++r.depth > r.maxDepth) mf('compute codec traversal limit'); try { return read(r); } finally { r.depth--; } } : read;
  }
  function node(t) {
    const op = t[0]; if (integers[op]) return integers[op].reader(key);
    switch (op) {
      case 0: return () => undefined;
      case 1: return readBool;
      case 2: return readChar;
      case 11: return readF32;
      case 12: return readF64;
      case 13: return r => decodeString(readBytes(r, key, true));
      case 14: {
        if (t[1][0] === 3) return r => readBytes(r, key, borrow);
        const it = compile(t[1]);
        return r => { const n = r.count(), o = []; for (let j = 0; j < n; j++) o.push(it(r)); return o; };
      }
      case 15: {
        const rk = compile(t[1]), rv = compile(t[2]);
        return r => {
          const n = r.count(), o = new Map(), seen = new Set();
          for (let j = 0; j < n; j++) {
            const s = r.at, k = rk(r), id = keyString(r.bytes.subarray(s, r.at));
            if (seen.has(id)) mf('duplicate map key'); seen.add(id); o.set(k, rv(r));
          }
          return o;
        };
      }
      case 16: { const some = compile(t[1]); return r => { const tg = r.count(); if (tg > 1) mf('tag'); return tg ? {tag: 'Some', value: some(r)} : {tag: 'None'}; }; }
      case 17: { const ok = compile(t[1]), err = compile(t[2]); return r => { const tg = r.count(); if (tg > 1) mf('tag'); return tg ? {tag: 'Error', value: err(r)} : {tag: 'Ok', value: ok(r)}; }; }
      case 18: { const ps = t[1].map(compile); return r => readParts(ps, r); }
      case 20: return () => mf('Never');
      case 21: { if (!key) return def(t[1]); const inner = compile(t[1]); return r => { r.inverted = !r.inverted; try { return {value: inner(r)}; } finally { r.inverted = !r.inverted; } }; }
      default: return def(t[1]);
    }
  }
  return compile(root);
}
function writeUnit(v) { if (v !== undefined) bad('expected unit'); }
function writeBool(v, w) { if (typeof v !== 'boolean') bad('expected bool'); w.byte(v ? 1 : 0); }
function writeChar(v, w) {
  if (typeof v !== 'string') bad('expected char');
  const c = v.codePointAt(0);
  if (v.length !== (c > 0xffff ? 2 : 1) || (c >= 0xd800 && c < 0xe000)) bad('expected char');
  w.count(c);
}
function writeF32(v, w) { if (typeof v !== 'number') bad('expected float'); Number.isNaN(v) ? w.scalar(4, dataView.setUint32, 0x7fc00000, true) : w.scalar(4, dataView.setFloat32, v, true); }
function writeF64(v, w) { if (typeof v !== 'number') bad('expected float'); Number.isNaN(v) ? w.scalar(8, dataView.setBigUint64, 0x7ff8000000000000n, true) : w.scalar(8, dataView.setFloat64, v, true); }
function writeNever() { bad('Never has no values'); }
function compileWriter(root, defs, key, bounded = false) {
  const ws = [];
  function def(i) {
    if (ws[i]) return ws[i];
    const d = defs[i]; let fn; ws[i] = (v, w) => fn(v, w);
    if (d.kind === 2) fn = compile(d.body);
    else if (d.kind === 0) {
      const fs = d.body.filter(f => !f.removed).map(f => [f.name, compile(f.type)]);
      fn = (v, w) => { for (let j = 0; j < fs.length; j++) fs[j][1](v[fs[j][0]], w); };
    } else {
      const vs = new Map();
      for (let t = 0; t < d.body.length; t++) {
        const vr = d.body[t]; if (vr.removed) continue;
        const ps = vr.fields.map(compile), n = ps.length;
        vs.set(vr.name, !n ? (_, w) => w.count(t) : n === 1 ? (v, w) => { w.count(t); ps[0](v.value, w); }
          : (v, w) => { w.count(t); const xs = v.values; if (!Array.isArray(xs) || xs.length !== n) bad('variant arity'); for (let j = 0; j < n; j++) ps[j](xs[j], w); });
      }
      fn = (v, w) => { const f = vs.get(v?.tag); if (!f) bad('unknown variant'); f(v, w); };
    }
    return ws[i] = fn;
  }
  function compile(t) { const fn = node(t); return bounded ? (v, w) => { w.enter(); try { fn(v, w); } finally { w.leave(); } } : fn; }
  function node(t) {
    const op = t[0]; if (integers[op]) return integers[op].writer(key);
    switch (op) {
      case 0: return writeUnit;
      case 1: return writeBool;
      case 2: return writeChar;
      case 11: return writeF32;
      case 12: return writeF64;
      case 13: return (v, w) => w.string(v, key);
      case 14: {
        if (t[1][0] === 3) return (v, w) => writeBytes(v, w, key);
        const it = compile(t[1]);
        return (v, w) => { if (!Array.isArray(v)) bad('expected List'); const n = v.length; w.count(n); for (let j = 0; j < n; j++) it(v[j], w); };
      }
      case 15: {
        const wk = compile(t[1]), wv = compile(t[2]);
        return (v, w) => {
          if (!(v instanceof Map)) bad('expected Map');
          const seen = new Set(), n = v.size; w.count(n);
          for (const [k, val] of v) {
            if (seen.size >= n) bad('map changed during encoding');
            const s = w.size; wk(k, w); const id = w.identity(s);
            if (seen.has(id)) bad('duplicate map key'); seen.add(id); wv(val, w);
          }
          if (seen.size !== n) bad('map changed during encoding');
        };
      }
      case 16: { const some = compile(t[1]); return (v, w) => { const tg = v?.tag === 'None' ? 0 : v?.tag === 'Some' ? 1 : -1; if (tg < 0) bad('unknown tag'); w.count(tg); if (tg) some(v.value, w); }; }
      case 17: { const ok = compile(t[1]), err = compile(t[2]); return (v, w) => { const tg = v?.tag === 'Ok' ? 0 : v?.tag === 'Error' ? 1 : -1; if (tg < 0) bad('unknown tag'); w.count(tg); (tg ? err : ok)(v.value, w); }; }
      case 18: { const ps = t[1].map(compile), n = ps.length; if (n === 2) { const [a, b] = ps; return (v, w) => { if (!Array.isArray(v) || v.length !== 2) bad('tuple arity'); a(v[0], w); b(v[1], w); }; } if (n === 3) { const [a, b, c] = ps; return (v, w) => { if (!Array.isArray(v) || v.length !== 3) bad('tuple arity'); a(v[0], w); b(v[1], w); c(v[2], w); }; } return (v, w) => { if (!Array.isArray(v) || v.length !== n) bad('tuple arity'); for (let j = 0; j < n; j++) ps[j](v[j], w); }; }
      case 20: return writeNever;
      case 21: { if (!key) return def(t[1]); const inner = compile(t[1]); return (v, w) => { w.inverted = !w.inverted; try { inner(v.value, w); } finally { w.inverted = !w.inverted; } }; }
      default: return def(t[1]);
    }
  }
  return compile(root);
}
// One scratch writer per emitted module. A getter can reenter any codec, so a
// writer belongs exclusively to the outer encode until it returns or throws.
let spareWriter;
function encodeValue(writeFn, value) {
  const w = spareWriter ?? new Writer();
  spareWriter = undefined;
  try {
    writeFn(value, w);
    return w.bytes.slice(0, w.size);
  } finally {
    w.size = 0;
    w.inverted = false;
    if (w.bytes.length <= 65536) spareWriter = w;
  }
}
let spareReader;
function decodeValue(bytes, read, remaining, maxDepth) {
  const r = spareReader ?? new Reader();
  spareReader = undefined;
  try {
    r.reset(bytes);
    r.remaining = remaining; r.maxDepth = maxDepth; r.depth = 0;
    const value = read(r); r.done(); return value;
  } finally {
    r.bytes = r.scalarView = undefined;
    spareReader = r;
  }
}
export function makeCodec(root, definitions = [], key = false) {
  const read = compileReader(root, definitions, key);
  const writeFn = compileWriter(root, definitions, key);
  return Object.freeze({
    encode(value) { return encodeValue(writeFn, value); },
    decode(bytes) { return decodeValue(bytes, read); }
  });
}
// A borrowing decoder returns byte fields as views into its input.
export function boundedDecoder({root, definitions}, {maxNodes, maxDepth}, borrow = false) {
  const read = compileReader(root, definitions, false, true, borrow);
  return bytes => decodeValue(bytes, read, maxNodes, maxDepth);
}
export function planValue(root, definitions, value, limits) {
  return planArguments([{root, definitions}], [value], limits);
}
export function planArguments(parameters, values, {maxBytes, maxNodes, maxDepth}) {
  if (parameters.length !== values.length) throw new TypeError('compute argument count');
  if (![maxBytes, maxNodes, maxDepth].every(n => Number.isSafeInteger(n) && n >= 0)) {
    throw new RangeError('invalid compute codec limit');
  }
  const plan = new FixedPlan(maxBytes, maxNodes, maxDepth);
  parameters.forEach(({root, definitions}, i) => compileWriter(root, definitions, false, true)(values[i], plan));
  return Object.freeze({size: plan.size, writeInto: bytes => plan.writeInto(bytes)});
}
export const values = Object.freeze(Object.fromEntries(['unit','bool','char','u8','u16','u32','u64','i8','i16','i32','i64','f32','f64','string'].map((name,op) => [name,makeCodec([op])]).concat([['bytes',makeCodec([14,[3]])]])));
export const keys = Object.freeze(Object.fromEntries(['bool','u8','u16','u32','u64','i8','i16','i32','i64','string'].map(name => [name,makeCodec([{bool:1,u8:3,u16:4,u32:5,u64:6,i8:7,i16:8,i32:9,i64:10,string:13}[name]],[],true)]).concat([['bytes',makeCodec([14,[3]],[],true)]])));
export const frameDefinitions = [{"arguments":[],"body":[{"fields":[[14,[19,1]],[19,3],[16,[19,4]]],"name":"Hello","removed":false},{"fields":[[14,[19,6]],[14,[19,12]]],"name":"Call","removed":false},{"fields":[[5],[5],[14,[3]],[16,[14,[3]]],[16,[19,13]],[16,[19,9]]],"name":"Subscribe","removed":false},{"fields":[[5]],"name":"Unsubscribe","removed":false},{"fields":[[19,14],[6],[19,15],[5],[6],[14,[3]],[13],[6],[6],[6],[19,5],[5],[19,16]],"name":"Welcome","removed":false},{"fields":[[19,17]],"name":"Placed","removed":false},{"fields":[[6],[19,18],[6],[14,[19,19]],[14,[19,25]],[14,[19,32]],[14,[19,33]],[16,[19,15]],[16,[19,35]]],"name":"Batch","removed":false},{"fields":[[5],[19,26]],"name":"Ended","removed":false},{"fields":[[6],[19,18],[6],[14,[19,25]],[14,[19,32]],[14,[19,33]]],"name":"Reset","removed":false},{"fields":[[5],[16,[14,[3]]]],"name":"Set","removed":false},{"fields":[[5],[16,[5]],[14,[3]]],"name":"Send","removed":false},{"fields":[[14,[19,36]]],"name":"Live","removed":false},{"fields":[[6],[19,3],[6],[6],[14,[19,12]]],"name":"Window","removed":false},{"fields":[[6],[19,15]],"name":"Credit","removed":false},{"fields":[[6],[5],[5]],"name":"WindowRefused","removed":false},{"fields":[[6],[6]],"name":"SubjectTooLong","removed":false},{"fields":[[6]],"name":"SendCredit","removed":false},{"fields":[[6]],"name":"Ping","removed":false},{"fields":[[6]],"name":"Pong","removed":false},{"fields":[[19,8]],"name":"Latest","removed":false},{"fields":[[19,8],[16,[18,[[6],[14,[3]]]]]],"name":"LatestPosition","removed":false},{"fields":[[19,30]],"name":"RefusedOpen","removed":false},{"fields":[[19,39]],"name":"QueueResume","removed":false},{"fields":[[19,8],[6],[19,42]],"name":"QueueReady","removed":false},{"fields":[[6],[5],[14,[3]]],"name":"CallPiece","removed":false},{"fields":[[6]],"name":"Revoked","removed":false}],"kind":1,"name":"runner.runner.Frame"},{"arguments":[],"body":[{"name":"identity","removed":false,"type":[14,[3]]},{"name":"args_fp","removed":false,"type":[6]},{"name":"result_fp","removed":false,"type":[6]},{"name":"recovery","removed":false,"type":[16,[19,2]]}],"kind":0,"name":"runner.runner.Want"},{"arguments":[],"body":[{"fields":[],"name":"Recovered","removed":false},{"fields":[],"name":"Unrecovered","removed":false},{"fields":[],"name":"Participating","removed":false}],"kind":1,"name":"runner.runner.Recovery"},{"arguments":[],"body":[{"name":"calls","removed":false,"type":[5]},{"name":"byte_count","removed":false,"type":[6]},{"name":"head_bytes","removed":false,"type":[5]}],"kind":0,"name":"runner.runner.WindowWant"},{"arguments":[],"body":[{"name":"store","removed":false,"type":[19,5]},{"name":"branch","removed":false,"type":[5]},{"name":"version","removed":false,"type":[6]}],"kind":0,"name":"store.store.Position"},{"arguments":[],"body":[{"name":"hi","removed":false,"type":[6]},{"name":"lo","removed":false,"type":[6]}],"kind":0,"name":"store.store.StoreId"},{"arguments":[],"body":[{"fields":[[5],[19,7]],"name":"StreamStart","removed":false},{"fields":[[5],[19,10]],"name":"LocalStart","removed":false},{"fields":[[5],[19,11]],"name":"NumberedStart","removed":false},{"fields":[[5],[19,11]],"name":"OnceStart","removed":false}],"kind":1,"name":"runner.runner.CallStart"},{"arguments":[],"body":[{"name":"stream","removed":false,"type":[19,8]},{"name":"p","removed":false,"type":[6]},{"name":"slot","removed":false,"type":[5]},{"name":"deadline_ms","removed":false,"type":[5]},{"name":"arg","removed":false,"type":[14,[3]]},{"name":"trace","removed":false,"type":[16,[19,9]]}],"kind":0,"name":"runner.runner.CallItem"},{"arguments":[],"body":[{"name":"t","removed":false,"type":[6]},{"name":"n","removed":false,"type":[6]}],"kind":0,"name":"store.store.StreamId"},{"arguments":[],"body":[18,[[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3]]],"kind":2,"name":"std.telemetry.Context"},{"arguments":[],"body":[{"name":"id","removed":false,"type":[6]},{"name":"slot","removed":false,"type":[5]},{"name":"deadline_ms","removed":false,"type":[5]},{"name":"arg","removed":false,"type":[14,[3]]},{"name":"trace","removed":false,"type":[16,[19,9]]}],"kind":0,"name":"runner.runner.LocalItem"},{"arguments":[],"body":[{"name":"handle","removed":false,"type":[6]},{"name":"epoch","removed":false,"type":[6]},{"name":"key","removed":false,"type":[14,[3]]},{"name":"position","removed":false,"type":[6]},{"name":"slot","removed":false,"type":[5]},{"name":"deadline_ms","removed":false,"type":[5]},{"name":"arg","removed":false,"type":[14,[3]]},{"name":"trace","removed":false,"type":[16,[19,9]]}],"kind":0,"name":"runner.runner.QueueCallItem"},{"arguments":[],"body":[{"name":"handle","removed":false,"type":[6]},{"name":"epoch","removed":false,"type":[6]},{"name":"through","removed":false,"type":[6]}],"kind":0,"name":"runner.runner.SettledCursor"},{"arguments":[],"body":[{"fields":[],"name":"Primary","removed":false},{"fields":[[19,4]],"name":"AtLeast","removed":false},{"fields":[[6]],"name":"BoundedStale","removed":false}],"kind":1,"name":"runner.runner.Freshness"},{"arguments":[],"body":[{"name":"issuer","removed":false,"type":[3]},{"name":"subject","removed":false,"type":[14,[3]]}],"kind":0,"name":"store.store.Caller"},{"arguments":[],"body":[{"name":"calls","removed":false,"type":[6]},{"name":"byte_count","removed":false,"type":[6]},{"name":"share_calls","removed":false,"type":[5]},{"name":"share_bytes","removed":false,"type":[6]}],"kind":0,"name":"runner.runner.CallCredit"},{"arguments":[],"body":[{"name":"item_bytes","removed":false,"type":[5]},{"name":"positions","removed":false,"type":[5]},{"name":"retained_bytes","removed":false,"type":[6]}],"kind":0,"name":"runner.runner.QueueLimits"},{"arguments":[],"body":[{"fields":[[5]],"name":"Ready","removed":false},{"fields":[[5],[14,[3]]],"name":"Resolve","removed":false},{"fields":[],"name":"Gone","removed":false}],"kind":1,"name":"runner.runner.Entry"},{"arguments":[],"body":[{"fields":[],"name":"Holder","removed":false},{"fields":[],"name":"Reader","removed":false}],"kind":1,"name":"runner.runner.Server"},{"arguments":[],"body":[{"fields":[[5],[14,[3]],[14,[19,20]],[14,[19,21]]],"name":"Complete","removed":false},{"fields":[[5],[16,[14,[3]]],[14,[19,20]],[14,[19,24]],[14,[19,21]]],"name":"Delta","removed":false}],"kind":1,"name":"runner.runner.Group"},{"arguments":[],"body":[{"name":"slot","removed":false,"type":[4]},{"name":"key","removed":false,"type":[14,[3]]},{"name":"value","removed":false,"type":[16,[14,[3]]]}],"kind":0,"name":"runner.runner.Row"},{"arguments":[],"body":[{"name":"slot","removed":false,"type":[4]},{"name":"cover","removed":false,"type":[19,22]}],"kind":0,"name":"runner.runner.SlotCover"},{"arguments":[],"body":[{"fields":[],"name":"Opaque","removed":false},{"fields":[[14,[19,23]],[16,[6]]],"name":"Covered","removed":false}],"kind":1,"name":"runner.runner.Coverage"},{"arguments":[],"body":[{"name":"lo","removed":false,"type":[16,[14,[3]]]},{"name":"hi","removed":false,"type":[16,[14,[3]]]}],"kind":0,"name":"runner.runner.KeySpan"},{"arguments":[],"body":[{"name":"order","removed":false,"type":[5]},{"name":"payload","removed":false,"type":[14,[3]]}],"kind":0,"name":"runner.runner.GroupEvent"},{"arguments":[],"body":[{"name":"stream","removed":false,"type":[19,8]},{"name":"p","removed":false,"type":[6]},{"name":"outcome","removed":false,"type":[19,26]}],"kind":0,"name":"runner.runner.Done"},{"arguments":[],"body":[{"fields":[[14,[3]]],"name":"Returned","removed":false},{"fields":[[19,27]],"name":"Failed","removed":false},{"fields":[[19,30]],"name":"Refused","removed":false},{"fields":[],"name":"Abandoned","removed":false},{"fields":[],"name":"InDoubt","removed":false}],"kind":1,"name":"runner.runner.Outcome"},{"arguments":[],"body":[{"fields":[[5]],"name":"Raised","removed":false},{"fields":[[19,28]],"name":"OutOfBytes","removed":false},{"fields":[[6]],"name":"OutOfTime","removed":false},{"fields":[],"name":"Gone","removed":false},{"fields":[[13]],"name":"Conflict","removed":false},{"fields":[[19,29]],"name":"ReplyMax","removed":false}],"kind":1,"name":"runner.runner.Fault"},{"arguments":[],"body":[{"name":"requested","removed":false,"type":[6]},{"name":"available","removed":false,"type":[6]}],"kind":0,"name":"runner.runner.Room"},{"arguments":[],"body":[{"name":"reply_max","removed":false,"type":[6]},{"name":"size","removed":false,"type":[6]}],"kind":0,"name":"runner.runner.ReplyOver"},{"arguments":[],"body":[{"fields":[],"name":"NoEntry","removed":false},{"fields":[[19,31]],"name":"Malformed","removed":false},{"fields":[],"name":"Overloaded","removed":false},{"fields":[],"name":"Deadline","removed":false},{"fields":[[19,28]],"name":"Budget","removed":false},{"fields":[],"name":"NotAllowed","removed":false},{"fields":[],"name":"RequestMismatch","removed":false},{"fields":[],"name":"HistoryUnavailable","removed":false},{"fields":[[6]],"name":"StreamFuture","removed":false},{"fields":[[19,4]],"name":"Behind","removed":false},{"fields":[[5]],"name":"RoomMembershipQuota","removed":false}],"kind":1,"name":"runner.runner.Refusal"},{"arguments":[],"body":[{"name":"kind","removed":false,"type":[5]},{"name":"at","removed":false,"type":[6]}],"kind":0,"name":"runner.runner.Bad"},{"arguments":[],"body":[{"name":"id","removed":false,"type":[6]},{"name":"outcome","removed":false,"type":[19,26]}],"kind":0,"name":"runner.runner.LocalDone"},{"arguments":[],"body":[{"name":"send_id","removed":false,"type":[6]},{"name":"handle","removed":false,"type":[6]},{"name":"epoch","removed":false,"type":[6]},{"name":"position","removed":false,"type":[6]},{"name":"result","removed":false,"type":[19,34]}],"kind":0,"name":"runner.runner.QueueReply"},{"arguments":[],"body":[{"fields":[[19,26]],"name":"Decided","removed":false},{"fields":[[19,26]],"name":"OnceDecided","removed":false},{"fields":[[19,26]],"name":"RetryNumbered","removed":false},{"fields":[[19,26]],"name":"RetryOnce","removed":false},{"fields":[[6]],"name":"Settled","removed":false}],"kind":1,"name":"runner.runner.QueueResult"},{"arguments":[],"body":[{"name":"advances","removed":false,"type":[14,[18,[[6],[16,[6]]]]]},{"name":"due","removed":false,"type":[14,[5]]}],"kind":0,"name":"runner.runner.Round"},{"arguments":[],"body":[{"fields":[[5],[19,37]],"name":"Waiting","removed":false},{"fields":[[5],[16,[5]],[19,38]],"name":"Complete","removed":false},{"fields":[[5],[19,38]],"name":"Delta","removed":false}],"kind":1,"name":"runner.runner.Part"},{"arguments":[],"body":[{"fields":[],"name":"RoomSeats","removed":false},{"fields":[],"name":"RosterBytes","removed":false},{"fields":[],"name":"PeerIds","removed":false},{"fields":[],"name":"AdmissionIds","removed":false}],"kind":1,"name":"runner.runner.RoomFullReason"},{"arguments":[],"body":[{"name":"incarnation","removed":false,"type":[18,[[6],[6]]]},{"name":"revision","removed":false,"type":[6]},{"name":"snapshot","removed":false,"type":[1]},{"name":"joined","removed":false,"type":[14,[18,[[5],[19,14]]]]},{"name":"states","removed":false,"type":[14,[18,[[5],[16,[14,[3]]]]]]},{"name":"msgs","removed":false,"type":[14,[18,[[5],[1],[14,[3]]]]]},{"name":"left","removed":false,"type":[14,[5]]},{"name":"gap","removed":false,"type":[5]},{"name":"lost","removed":false,"type":[5]}],"kind":0,"name":"runner.runner.RoomUpdate"},{"arguments":[],"body":[{"name":"history","removed":false,"type":[19,5]},{"name":"branch","removed":false,"type":[5]},{"name":"stream","removed":false,"type":[19,8]},{"name":"binding","removed":false,"type":[19,40]},{"name":"epoch","removed":false,"type":[6]},{"name":"settled","removed":false,"type":[16,[6]]},{"name":"allocated","removed":false,"type":[16,[6]]},{"name":"genesis","removed":false,"type":[1]},{"name":"pending","removed":false,"type":[14,[19,41]]}],"kind":0,"name":"runner.runner.ResumeQueue"},{"arguments":[],"body":[{"name":"generation","removed":false,"type":[18,[[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3]]]},{"name":"token","removed":false,"type":[18,[[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3],[3]]]}],"kind":0,"name":"store.format.QueueBinding"},{"arguments":[],"body":[{"name":"slot","removed":false,"type":[5]},{"name":"argument_bytes","removed":false,"type":[5]},{"name":"request_bytes","removed":false,"type":[6]}],"kind":0,"name":"runner.runner.QueuePendingSize"},{"arguments":[],"body":[{"fields":[[6],[16,[6]],[16,[6]]],"name":"Owned","removed":false},{"fields":[],"name":"OwnershipLost","removed":false},{"fields":[],"name":"HistoryMissing","removed":false},{"fields":[],"name":"InvalidCursor","removed":false},{"fields":[],"name":"QueueFull","removed":false},{"fields":[[6]],"name":"TooEarly","removed":false},{"fields":[[6],[6],[6]],"name":"QueueCapacity","removed":false}],"kind":1,"name":"runner.runner.QueuePlacementStatus"}];
export const Frame = makeCodec([19,0], frameDefinitions);
export const Want = makeCodec([19,1], frameDefinitions);
export const Recovery = makeCodec([19,2], frameDefinitions);
export const WindowWant = makeCodec([19,3], frameDefinitions);
export const StorePosition = makeCodec([19,4], frameDefinitions);
export const StoreId = makeCodec([19,5], frameDefinitions);
export const CallStart = makeCodec([19,6], frameDefinitions);
export const CallItem = makeCodec([19,7], frameDefinitions);
export const StreamId = makeCodec([19,8], frameDefinitions);
export const Context = makeCodec([19,9], frameDefinitions);
export const LocalItem = makeCodec([19,10], frameDefinitions);
export const QueueCallItem = makeCodec([19,11], frameDefinitions);
export const SettledCursor = makeCodec([19,12], frameDefinitions);
export const Freshness = makeCodec([19,13], frameDefinitions);
export const Caller = makeCodec([19,14], frameDefinitions);
export const CallCredit = makeCodec([19,15], frameDefinitions);
export const QueueLimits = makeCodec([19,16], frameDefinitions);
export const Entry = makeCodec([19,17], frameDefinitions);
export const Server = makeCodec([19,18], frameDefinitions);
export const Group = makeCodec([19,19], frameDefinitions);
export const Row = makeCodec([19,20], frameDefinitions);
export const SlotCover = makeCodec([19,21], frameDefinitions);
export const Coverage = makeCodec([19,22], frameDefinitions);
export const KeySpan = makeCodec([19,23], frameDefinitions);
export const GroupEvent = makeCodec([19,24], frameDefinitions);
export const Done = makeCodec([19,25], frameDefinitions);
export const Outcome = makeCodec([19,26], frameDefinitions);
export const Fault = makeCodec([19,27], frameDefinitions);
export const Room = makeCodec([19,28], frameDefinitions);
export const ReplyOver = makeCodec([19,29], frameDefinitions);
export const Refusal = makeCodec([19,30], frameDefinitions);
export const Bad = makeCodec([19,31], frameDefinitions);
export const LocalDone = makeCodec([19,32], frameDefinitions);
export const QueueReply = makeCodec([19,33], frameDefinitions);
export const QueueResult = makeCodec([19,34], frameDefinitions);
export const Round = makeCodec([19,35], frameDefinitions);
export const Part = makeCodec([19,36], frameDefinitions);
export const RoomFullReason = makeCodec([19,37], frameDefinitions);
export const RoomUpdate = makeCodec([19,38], frameDefinitions);
export const ResumeQueue = makeCodec([19,39], frameDefinitions);
export const QueueBinding = makeCodec([19,40], frameDefinitions);
export const QueuePendingSize = makeCodec([19,41], frameDefinitions);
export const QueuePlacementStatus = makeCodec([19,42], frameDefinitions);
