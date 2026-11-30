// Shared by generated browser and Node bindings. Descriptors follow std.codec.
/** @import {CodecShape as Shape, CodecDefinition as Definition} from './codec.js' */
/** @typedef {{root: unknown[]; definitions: unknown[]}} Descriptor */
/** @typedef {{maxBytes: number; maxNodes: number; maxDepth: number}} Limits */
/** @typedef {(this: DataView, at: number, little?: boolean) => number} NumberReader */
/** @typedef {(this: DataView, at: number, little?: boolean) => bigint} BigReader */
/** @template T @typedef {(this: DataView, at: number, value: T, little?: boolean) => void} WriterScalar */
/** @typedef {{at: number; width: number} & (
 * {set: WriterScalar<never>; value: number | bigint; little: boolean} |
 * {value: string} | {value: Uint8Array; inverted: boolean})} WritePlan */
/** @typedef {(r: Reader) => unknown} Decode */
/** @typedef {Writer | FixedPlan} Destination */
export class Malformed extends Error {
  constructor(message = 'Malformed') { super(message); this.name = 'Malformed'; }
}
const utf8 = new TextDecoder('utf-8', {fatal: true, ignoreBOM: true});
const text = new TextEncoder();
/**
 * @param {unknown} value
 */
function stringBytes(value) {
  if (typeof value !== 'string') throw new TypeError('expected String');
  const bytes = text.encode(value);
  if (utf8.decode(bytes) !== value) throw new TypeError('unpaired surrogate');
  return bytes;
}
class Reader {
  /**
   * @param {Uint8Array} bytes
   */
  constructor(bytes) {
    if (!(bytes instanceof Uint8Array)) throw new TypeError('expected Uint8Array');
    this.bytes = bytes; this.at = 0; this.inverted = false;
    this.view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  }
  /**
   * @param {number} n
   */
  take(n) {
    if (n > this.bytes.length - this.at) throw new Malformed('truncated');
    const at = this.at; this.at += n; return at;
  }
  count() { return this.view.getUint32(this.take(4), true); }
  byte() { return this.bytes[this.take(1)] ^ (this.inverted ? 255 : 0); }
  done() { if (this.at !== this.bytes.length) throw new Malformed('trailing bytes'); }
}
class Writer {
  constructor() {
    this.bytes = new Uint8Array(64); this.view = new DataView(this.bytes.buffer);
    this.size = 0; this.inverted = false;
  }
  /**
   * @param {number} n
   */
  reserve(n) {
    const at = this.size, end = at + n;
    if (end > this.bytes.length) {
      const bytes = new Uint8Array(Math.max(end, this.bytes.length * 2));
      bytes.set(this.bytes.subarray(0, at));
      this.bytes = bytes; this.view = new DataView(bytes.buffer);
    }
    this.size = end;
    return at;
  }
  /**
   * @param {Uint8Array} bytes
   */
  put(bytes) {
    const at = this.reserve(bytes.length);
    if (!this.inverted) this.bytes.set(bytes, at);
    else for (let i = 0; i < bytes.length; i++) this.bytes[at + i] = bytes[i] ^ 255;
  }
  /**
   * @param {number} n
   */
  count(n) {
    checkCount(n);
    this.scalar(4, dataView.setUint32, this.inverted ? ~n : n, true);
  }
  /**
   * @template {number | bigint} T
   * @param {number} width
   * @param {WriterScalar<T>} set
   * @param {T} value
   * @param {boolean} little
   */
  scalar(width, set, value, little) {
    const at = this.reserve(width);
    set.call(this.view, at, value, little);
  }
  /**
   * @param {unknown} value
   * @param {boolean} key
   */
  string(value, key) { writeBytes(stringBytes(value), this, key); }
  /**
   * @param {number} start
   */
  identity(start) { return keyString(this.bytes.subarray(start, this.size)); }
  /**
   * @param {number} n
   */
  byte(n) { const at = this.reserve(1); this.bytes[at] = this.inverted ? n ^ 255 : n; }
  finish() {
    return this.size === this.bytes.length ? this.bytes : this.bytes.slice(0, this.size);
  }
}
/**
 * @param {number} n
 */
function checkCount(n) {
  if (!Number.isInteger(n) || n < 0 || n > 0xffffffff) throw new RangeError('u32 count');
}

const typedArray = Object.getPrototypeOf(Uint8Array.prototype);
/**
 * @template T
 * @param {object} intrinsic
 * @param {string} name
 * @returns {() => T}
 */
function getter(intrinsic, name) {
  return /** @type {{get: () => T}} */ (Object.getOwnPropertyDescriptor(intrinsic, name)).get;
}
/** @type {() => ArrayBuffer} */
const byteBuffer = getter(typedArray, 'buffer');
/** @type {() => number} */
const byteOffset = getter(typedArray, 'byteOffset');
/** @type {() => number} */
const byteLength = getter(typedArray, 'byteLength');
/** @type {() => number} */
const arrayBufferLength = getter(ArrayBuffer.prototype, 'byteLength');

/**
 * @param {Uint8Array} bytes
 */
export function stableSpan(bytes) {
  const buffer = byteBuffer.call(bytes);
  // The intrinsic getter accepts normal ArrayBuffers from any realm and
  // refuses SharedArrayBuffer. The span can then be read synchronously.
  arrayBufferLength.call(buffer);
  return new Uint8Array(buffer, byteOffset.call(bytes), byteLength.call(bytes));
}

class FixedPlan {
  /**
   * @param {number} maxBytes
   * @param {number} maxNodes
   * @param {number} maxDepth
   */
  constructor(maxBytes, maxNodes, maxDepth) {
    this.maxBytes = maxBytes;
    this.remaining = maxNodes;
    this.maxDepth = maxDepth;
    this.depth = 0;
    this.size = 0;
    this.inverted = false;
    /**
     * @type {WritePlan[]}
     */
    this.writes = [];
  }
  enter() {
    if (--this.remaining < 0 || ++this.depth > this.maxDepth) {
      throw new RangeError('compute codec traversal limit');
    }
  }
  leave() { this.depth--; }
  /**
   * @param {number} width
   */
  reserve(width) {
    if (width > this.maxBytes - this.size) throw new RangeError('compute wire size limit');
    const at = this.size;
    this.size += width;
    return at;
  }
  /**
   * @template {number | bigint} T
   * @param {number} width
   * @param {WriterScalar<T>} set
   * @param {T} value
   * @param {boolean} little
   */
  scalar(width, set, value, little) {
    const at = this.reserve(width);
    this.writes.push({at, width, set, value, little});
  }
  /**
   * @param {number} n
   */
  byte(n) { this.scalar(1, dataView.setUint8, this.inverted ? n ^ 255 : n, true); }
  /**
   * @param {number} n
   */
  count(n) {
    checkCount(n);
    this.scalar(4, dataView.setUint32, this.inverted ? ~n : n, true);
  }
  /**
   * @param {Uint8Array} bytes
   */
  put(bytes) {
    const value = stableSpan(bytes);
    const width = value.length;
    const at = this.reserve(width);
    // Later getters can detach or mutate the original buffer.
    if (width) this.writes.push({at, width, value: new Uint8Array(value), inverted: this.inverted});
  }
  /**
   * @param {unknown} value
   */
  string(value) {
    if (typeof value !== 'string') throw new TypeError('expected String');
    let width = 0;
    const room = this.maxBytes - this.size - 4;
    if (value.length > room) throw new RangeError('compute wire size limit');
    for (let i = 0; i < value.length; i++) {
      const unit = value.charCodeAt(i);
      if (unit < 0x80) width++;
      else if (unit < 0x800) width += 2;
      else if (unit < 0xd800 || unit >= 0xe000) width += 3;
      else {
        const low = value.charCodeAt(++i);
        if (unit >= 0xdc00 || !(low >= 0xdc00 && low < 0xe000)) {
          throw new TypeError('unpaired surrogate');
        }
        width += 4;
      }
      if (width > room) throw new RangeError('compute wire size limit');
    }
    this.count(width);
    const at = this.reserve(width);
    if (width) this.writes.push({at, width, value});
  }
  /**
   * @param {number} start
   */
  identity(start) {
    const key = new Uint8Array(this.size - start);
    const view = new DataView(key.buffer);
    // Only the just-written key participates in comparison.
    for (let i = this.writes.length - 1; i >= 0; i--) {
      const row = this.writes[i];
      if (row.at < start) break;
      this.writeRow(row, key, view, row.at - start);
    }
    return keyString(key);
  }
  /**
   * @param {WritePlan} row
   * @param {Uint8Array} bytes
   * @param {DataView} view
   * @param {number} at
   */
  writeRow(row, bytes, view, at) {
    if ('set' in row) {
      const set = /** @type {WriterScalar<number | bigint>} */ (row.set);
      set.call(view, at, row.value, row.little);
    } else if (typeof row.value === 'string') {
      text.encodeInto(row.value, bytes.subarray(at, at + row.width));
    } else {
      if (!('inverted' in row) || !row.inverted) bytes.set(row.value, at);
      else for (let i = 0; i < row.width; i++) bytes[at + i] = row.value[i] ^ 255;
    }
  }
  /**
   * @param {Uint8Array} bytes
   */
  writeInto(bytes) {
    if (!(bytes instanceof Uint8Array) || bytes.byteLength !== this.size) {
      throw new TypeError('expected the measured frame destination');
    }
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    for (const row of this.writes) this.writeRow(row, bytes, view, row.at);
  }
}

/**
 * @param {number} width
 * @param {number} min
 * @param {number} max
 * @param {NumberReader} get
 * @param {WriterScalar<number>} [set]
 */
function numberInteger(width, min, max, get, set) {
  const signed = min < 0;
  // Signed getters extend the sign bit, so their inversion mask is -1.
  const mask = signed ? -1 : max;
  return {
    /**
     * @param {boolean} key
     * @returns {Decode}
     */
    reader(key) {
      if (!key) return r => get.call(r.view, r.take(width), true);
      return r => {
        const value = get.call(r.view, r.take(width), false) ^ min ^ (r.inverted ? mask : 0);
        return signed ? value : value >>> 0;
      };
    },
    /**
     * @param {unknown} value
     * @param {Destination} w
     * @param {boolean} key
     */
    write(value, w, key) {
      if (typeof value !== 'number' || !Number.isInteger(value)) throw new TypeError('expected integer');
      if (value < min || value > max) throw new RangeError('integer out of range');
      const raw = key ? value ^ min : value;
      if (width === 1) {
        w.byte(raw);
      } else {
        w.scalar(width, /** @type {WriterScalar<number>} */ (set), w.inverted ? ~raw : raw, !key);
      }
    }
  };
}
/**
 * @param {bigint} min
 * @param {bigint} max
 * @param {BigReader} get
 */
function bigInteger(min, max, get) {
  const mask = min < 0n ? -1n : max;
  return {
    /**
     * @param {boolean} key
     * @returns {Decode}
     */
    reader(key) {
      if (!key) return r => get.call(r.view, r.take(8), true);
      return r => get.call(r.view, r.take(8), false) ^ min ^ (r.inverted ? mask : 0n);
    },
    /**
     * @param {unknown} value
     * @param {Destination} w
     * @param {boolean} key
     */
    write(value, w, key) {
      if (typeof value !== 'bigint') throw new TypeError('expected bigint');
      if (value < min || value > max) throw new RangeError('integer out of range');
      const raw = key ? value ^ min : value;
      w.scalar(8, dataView.setBigUint64, w.inverted ? ~raw : raw, !key);
    }
  };
}
const dataView = DataView.prototype;
/**
 * @type {Partial<Record<number, ReturnType<typeof numberInteger>>>}
 */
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
/**
 * @param {Reader} r
 * @param {boolean} key
 */
function readBytes(r, key, borrow = false) {
  if (!key) {
    const n = r.count(), bytes = r.bytes.subarray(r.take(n), r.at);
    return borrow ? bytes : new Uint8Array(bytes);
  }
  const bytes = [];
  for (;;) {
    const b = r.byte();
    if (b !== 0) bytes.push(b);
    else { const next = r.byte(); if (next === 0) return Uint8Array.from(bytes); if (next !== 255) throw new Malformed('key escape'); bytes.push(0); }
  }
}
/**
 * @param {unknown} bytes
 * @param {Destination} w
 * @param {boolean} key
 */
function writeBytes(bytes, w, key) {
  if (!(bytes instanceof Uint8Array)) throw new TypeError('expected Uint8Array');
  if (!key) { w.count(byteLength.call(bytes)); w.put(bytes); return; }
  for (const b of bytes) { w.byte(b); if (b === 0) w.byte(255); } w.byte(0); w.byte(0);
}
/**
 * @param {Uint8Array} bytes
 */
function decodeString(bytes) { try { return utf8.decode(bytes); } catch { throw new Malformed('invalid UTF-8'); } }
/**
 * @param {Uint8Array} bytes
 */
function keyString(bytes) {
  let key = ''; for (const byte of bytes) key += byte.toString(16).padStart(2,'0'); return key;
}
/**
 * @param {Reader} r
 */
function readBool(r) {
  const b = r.byte();
  if (b > 1) throw new Malformed('bool');
  return b === 1;
}
/**
 * @param {Reader} r
 */
function readChar(r) {
  const c = r.count();
  if (c > 0x10ffff || c >= 0xd800 && c <= 0xdfff) throw new Malformed('char');
  return String.fromCodePoint(c);
}
/**
 * @param {Reader} r
 */
function readF32(r) {
  const at = r.take(4), value = r.view.getFloat32(at, true);
  if (Number.isNaN(value) && r.view.getUint32(at, true) !== 0x7fc00000) throw new Malformed('noncanonical NaN');
  return value;
}
/**
 * @param {Reader} r
 */
function readF64(r) {
  const at = r.take(8), value = r.view.getFloat64(at, true);
  if (Number.isNaN(value) && r.view.getBigUint64(at, true) !== 0x7ff8000000000000n) throw new Malformed('noncanonical NaN');
  return value;
}
/**
 * @param {Decode[]} parts
 * @param {Reader} r
 */
function readParts(parts, r) {
  const values = [];
  for (const part of parts) values.push(part(r));
  return values;
}
/**
 * @param {Shape} root
 * @param {Definition[]} definitions
 * @param {boolean} key
 */
function compileReader(root, definitions, key, bounded = false) {
  /**
   * @type {Decode[]}
   */
  const readers = [];

  /**
   * @param {number} index
   * @returns {Decode}
   */
  function definition(index) {
    if (readers[index]) return readers[index];
    const d = definitions[index];
    /**
     * @type {Decode}
     */
    let read;
    readers[index] = r => read(r);
    if (d.kind === 2) {
      read = compile(d.body);
    } else if (d.kind === 0) {
      const fields = d.body.filter(field => !field.removed)
        .map(field => ({name: field.name, read: compile(field.type)}));
      read = r => {
        const out = {};
        for (const field of fields) {
          Object.defineProperty(out, field.name, {value: field.read(r), enumerable: true, writable: true, configurable: true});
        }
        return out;
      };
    } else {
      /** @type {(Decode | undefined)[]} */
      const variants = d.body.map(v => {
        if (v.removed) return undefined;
        const tag = v.name, parts = v.fields.map(compile);
        if (parts.length === 0) return () => ({tag});
        if (parts.length === 1) return r => ({tag, value: parts[0](r)});
        return r => ({tag, values: readParts(parts, r)});
      });
      read = r => {
        const variant = variants[r.count()];
        if (!variant) throw new Malformed('variant');
        return variant(r);
      };
    }
    readers[index] = read;
    return read;
  }

  /**
   * @param {Shape} t
   * @returns {Decode}
   */
  function compile(t) {
    const read = node(t);
    if (!bounded) return read;
    return r => {
      const cursor = /** @type {Reader & {remaining: number; depth: number; maxDepth: number}} */ (r);
      if (--cursor.remaining < 0 || ++cursor.depth > cursor.maxDepth) throw new Malformed('compute codec traversal limit');
      try { return read(r); } finally { cursor.depth--; }
    };
  }
  /**
   * @param {Shape} t
   * @returns {Decode}
   */
  function node(t) {
    const op = t[0];
    const integer = integers[op];
    if (integer) return integer.reader(key);
    switch (op) {
      case 0: return () => undefined;
      case 1: return readBool;
      case 2: return readChar;
      case 11: return readF32;
      case 12: return readF64;
      case 13: return r => decodeString(readBytes(r, key, true));
      case 14: {
        if (t[1][0] === 3) return r => readBytes(r, key);
        const item = compile(t[1]);
        return r => {
          const n = r.count(), out = [];
          for (let i = 0; i < n; i++) out.push(item(r));
          return out;
        };
      }
      case 15: {
        const readKey = compile(t[1]), readValue = compile(t[2]);
        return r => {
          const n = r.count(), out = new Map(), seen = new Set();
          for (let i = 0; i < n; i++) {
            const start = r.at, k = readKey(r), identity = keyString(r.bytes.subarray(start, r.at));
            if (seen.has(identity)) throw new Malformed('duplicate map key');
            seen.add(identity);
            out.set(k, readValue(r));
          }
          return out;
        };
      }
      case 16: {
        const some = compile(t[1]);
        return r => {
          const tag = r.count();
          if (tag > 1) throw new Malformed('tag');
          return tag === 0 ? {tag: 'None'} : {tag: 'Some', value: some(r)};
        };
      }
      case 17: {
        const ok = compile(t[1]), error = compile(t[2]);
        return r => {
          const tag = r.count();
          if (tag > 1) throw new Malformed('tag');
          return tag === 0 ? {tag: 'Ok', value: ok(r)} : {tag: 'Error', value: error(r)};
        };
      }
      case 18: {
        const parts = t[1].map(compile);
        return r => readParts(parts, r);
      }
      case 20: return () => { throw new Malformed('Never'); };
      case 21: {
        if (!key) return definition(/** @type {number} */ (t[1]));
        const inner = compile(/** @type {Shape} */ (t[1]));
        return r => {
          r.inverted = !r.inverted;
          try { return {value: inner(r)}; }
          finally { r.inverted = !r.inverted; }
        };
      }
      default: return definition(/** @type {number} */ (t[1]));
    }
  }

  return compile(root);
}
/**
 * @param {Shape} t
 * @param {Definition[]} defs
 * @param {unknown} value
 * @param {Destination} w
 * @param {boolean} key
 */
function write(t, defs, value, w, key) {
  if (!('enter' in w)) return writeNode(t, defs, value, w, key);
  w.enter();
  try { writeNode(t, defs, value, w, key); }
  finally { w.leave(); }
}
/**
 * @param {Shape} t
 * @param {Definition[]} defs
 * @param {unknown} value
 * @param {Destination} w
 * @param {boolean} key
 */
function writeNode(t, defs, value, w, key) {
  const op = t[0];
  const integer = integers[op];
  if (integer) { integer.write(value,w,key); return; }
  if (op === 0) { if (value !== undefined) throw new TypeError('expected unit'); return; }
  if (op === 20) throw new TypeError('Never has no values');
  if (op === 1) { if (typeof value !== 'boolean') throw new TypeError('expected bool'); w.byte(value ? 1 : 0); return; }
  if (op === 2) {
    if (typeof value !== 'string') throw new TypeError('expected char');
    const c = /** @type {number} */ (value.codePointAt(0));
    if (value.length !== (c > 0xffff ? 2 : 1) || (c >= 0xd800 && c < 0xe000)) {
      throw new TypeError('expected char');
    }
    w.count(c); return;
  }
  if (op === 11 || op === 12) {
    if (typeof value !== 'number') throw new TypeError('expected float');
    // Float rows exist only in the value schema, so inversion never applies.
    if (op === 11) {
      if (Number.isNaN(value)) w.scalar(4, dataView.setUint32, 0x7fc00000, true);
      else w.scalar(4, dataView.setFloat32, value, true);
    } else {
      if (Number.isNaN(value)) w.scalar(8, dataView.setBigUint64, 0x7ff8000000000000n, true);
      else w.scalar(8, dataView.setFloat64, value, true);
    }
    return;
  }
  if (op === 13) { w.string(value,key); return; }
  if (op === 14) {
    if (t[1][0] === 3) { writeBytes(value,w,key); return; }
    if (!Array.isArray(value)) throw new TypeError('expected List');
    const n = value.length;
    w.count(n);
    for (let i = 0; i < n; i++) write(t[1],defs,value[i],w,key);
    return;
  }
  if (op === 15) {
    if (!(value instanceof Map)) throw new TypeError('expected Map');
    const seen = new Set(), n = value.size;
    w.count(n);
    for (const [k,v] of value) {
      if (seen.size >= n) throw new TypeError('map changed during encoding');
      const start = w.size;
      write(t[1],defs,k,w,key);
      const identity = w.identity(start);
      if (seen.has(identity)) throw new TypeError('duplicate map key'); seen.add(identity);
      write(t[2],defs,v,w,key);
    }
    if (seen.size !== n) throw new TypeError('map changed during encoding');
    return;
  }
  if (op === 16 || op === 17) {
    const variant = /** @type {{tag: string; value?: unknown}} */ (value);
    const names = op === 16 ? ['None','Some'] : ['Ok','Error'], tag = names.indexOf(variant?.tag);
    if (tag < 0) throw new TypeError('unknown tag'); w.count(tag);
    if (op === 17 || tag === 1) write(/** @type {Shape} */ (t[op === 16 ? 1 : tag + 1]),defs,variant.value,w,key); return;
  }
  if (op === 21 && key) {
    w.inverted = !w.inverted;
    const reversed = /** @type {{value: unknown}} */ (value);
    try { write(/** @type {Shape} */ (t[1]),defs,reversed.value,w,key); }
    finally { w.inverted = !w.inverted; }
    return;
  }
  if (op === 18) {
    if (!Array.isArray(value) || value.length !== t[1].length) throw new TypeError('tuple arity');
    t[1].forEach((part,i) => write(part,defs,value[i],w,key)); return;
  }
  const d = defs[/** @type {number} */ (t[1])];
  if (d.kind === 2) { write(d.body,defs,value,w,key); return; }
  if (d.kind === 0) {
    const record = /** @type {Record<string, unknown>} */ (value);
    for (const field of d.body) if (!field.removed) write(field.type,defs,record[field.name],w,key);
    return;
  }
  const variant = /** @type {{tag: string; value?: unknown; values?: unknown[]}} */ (value);
  const name = variant?.tag;
  const tag = d.body.findIndex(v => !v.removed && v.name === name);
  if (tag < 0) throw new TypeError('unknown variant'); w.count(tag);
  const fields = d.body[tag].fields;
  const values = fields.length === 1 ? [variant.value] : fields.length === 0 ? [] : variant.values;
  if (!Array.isArray(values) || values.length !== fields.length) throw new TypeError('variant arity');
  fields.forEach((part,i) => write(part,defs,values[i],w,key));
}
/**
 * @template T
 * @param {unknown[]} root
 * @param {unknown[]} [definitions]
 * @param {boolean} [key]
 * @returns {{encode(value: T): Uint8Array; decode(bytes: Uint8Array): T}}
 */
export function makeCodec(root, definitions = [], key = false) {
  const shape = /** @type {Shape} */ (root);
  const defs = /** @type {Definition[]} */ (definitions);
  const read = compileReader(shape, defs, key);
  return Object.freeze({
    encode(value) { const w = new Writer(); write(shape,defs,value,w,key); return w.finish(); },
    decode(bytes) { const r = new Reader(bytes); const value = read(r); r.done(); return /** @type {T} */ (value); }
  });
}
/**
 * @param {Descriptor} descriptor
 * @param {Pick<Limits, "maxNodes" | "maxDepth">} limits
 * @returns {(bytes: Uint8Array) => unknown}
 */
export function boundedDecoder({root, definitions}, {maxNodes, maxDepth}) {
  const read = compileReader(/** @type {Shape} */ (root), /** @type {Definition[]} */ (definitions), false, true);
  return bytes => {
    const r = new Reader(bytes);
    Object.assign(r, {remaining:maxNodes, depth:0, maxDepth});
    const value = read(r);
    r.done();
    return value;
  };
}
/**
 * @param {unknown[]} root
 * @param {unknown[]} definitions
 * @param {unknown} value
 * @param {Limits} limits
 */
export function planValue(root, definitions, value, limits) {
  return planArguments([{root, definitions}], [value], limits);
}
/**
 * @param {Descriptor[]} parameters
 * @param {unknown[]} values
 * @param {Limits} limits
 */
export function planArguments(parameters, values, {maxBytes, maxNodes, maxDepth}) {
  if (parameters.length !== values.length) throw new TypeError('compute argument count');
  if (![maxBytes, maxNodes, maxDepth].every(n => Number.isSafeInteger(n) && n >= 0)) {
    throw new RangeError('invalid compute codec limit');
  }
  const plan = new FixedPlan(maxBytes, maxNodes, maxDepth);
  parameters.forEach(({root, definitions}, i) => write(/** @type {Shape} */ (root), /** @type {Definition[]} */ (definitions), values[i], plan, false));
  return Object.freeze({size: plan.size, writeInto: (/** @type {Uint8Array} */ bytes) => plan.writeInto(bytes)});
}
export const values = Object.freeze(Object.fromEntries(['unit','bool','char','u8','u16','u32','u64','i8','i16','i32','i64','f32','f64','string'].map((name,op) => [name,makeCodec([op])]).concat([['bytes',makeCodec([14,[3]])]])));
const keyTags = {bool:1,u8:3,u16:4,u32:5,u64:6,i8:7,i16:8,i32:9,i64:10,string:13};
export const keys = Object.freeze(Object.fromEntries(Object.entries(keyTags).map(([name, op]) => [name,makeCodec([op],[],true)]).concat([['bytes',makeCodec([14,[3]],[],true)]])));
export const frameDefinitions = [{"arguments":[],"body":[{"fields":[[16,[14,[3]]],[14,[19,1]],[19,3]],"name":"Hello","removed":false},{"fields":[[14,[19,4]],[14,[19,6]]],"name":"Call","removed":false},{"fields":[[5],[5],[14,[3]],[16,[14,[3]]]],"name":"Subscribe","removed":false},{"fields":[[5]],"name":"Unsubscribe","removed":false},{"fields":[[19,7],[6],[19,8],[5],[6],[14,[3]],[13],[6],[6],[6]],"name":"Welcome","removed":false},{"fields":[[19,9]],"name":"Placed","removed":false},{"fields":[[6],[14,[19,10]],[14,[19,13]],[14,[19,19]]],"name":"Batch","removed":false},{"fields":[[5],[19,14]],"name":"Ended","removed":false},{"fields":[[6],[14,[19,13]],[14,[19,19]]],"name":"Reset","removed":false},{"fields":[[5],[16,[14,[3]]]],"name":"Set","removed":false},{"fields":[[5],[16,[5]],[14,[3]]],"name":"Send","removed":false},{"fields":[[14,[19,20]]],"name":"Live","removed":false},{"fields":[[6],[19,3],[6],[6]],"name":"Window","removed":false},{"fields":[[6],[19,8]],"name":"Credit","removed":false},{"fields":[[6],[5],[5]],"name":"WindowRefused","removed":false},{"fields":[[6],[6]],"name":"SubjectTooLong","removed":false}],"kind":1,"name":"runner.runner.Frame"},{"arguments":[],"body":[{"name":"identity","removed":false,"type":[14,[3]]},{"name":"args_fp","removed":false,"type":[6]},{"name":"result_fp","removed":false,"type":[6]},{"name":"recovery","removed":false,"type":[16,[19,2]]}],"kind":0,"name":"runner.runner.Want"},{"arguments":[],"body":[{"fields":[],"name":"Recovered","removed":false},{"fields":[],"name":"Unrecovered","removed":false},{"fields":[],"name":"Participating","removed":false}],"kind":1,"name":"runner.runner.Recovery"},{"arguments":[],"body":[{"name":"calls","removed":false,"type":[5]},{"name":"byte_count","removed":false,"type":[6]},{"name":"head_bytes","removed":false,"type":[5]}],"kind":0,"name":"runner.runner.WindowWant"},{"arguments":[],"body":[{"name":"stream","removed":false,"type":[19,5]},{"name":"p","removed":false,"type":[6]},{"name":"slot","removed":false,"type":[5]},{"name":"deadline_ms","removed":false,"type":[5]},{"name":"arg","removed":false,"type":[14,[3]]}],"kind":0,"name":"runner.runner.CallItem"},{"arguments":[],"body":[{"name":"t","removed":false,"type":[6]},{"name":"n","removed":false,"type":[6]}],"kind":0,"name":"store.store.StreamId"},{"arguments":[],"body":[{"name":"id","removed":false,"type":[6]},{"name":"slot","removed":false,"type":[5]},{"name":"deadline_ms","removed":false,"type":[5]},{"name":"arg","removed":false,"type":[14,[3]]}],"kind":0,"name":"runner.runner.LocalItem"},{"arguments":[],"body":[{"name":"issuer","removed":false,"type":[3]},{"name":"subject","removed":false,"type":[14,[3]]}],"kind":0,"name":"store.store.Caller"},{"arguments":[],"body":[{"name":"calls","removed":false,"type":[6]},{"name":"byte_count","removed":false,"type":[6]},{"name":"share_calls","removed":false,"type":[5]},{"name":"share_bytes","removed":false,"type":[6]}],"kind":0,"name":"runner.runner.CallCredit"},{"arguments":[],"body":[{"fields":[[5]],"name":"Ready","removed":false},{"fields":[[5],[14,[3]]],"name":"Resolve","removed":false},{"fields":[],"name":"Gone","removed":false}],"kind":1,"name":"runner.runner.Entry"},{"arguments":[],"body":[{"fields":[[5],[14,[3]],[14,[19,11]]],"name":"Complete","removed":false},{"fields":[[5],[16,[14,[3]]],[14,[19,11]],[14,[19,12]]],"name":"Delta","removed":false}],"kind":1,"name":"runner.runner.Group"},{"arguments":[],"body":[{"name":"slot","removed":false,"type":[4]},{"name":"key","removed":false,"type":[14,[3]]},{"name":"value","removed":false,"type":[16,[14,[3]]]}],"kind":0,"name":"runner.runner.Row"},{"arguments":[],"body":[{"name":"order","removed":false,"type":[5]},{"name":"payload","removed":false,"type":[14,[3]]}],"kind":0,"name":"runner.runner.GroupEvent"},{"arguments":[],"body":[{"name":"stream","removed":false,"type":[19,5]},{"name":"p","removed":false,"type":[6]},{"name":"outcome","removed":false,"type":[19,14]}],"kind":0,"name":"runner.runner.Done"},{"arguments":[],"body":[{"fields":[[14,[3]]],"name":"Returned","removed":false},{"fields":[[19,15]],"name":"Failed","removed":false},{"fields":[[19,17]],"name":"Refused","removed":false},{"fields":[],"name":"Abandoned","removed":false},{"fields":[],"name":"InDoubt","removed":false}],"kind":1,"name":"runner.runner.Outcome"},{"arguments":[],"body":[{"fields":[[5]],"name":"Raised","removed":false},{"fields":[[19,16]],"name":"OutOfBytes","removed":false},{"fields":[[6]],"name":"OutOfTime","removed":false},{"fields":[],"name":"Gone","removed":false},{"fields":[[13]],"name":"Conflict","removed":false}],"kind":1,"name":"runner.runner.Fault"},{"arguments":[],"body":[{"name":"requested","removed":false,"type":[6]},{"name":"available","removed":false,"type":[6]}],"kind":0,"name":"runner.runner.Room"},{"arguments":[],"body":[{"fields":[],"name":"NoEntry","removed":false},{"fields":[[19,18]],"name":"Malformed","removed":false},{"fields":[],"name":"Overloaded","removed":false},{"fields":[],"name":"Deadline","removed":false},{"fields":[[19,16]],"name":"Budget","removed":false},{"fields":[],"name":"NotAllowed","removed":false},{"fields":[],"name":"RequestMismatch","removed":false},{"fields":[],"name":"HistoryUnavailable","removed":false},{"fields":[[6]],"name":"StreamFuture","removed":false}],"kind":1,"name":"runner.runner.Refusal"},{"arguments":[],"body":[{"name":"kind","removed":false,"type":[5]},{"name":"at","removed":false,"type":[6]}],"kind":0,"name":"runner.runner.Bad"},{"arguments":[],"body":[{"name":"id","removed":false,"type":[6]},{"name":"outcome","removed":false,"type":[19,14]}],"kind":0,"name":"runner.runner.LocalDone"},{"arguments":[],"body":[{"name":"sub","removed":false,"type":[5]},{"name":"kind","removed":false,"type":[19,21]},{"name":"incarnation","removed":false,"type":[18,[[6],[6]]]},{"name":"revision","removed":false,"type":[6]},{"name":"snapshot","removed":false,"type":[1]},{"name":"joined","removed":false,"type":[14,[18,[[5],[19,7]]]]},{"name":"states","removed":false,"type":[14,[18,[[5],[16,[14,[3]]]]]]},{"name":"msgs","removed":false,"type":[14,[18,[[5],[1],[14,[3]]]]]},{"name":"left","removed":false,"type":[14,[5]]},{"name":"gap","removed":false,"type":[5]},{"name":"lost","removed":false,"type":[5]}],"kind":0,"name":"runner.runner.Part"},{"arguments":[],"body":[{"fields":[[16,[5]]],"name":"Complete","removed":false},{"fields":[],"name":"Delta","removed":false},{"fields":[[19,22]],"name":"Waiting","removed":false}],"kind":1,"name":"runner.runner.PartKind"},{"arguments":[],"body":[{"fields":[],"name":"RoomSeats","removed":false},{"fields":[],"name":"RosterBytes","removed":false},{"fields":[],"name":"PeerIds","removed":false},{"fields":[],"name":"AdmissionIds","removed":false}],"kind":1,"name":"runner.runner.RoomFullReason"}];
export const Frame = makeCodec([19,0], frameDefinitions);
export const Want = makeCodec([19,1], frameDefinitions);
export const Recovery = makeCodec([19,2], frameDefinitions);
export const WindowWant = makeCodec([19,3], frameDefinitions);
export const CallItem = makeCodec([19,4], frameDefinitions);
export const StreamId = makeCodec([19,5], frameDefinitions);
export const LocalItem = makeCodec([19,6], frameDefinitions);
export const Caller = makeCodec([19,7], frameDefinitions);
export const CallCredit = makeCodec([19,8], frameDefinitions);
export const Entry = makeCodec([19,9], frameDefinitions);
export const Group = makeCodec([19,10], frameDefinitions);
export const Row = makeCodec([19,11], frameDefinitions);
export const GroupEvent = makeCodec([19,12], frameDefinitions);
export const Done = makeCodec([19,13], frameDefinitions);
export const Outcome = makeCodec([19,14], frameDefinitions);
export const Fault = makeCodec([19,15], frameDefinitions);
export const Room = makeCodec([19,16], frameDefinitions);
export const Refusal = makeCodec([19,17], frameDefinitions);
export const Bad = makeCodec([19,18], frameDefinitions);
export const LocalDone = makeCodec([19,19], frameDefinitions);
export const Part = makeCodec([19,20], frameDefinitions);
export const PartKind = makeCodec([19,21], frameDefinitions);
export const RoomFullReason = makeCodec([19,22], frameDefinitions);
