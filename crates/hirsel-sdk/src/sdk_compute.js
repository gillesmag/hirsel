/** @import {CodecDescriptor} from './codec.js' */
/** @import {Binding, BoundaryError, Cause, Limits, LoadOptions, Outcome} from './index.js' */
/** @typedef {{id: number; path: string[]; parameters: CodecDescriptor[]; result: CodecDescriptor}} Entry */
/** @typedef {{entries: Entry[]; sites: unknown[]; wireBytes: number; maxNodes: number; maxDepth: number; mapKey: boolean}} Descriptor */
/** @typedef {'hc_control' | 'hc_begin' | 'hc_run' | 'hc_detail' | 'hc_release'} GuestOperation */
/** @typedef {Record<GuestOperation, (...args: (number | bigint)[]) => number>} GuestAbi */
import {boundedDecoder, planArguments, stableSpan} from './codec.js';

const utf8 = new TextDecoder('utf-8', {fatal: true});
const kindNames = /** @type {const} */ (['None','Overflow','Bounds','Division','Unwrap','Fail','Cancelled','Capacity','OutOfTime','Stack']);
const frameKinds = /** @type {const} */ (['Truncated','Invalid','Utf8','Duplicate','Trailing','Schema','Value','CountOverflow']);
/**
 * @param {ArrayBuffer} bytes
 */
const hex = bytes => Array.from(new Uint8Array(bytes), b => b.toString(16).padStart(2,'0')).join('');
/**
 * @param {NonNullable<LoadOptions["crypto"]>} crypto
 * @param {Uint8Array<ArrayBuffer>} bytes
 */
const digest = async (crypto, bytes) => hex(await crypto.subtle.digest('SHA-256', bytes));
const bufferLength = (/** @type {{get: (this: ArrayBuffer) => number}} */ (Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'byteLength'))).get;

/**
 * @param {Uint8Array | ArrayBuffer} source
 */
function snapshot(source) {
  if (source instanceof Uint8Array) {
    return new Uint8Array(stableSpan(source));
  }
  bufferLength.call(source);
  return new Uint8Array(new Uint8Array(source));
}

class EngineFault extends Error {
  /**
   * @param {string} message
   * @param {unknown} [cause]
   */
  constructor(message, cause) {
    super(message, {cause});
    this.code = 'EngineFault';
  }
}
/**
 * @param {string} message
 * @param {unknown} [cause]
 */
function fault(message, cause) { return new EngineFault(message,cause); }
/**
 * @param {boolean} condition
 * @param {string} message
 * @returns {asserts condition}
 */
function requireAbi(condition, message) {
  if (!condition) throw fault(message);
}
/**
 * @param {unknown} n
 */
function counter(n) {
  if (typeof n !== 'bigint' || n < 0n || n > 0xffffffffffffffffn) throw new TypeError('expected u64 limit');
  return n;
}

/**
 * @param {WebAssembly.Module} module
 * @param {Descriptor} descriptor
 */
function instance(module, descriptor) {
  const guest = /** @type {GuestAbi & {memory: WebAssembly.Memory}} */ (new WebAssembly.Instance(module, {}).exports);
  const buffer = guest.memory.buffer;
  /**
   * @type {GuestAbi}
   */
  const e = Object.create(null);
  for (const name of /** @type {const} */ (['hc_control','hc_begin','hc_run','hc_detail','hc_release'])) {
    e[name] = (...args) => {
      try { return guest[name](...args); }
      catch (error) { throw fault(name + ' trapped', error); }
    };
  }
  const dv = new DataView(buffer);
  const base = e.hc_control() >>> 0;
  requireAbi(base > 0 && base + 32 <= buffer.byteLength, 'invalid control address');
  /**
   * @param {number} phase
   */
  function control(phase) {
    const words = Array.from({length:8}, (_, i) => dv.getUint32(base + 4*i, true));
    requireAbi(words[0] === 1 && words[1] === phase, 'invalid compute phase');
    return words;
  }
  /**
   * @param {number} at
   * @param {number} n
   */
  function span(at, n) {
    requireAbi((n === 0 || at > 0) && at <= buffer.byteLength && n <= buffer.byteLength - at,
      'invalid compute span');
    return new Uint8Array(buffer, at, n);
  }
  /**
   * @param {number[]} words
   */
  function clear(words) {
    requireAbi(words.slice(2).every(n => n === 0), 'invalid idle control');
  }
  clear(control(0));
  /**
   * @param {number} status
   * @returns {Outcome<never>}
   */
  function details(status) {
    const first = control(3);
    requireAbi(first.slice(2,6).every(n => n === 0), 'partial result on failure');
    if (status === 5) {
      requireAbi(first[6] === 0, 'invalid wire refusal');
      return {tag:'Refused', error:{kind:'WireLimit'}};
    }
    /**
     * @type {(Cause | BoundaryError)[]}
     */
    const causes = [];
    // A distinct nonempty cause cell fits in linear memory for each entry.
    for (let i = 0; i <= buffer.byteLength / 32; i++) {
      const code = e.hc_detail(i);
      if (code === 6) {
        requireAbi(causes.length > 0 && control(3).slice(4).every(n => n === 0), 'invalid end of details');
        return status === 1
          ? {tag:'Refused',error:/** @type {BoundaryError} */ (causes[0])}
          : {tag:'Failed',causes:/** @type {Cause[]} */ (causes)};
      }
      requireAbi(code === 0, 'invalid detail status');
      const [, , , , at, n, kind, site] = control(3);
      requireAbi(n === 32 && (!i ? kind === first[6] && site === first[7] : true), 'invalid detail header');
      const record = span(at,n);
      const row = new DataView(buffer,record.byteOffset,32);
      requireAbi(row.getUint32(0,true) === kind && row.getUint32(4,true) === site, 'invalid detail record');
      const a = row.getBigUint64(8,true), b = row.getBigUint64(16,true);
      if (status === 1) {
        requireAbi(i === 0 && frameKinds[kind-16] !== undefined, 'invalid codec refusal');
        causes.push({kind:frameKinds[kind-16], offset:a});
      } else {
        requireAbi(kind > 0 && kind < kindNames.length && site <= descriptor.sites.length, 'invalid failure kind or site');
        const cause = /** @type {Cause & {steps?: bigint; message?: string}} */ ({kind:kindNames[kind], site});
        if (kind === 7) Object.assign(cause, {requested:a, available:b});
        if (kind === 8) cause.steps = a;
        if (kind === 4 || kind === 5) cause.message = utf8.decode(span(row.getUint32(24,true), row.getUint32(28,true)));
        causes.push(cause);
      }
    }
    throw fault('unterminated detail sequence');
  }
  return {e, control, span, clear, details};
}

/**
 * @param {Uint8Array | ArrayBuffer | Response} source
 * @param {LoadOptions} [options]
 * @returns {Promise<Binding>}
 */
export async function load(source, {crypto = globalThis.crypto} = {}) {
  if (typeof Response !== 'undefined' && source instanceof Response) {
    if (!source.ok) throw new Error('unsuccessful compute response');
    source = await source.arrayBuffer();
  }
  const binary = snapshot(/** @type {Uint8Array | ArrayBuffer} */ (source));
  if (await digest(crypto, binary) !== artifactHash) throw new Error('compute artifact digest mismatch');
  const module = await WebAssembly.compile(binary);
  const sections = WebAssembly.Module.customSections(module,'hirsel.compute.v1');
  if (sections.length !== 1) throw new Error('missing or repeated compute descriptor');
  /** @type {{descriptor: Descriptor; sha256: string}} */
  const {descriptor, sha256} = JSON.parse(utf8.decode(sections[0]));
  if (sha256 !== descriptorHash || await digest(crypto, new TextEncoder().encode(JSON.stringify(descriptor))) !== sha256)
    throw new Error('compute descriptor digest mismatch');
  // The digest binds the signatures verified by the compiler's final Wasm validator.
  const exports = WebAssembly.Module.exports(module).map(e => e.name+'/'+e.kind).sort();
  if (exports.join() !== 'hc_begin/function,hc_control/function,hc_detail/function,hc_release/function,hc_run/function,memory/memory'
      || WebAssembly.Module.imports(module).length) throw new Error('invalid compute ABI exports');
  /** @type {ReturnType<typeof instance> | undefined} */
  let live = instance(module, descriptor);
  let busy = false;
  const call = Object.create(null), raw = Object.create(null);
  /**
   * @param {Entry} entry
   * @param {(bytes: Uint8Array) => unknown} result
   * @param {boolean} encoded
   * @param {unknown[]} args
   * @returns {Outcome<unknown>}
   */
  function invoke(entry, result, encoded, args) {
    if (busy) throw new Error('reentrant compute call');
    busy = true;
    let staged = false;
    try {
      const limits = /** @type {Limits | undefined} */ (args.pop());
      const bytes = counter(limits?.bytes), steps = counter(limits?.steps);
      /**
       * @type {ReturnType<typeof planArguments>}
       */
      let plan;
      if (encoded) {
        if (args.length !== 1 || !(args[0] instanceof Uint8Array)) throw new TypeError('expected an encoded argument tuple');
        const frame = stableSpan(args[0]);
        if (frame.byteLength > descriptor.wireBytes) return {tag:'Refused',error:{kind:'WireLimit'}};
        plan = {size:frame.byteLength, writeInto: dest => dest.set(frame)};
      } else {
        plan = planArguments(entry.parameters, args, {maxBytes:descriptor.wireBytes,
          maxNodes:descriptor.maxNodes,maxDepth:descriptor.maxDepth});
      }
      live ??= instance(module, descriptor);
      const {e, control, span, details} = live;
      /**
       * @returns {Outcome<never>}
       */
      function stop() {
        const row = control(4);
        requireAbi(row.slice(2,6).every(n => n === 0) && row[6] === 32 && row[7] === 0, 'invalid terminal stop');
        staged = false;
        live = undefined;
        return {tag:'Stopped',reason:'HostMemory'};
      }
      let keyLo = 0n, keyHi = 0n;
      if (descriptor.mapKey) {
        const key = new Uint8Array(16);
        crypto.getRandomValues(key);
        const words = new DataView(key.buffer);
        keyLo = words.getBigUint64(0,true);
        keyHi = words.getBigUint64(8,true);
      }
      let status = e.hc_begin(entry.id,plan.size,bytes,steps,keyLo,keyHi);
      if (status === 3) return stop();
      requireAbi(status === 0, 'invalid begin status');
      staged = true;
      const input = control(1);
      requireAbi(input[3] === plan.size && input.slice(4).every(n => n === 0), 'invalid staged size');
      plan.writeInto(span(input[2],input[3]));
      status = e.hc_run();
      if (status === 3) return stop();
      if (status === 1 || status === 2 || status === 5) return details(status);
      requireAbi(status === 0, 'invalid run status');
      const row = control(2);
      requireAbi(row[2] === 0 && row[3] === 0 && row[5] <= descriptor.wireBytes && row[6] === 0 && row[7] === 0, 'invalid result header');
      const data = span(row[4],row[5]);
      return {tag:'Returned',value:encoded ? new Uint8Array(data) : result(data)};
    } catch (error) {
      if (error instanceof EngineFault) {
        staged = false;
        live = undefined;
        throw fault('compute instance retired',error);
      }
      throw error;
    } finally {
      try {
        if (staged) {
          const current = /** @type {ReturnType<typeof instance>} */ (live);
          requireAbi(current.e.hc_release() === 0, 'invalid release status');
          current.clear(current.control(0));
        }
      } catch (error) {
        live = undefined;
        throw fault('compute release failed',error);
      } finally { busy = false; }
    }
  }
  for (const entry of descriptor.entries) {
    const result = boundedDecoder(entry.result,descriptor);
    for (const encoded of [false, true]) {
      let ns = encoded ? raw : call;
      for (const part of entry.path.slice(0,-1)) ns = ns[part] ??= Object.create(null);
      ns[/** @type {string} */ (entry.path.at(-1))] = (/** @type {unknown[]} */ ...args) => invoke(entry,result,encoded,args);
    }
  }
  return {call,raw};
}
