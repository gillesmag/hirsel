// @ts-nocheck
import {boundedDecoder, planArguments, stableSpan} from './codec.js';

const utf8 = new TextDecoder('utf-8', {fatal: true});
const kindNames = ['None','Overflow','Bounds','Division','Unwrap','Fail','Cancelled','Capacity','OutOfTime','Stack'];
const frameKinds = ['Truncated','Invalid','Utf8','Duplicate','Trailing','Schema','Value','CountOverflow'];
const hex = bytes => Array.from(new Uint8Array(bytes), b => b.toString(16).padStart(2,'0')).join('');
const digest = async (crypto, bytes) => hex(await crypto.subtle.digest('SHA-256', bytes));
const bufferLength = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'byteLength').get;
const typed = Object.getPrototypeOf(Uint8Array.prototype);
const typedBuffer = Object.getOwnPropertyDescriptor(typed, 'buffer').get;
const typedLength = Object.getOwnPropertyDescriptor(typed, 'byteLength').get;

function snapshot(source) {
  if (source instanceof Uint8Array) {
    return new Uint8Array(stableSpan(source));
  }
  bufferLength.call(source);
  return new Uint8Array(new Uint8Array(source));
}

class EngineFault extends Error {
  constructor(message, cause) {
    super(message, {cause});
    this.code = 'EngineFault';
  }
}
function fault(message, cause) { return new EngineFault(message,cause); }
function requireAbi(condition, message) {
  if (!condition) throw fault(message);
}
function counter(n) {
  if (typeof n !== 'bigint' || n < 0n || n > 0xffffffffffffffffn) throw new TypeError('expected u64 limit');
  return n;
}
function zero(words, from, to) {
  for (let i = from; i < to; i++) if (words[i] !== 0) return false;
  return true;
}
// Intrinsic getters refuse SharedArrayBuffer without allocating a view.
function ownedLength(bytes, message) {
  if (!(bytes instanceof Uint8Array)) throw new TypeError(message);
  bufferLength.call(typedBuffer.call(bytes));
  return typedLength.call(bytes);
}

// Built once per instance and reused, so an encoded call allocates nothing.
function instance(module, descriptor) {
  const guest = new WebAssembly.Instance(module, {}).exports;
  const buffer = guest.memory.buffer;
  const e = Object.create(null);
  for (const name of ['hc_control','hc_begin','hc_run','hc_detail','hc_release']) {
    const f = guest[name];
    // Fixed arity: a rest array would allocate on every call. Wasm ignores extra arguments.
    e[name] = (a, b, c, d, x, y) => {
      try { return f(a, b, c, d, x, y); }
      catch (error) { throw fault(name + ' trapped', error); }
    };
  }
  const dv = new DataView(buffer);
  const memory = new Uint8Array(buffer);
  const base = e.hc_control() >>> 0;
  requireAbi(base > 0 && base + 32 <= buffer.byteLength, 'invalid control address');
  const words = new Uint32Array(8);
  function control(phase) {
    for (let i = 0; i < 8; i++) words[i] = dv.getUint32(base + 4*i, true);
    requireAbi(words[0] === 1 && words[1] === phase, 'invalid compute phase');
    return words;
  }
  function checkSpan(at, n) {
    requireAbi((n === 0 || at > 0) && at <= buffer.byteLength && n <= buffer.byteLength - at,
      'invalid compute span');
  }
  function span(at, n) {
    checkSpan(at, n);
    return new Uint8Array(buffer, at, n);
  }
  function clear() {
    requireAbi(zero(control(0), 2, 8), 'invalid idle control');
  }
  clear();
  function details(status) {
    const first = control(3);
    requireAbi(zero(first, 2, 6), 'partial result on failure');
    const firstKind = first[6], firstSite = first[7];
    if (status === 5) {
      requireAbi(firstKind === 0, 'invalid wire refusal');
      return {tag:'Refused', error:{kind:'WireLimit'}};
    }
    const causes = [];
    // A distinct nonempty cause cell fits in linear memory for each entry.
    for (let i = 0; i <= buffer.byteLength / 32; i++) {
      const code = e.hc_detail(i);
      if (code === 6) {
        requireAbi(causes.length > 0 && zero(control(3), 4, 8), 'invalid end of details');
        return status === 1 ? {tag:'Refused',error:causes[0]} : {tag:'Failed',causes};
      }
      requireAbi(code === 0, 'invalid detail status');
      const row3 = control(3);
      const at = row3[4], n = row3[5], kind = row3[6], site = row3[7];
      requireAbi(n === 32 && (!i ? kind === firstKind && site === firstSite : true), 'invalid detail header');
      const record = span(at,n);
      const row = new DataView(buffer,record.byteOffset,32);
      requireAbi(row.getUint32(0,true) === kind && row.getUint32(4,true) === site, 'invalid detail record');
      const a = row.getBigUint64(8,true), b = row.getBigUint64(16,true);
      if (status === 1) {
        requireAbi(i === 0 && frameKinds[kind-16] !== undefined, 'invalid codec refusal');
        causes.push({kind:frameKinds[kind-16], offset:a});
      } else {
        requireAbi(kind > 0 && kind < kindNames.length && site <= descriptor.sites.length, 'invalid failure kind or site');
        const cause = {kind:kindNames[kind], site};
        if (kind === 7) Object.assign(cause, {requested:a, available:b});
        if (kind === 8) cause.steps = a;
        if (kind === 4 || kind === 5) cause.message = utf8.decode(span(row.getUint32(24,true), row.getUint32(28,true)));
        causes.push(cause);
      }
    }
    throw fault('unterminated detail sequence');
  }
  return {e, memory, control, checkSpan, span, clear, details};
}

export async function load(source, {crypto = globalThis.crypto} = {}) {
  if (typeof Response !== 'undefined' && source instanceof Response) {
    if (!source.ok) throw new Error('unsuccessful compute response');
    source = await source.arrayBuffer();
  }
  const binary = snapshot(source);
  if (await digest(crypto, binary) !== artifactHash) throw new Error('compute artifact digest mismatch');
  const module = await WebAssembly.compile(binary);
  const sections = WebAssembly.Module.customSections(module,'hirsel.compute.v1');
  if (sections.length !== 1) throw new Error('missing or repeated compute descriptor');
  const {descriptor, sha256} = JSON.parse(utf8.decode(sections[0]));
  if (sha256 !== descriptorHash || await digest(crypto, new TextEncoder().encode(JSON.stringify(descriptor))) !== sha256)
    throw new Error('compute descriptor digest mismatch');
  // The digest binds the signatures verified by the compiler's final Wasm validator.
  const exports = WebAssembly.Module.exports(module).map(e => e.name+'/'+e.kind).sort();
  if (exports.join() !== 'hc_begin/function,hc_control/function,hc_detail/function,hc_release/function,hc_run/function,memory/memory'
      || WebAssembly.Module.imports(module).length) throw new Error('invalid compute ABI exports');
  let live = instance(module, descriptor), busy = false;
  const wire = {maxBytes:descriptor.wireBytes, maxNodes:descriptor.maxNodes, maxDepth:descriptor.maxDepth};
  const key = new Uint8Array(16), keyWords = new DataView(key.buffer);
  function stop() {
    const row = live.control(4);
    requireAbi(zero(row, 2, 6) && row[6] === 32 && row[7] === 0, 'invalid terminal stop');
    live = undefined;
    return {tag:'Stopped',reason:'HostMemory'};
  }
  // `args` is null for an encoded call, which writes into `dest` and returns the length.
  function execute(entry, limits, frame, args, dest, result) {
    if (busy) throw new Error('reentrant compute call');
    busy = true;
    let staged = false;
    try {
      const bytes = counter(limits?.bytes), steps = counter(limits?.steps);
      let plan, size;
      if (!args) {
        size = ownedLength(frame, 'expected an encoded argument tuple');
        ownedLength(dest, 'expected a destination Uint8Array');
        if (size > descriptor.wireBytes) return {tag:'Refused',error:{kind:'WireLimit'}};
      } else {
        plan = planArguments(entry.parameters, args, wire);
        size = plan.size;
      }
      live ??= instance(module, descriptor);
      const {e, memory, control, checkSpan, span, details} = live;
      let keyLo = 0n, keyHi = 0n;
      if (descriptor.mapKey) {
        crypto.getRandomValues(key);
        keyLo = keyWords.getBigUint64(0,true);
        keyHi = keyWords.getBigUint64(8,true);
      }
      let status = e.hc_begin(entry.id,size,bytes,steps,keyLo,keyHi);
      if (status === 3) return stop();
      requireAbi(status === 0, 'invalid begin status');
      staged = true;
      const input = control(1);
      const inputAt = input[2];
      requireAbi(input[3] === size && zero(input, 4, 8), 'invalid staged size');
      checkSpan(inputAt, size);
      if (plan) plan.writeInto(span(inputAt, size));
      else memory.set(frame, inputAt);
      status = e.hc_run();
      if (status === 3) { staged = false; return stop(); }
      if (status === 1 || status === 2 || status === 5) return details(status);
      requireAbi(status === 0, 'invalid run status');
      const row = control(2);
      const at = row[4], n = row[5];
      requireAbi(row[2] === 0 && row[3] === 0 && n <= descriptor.wireBytes && row[6] === 0 && row[7] === 0, 'invalid result header');
      checkSpan(at, n);
      if (plan) return {tag:'Returned',value:result(span(at, n))};
      if (n > typedLength.call(dest)) return {tag:'Refused',error:{kind:'Destination',required:n}};
      for (let i = 0; i < n; i++) dest[i] = memory[at + i];
      return n;
    } catch (error) {
      if (error instanceof EngineFault) {
        staged = false;
        live = undefined;
        throw fault('compute instance retired',error);
      }
      throw error;
    } finally {
      try {
        if (staged && live) {
          requireAbi(live.e.hc_release() === 0, 'invalid release status');
          live.clear();
        }
      } catch (error) {
        live = undefined;
        throw fault('compute release failed',error);
      } finally { busy = false; }
    }
  }
  const call = Object.create(null), rawInto = Object.create(null);
  for (const entry of descriptor.entries) {
    const result = boundedDecoder(entry.result,descriptor);
    const bind = (tree, f) => {
      let ns = tree;
      for (const part of entry.path.slice(0,-1)) ns = ns[part] ??= Object.create(null);
      ns[entry.path.at(-1)] = f;
    };
    bind(call, (...args) => execute(entry, args.pop(), null, args, null, result));
    bind(rawInto, (dest, frame, limits) => execute(entry, limits, frame, null, dest, null));
  }
  return {call,rawInto};
}
