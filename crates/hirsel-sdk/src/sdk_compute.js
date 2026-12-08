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
const none = () => Object.create(null);
const names = ['hc_control','hc_begin','hc_run','hc_detail','hc_release','hc_close'];
const copyInto = Uint8Array.prototype.set;
const typedLength = Object.getOwnPropertyDescriptor(typed, 'byteLength').get;

function snapshot(source) {
  if (source instanceof Uint8Array) {
    return new Uint8Array(stableSpan(source));
  }
  bufferLength.call(source);
  return new Uint8Array(new Uint8Array(source));
}

export class EngineFault extends Error {
  constructor(message, cause) {
    super(message, {cause});
    this.name = 'EngineFault';
    this.code = 'EngineFault';
  }
}
function fault(message, cause) { return new EngineFault(message,cause); }
function abi(condition, message) {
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
function instance(made, descriptor) {
  const guest = made.exports;
  let buffer, dv, memory, outAt, outN, outView;
  // `grow(0)` detaches the buffer, so every view made into it so far reads as empty.
  function revoke() {
    guest.memory.grow(0);
    buffer = guest.memory.buffer;
    dv = new DataView(buffer);
    self.memory = memory = new Uint8Array(buffer);
    outAt = undefined;
  }
  const e = none();
  for (const name of names) {
    const f = guest[name];
    // Fixed arity: a rest array would allocate on every call. Wasm ignores extra arguments.
    e[name] = (a, b, c, d, x, y) => {
      try { return f(a, b, c, d, x, y); }
      catch (error) { throw fault(name + ' trapped', error); }
    };
  }
  const self = {revoke};
  revoke();
  const base = e.hc_control() >>> 0;
  abi(base > 0 && base + 40 <= buffer.byteLength, 'invalid control address');
  const words = new Uint32Array(10);
  function read() {
    for (let i = 0; i < 10; i++) words[i] = dv.getUint32(base + 4*i, true);
    abi(words[0] === 2, 'invalid compute ABI version');
    return words[1];
  }
  function control(phase) {
    abi(read() === phase, 'invalid compute phase');
    return words;
  }
  function rest() {
    const phase = read();
    abi(zero(words, 2, 8) && (phase === 5 || (phase === 0 || phase === 4) && !words[8] && !words[9]),
      'invalid control at rest');
    return phase;
  }
  const held = () => (read(), BigInt(words[9]) << 32n | BigInt(words[8]));
  function checkSpan(at, n) {
    abi((n === 0 || at > 0) && at <= buffer.byteLength && n <= buffer.byteLength - at,
      'invalid compute span');
  }
  function span(at, n) {
    checkSpan(at, n);
    return new Uint8Array(buffer, at, n);
  }
  // Rebuilt only when the result span moves, so a steady encoded call allocates nothing.
  const out = (at, n) => at === outAt && n === outN ? outView : (outAt = at, outN = n, outView = new Uint8Array(buffer, at, n));
  abi(rest() === 0, 'invalid idle control');
  function details(status) {
    const first = control(3);
    abi(zero(first, 2, 6), 'partial result on failure');
    const firstKind = first[6], firstSite = first[7];
    if (status === 5) {
      abi(firstKind === 0, 'invalid wire refusal');
      return {tag:'Refused', error:{kind:'WireLimit'}};
    }
    const causes = [];
    // A distinct nonempty cause cell fits in linear memory for each entry.
    for (let i = 0; i <= buffer.byteLength / 32; i++) {
      const code = e.hc_detail(i);
      if (code === 6) {
        abi(causes.length > 0 && zero(control(3), 4, 8), 'invalid end of details');
        return status === 1 ? {tag:'Refused',error:causes[0]} : {tag:'Failed',causes};
      }
      abi(code === 0, 'invalid detail status');
      const row3 = control(3);
      const at = row3[4], n = row3[5], kind = row3[6], site = row3[7];
      abi(n === 32 && (!i ? kind === firstKind && site === firstSite : true), 'invalid detail header');
      const record = span(at,n);
      const row = new DataView(buffer,record.byteOffset,32);
      abi(row.getUint32(0,true) === kind && row.getUint32(4,true) === site, 'invalid detail record');
      const a = row.getBigUint64(8,true), b = row.getBigUint64(16,true);
      if (status === 1) {
        abi(i === 0 && frameKinds[kind-16] !== undefined, 'invalid codec refusal');
        causes.push({kind:frameKinds[kind-16], offset:a});
      } else {
        abi(kind > 0 && kind < kindNames.length && site <= descriptor.sites.length, 'invalid failure kind or site');
        const cause = {kind:kindNames[kind], site};
        if (kind === 7) Object.assign(cause, {requested:a, available:b});
        if (kind === 8) cause.steps = a;
        if (kind === 4 || kind === 5) cause.message = utf8.decode(span(row.getUint32(24,true), row.getUint32(28,true)));
        causes.push(cause);
      }
    }
    throw fault('unterminated detail sequence');
  }
  return Object.assign(self, {e, control, checkSpan, span, out, rest, held, details});
}

export async function load(source, {crypto = globalThis.crypto} = {}) {
  let binary, module;
  if (typeof Response !== 'undefined' && source instanceof Response) {
    if (!source.ok) throw new Error('unsuccessful compute response');
    // Streaming lets the engine cache code by URL. The module is used only once the digest matches.
    (module = WebAssembly.compileStreaming(source.clone())).catch(() => {});
    binary = new Uint8Array(await source.arrayBuffer());
  } else binary = snapshot(source);
  if (await digest(crypto, binary) !== artifactHash) throw new Error('compute artifact digest mismatch');
  module = await (module ?? WebAssembly.compile(binary));
  const sections = WebAssembly.Module.customSections(module,'hirsel.compute.v2');
  if (sections.length !== 1) throw new Error('missing or repeated compute descriptor');
  const {descriptor, sha256} = JSON.parse(utf8.decode(sections[0]));
  if (sha256 !== descriptorHash || await digest(crypto, new TextEncoder().encode(JSON.stringify(descriptor))) !== sha256)
    throw new Error('compute descriptor digest mismatch');
  const keys = namespace();
  const entries = descriptor.entries.map(({path, ...entry}) => {
    abi(Array.isArray(path) && path.length >= 2 && path.every(part => typeof part === 'string' && part.length), 'invalid compute export key');
    const module = path.slice(0, -1), name = path.at(-1);
    const dict = entryDict(keys, module);
    abi(!Object.hasOwn(dict, name), `DuplicateStubName(${dict[name]}, ${entry.definition})`);
    dict[name] = entry.definition;
    return {...entry, key: {module, name}};
  });
  // The digest binds the signatures verified by the compiler's final Wasm validator.
  const exports = WebAssembly.Module.exports(module).map(e => e.name+'/'+e.kind).sort();
  if (exports.join() !== [...names.map(n => n+'/function'),'memory/memory'].sort().join()
      || WebAssembly.Module.imports(module).length) throw new Error('invalid compute ABI exports');
  // Instances are made asynchronously: Chrome refuses a synchronous one over 8 MB on the main thread.
  const ready = async () => instance(await WebAssembly.instantiate(module, {}), descriptor);
  // Only for a seat whose refill has not landed yet. An open seat draws from `pool`.
  function now(seat) {
    try { return instance(new WebAssembly.Instance(module, {}), descriptor); }
    catch (error) {
      if (!(error instanceof RangeError)) throw error;
      refill(seat === calls ? calls : pool);
      throw new Error('compute instance is not ready yet; retry on a later task', {cause:error});
    }
  }
  function refill(seat) {
    if (!seat.live && !seat.filling)
      seat.filling = ready().then(made => { seat.live ??= made; }, () => {}).then(() => { seat.filling = undefined; });
  }
  // One instance per seat. `pool` holds an idle instance for the next open.
  const calls = {live:await ready()}, pool = {};
  const wire = {maxBytes:descriptor.wireBytes, maxNodes:descriptor.maxNodes, maxDepth:descriptor.maxDepth};
  const key = new Uint8Array(16), keyWords = new DataView(key.buffer);
  function retire(seat) {
    if (descriptor.privateMemory && seat.live) seat.live.memory.fill(0);
    seat.live = undefined;
    seat.retired = seat.machine;
    if (seat === calls) refill(calls);
  }
  function stop(seat) {
    const row = seat.live.control(4);
    // The stop's kind: 32 HostMemory, 33 Null (FAIL-15).
    const reason = {32:'HostMemory', 33:'Null'}[row[6]];
    abi(zero(row, 2, 6) && reason && row[7] === 0, 'invalid terminal stop');
    retire(seat);
    return {tag:'Stopped',reason};
  }
  // A scoped call hands the outcome to `use` before the release, and revokes its views after it.
  function give(seat, use, outcome) {
    if (!use) return outcome;
    seat.lent = 1;
    const value = use(outcome);
    if (typeof value?.then === 'function') seat.lent = 2;
    return value;
  }
  // `args` is null for an encoded call, which writes into `dest` and returns the length.
  function execute(seat, entry, limits, frame, args, dest, result, use) {
    if (seat.busy) throw new Error('reentrant compute call');
    if (seat.machine && !seat.live) throw new Error('compute machine is not held');
    seat.busy = true;
    seat.lent = 0;
    let staged = false, returned = false, live, scopedBytes;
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
      live = seat.live ??= now(seat);
      const {e, memory, control, checkSpan, span, details} = live;
      let keyLo = 0n, keyHi = 0n;
      // A machine keeps the key it opened with.
      if (descriptor.mapKey && !seat.machine) {
        crypto.getRandomValues(key);
        keyLo = keyWords.getBigUint64(0,true);
        keyHi = keyWords.getBigUint64(8,true);
      }
      let status = e.hc_begin(entry.id,size,bytes,steps,keyLo,keyHi);
      if (status === 3) return give(seat, use, stop(seat));
      if (status === 4 && seat.machine) {
        const required = live.held();
        abi(required > bytes, 'invalid begin status');
        return give(seat, use, {tag:'Refused',error:{kind:'Held',required}});
      }
      abi(status === 0, 'invalid begin status');
      staged = true;
      const input = control(1);
      const inputAt = input[2];
      abi(input[3] === size && zero(input, 4, 8), 'invalid staged size');
      checkSpan(inputAt, size);
      if (plan) plan.writeInto(span(inputAt, size));
      else memory.set(frame, inputAt);
      status = e.hc_run();
      if (status === 3) { staged = false; return give(seat, use, stop(seat)); }
      if (status === 1 || status === 2 || status === 5) return give(seat, use, details(status));
      abi(status === 0, 'invalid run status');
      returned = true;
      const row = control(2);
      const at = row[4], n = row[5];
      abi(row[2] === 0 && row[3] === 0 && n <= descriptor.wireBytes && row[6] === 0 && row[7] === 0, 'invalid result header');
      checkSpan(at, n);
      if (plan) {
        const bytes = span(at, n);
        // A scoped Uint8Array exposes its entire backing buffer to the callback.
        if (use && descriptor.privateMemory) scopedBytes = bytes.slice();
        return give(seat, use, {tag:'Returned',value:result(scopedBytes ?? bytes)});
      }
      if (n > typedLength.call(dest)) return {tag:'Refused',error:{kind:'Destination',required:n}};
      copyInto.call(dest, live.out(at, n));
      return n;
    } catch (error) {
      // A fault thrown by `use` belongs to another instance.
      if (error instanceof EngineFault && !seat.lent) {
        staged = false;
        retire(seat);
        throw fault('compute instance retired',error);
      }
      throw error;
    } finally {
      try {
        if (staged && seat.live) {
          abi(seat.live.e.hc_release() === 0, 'invalid release status');
          const phase = seat.live.rest(), role = entry.role;
          abi(seat.machine ? phase === (role === 'step' && !returned ? 4 : 5)
            : !phase || phase === 5 && role === 'open' && returned, 'invalid rest');
          if (phase === 4) retire(seat);
        }
      } catch (error) {
        retire(seat);
        throw fault('compute release failed',error);
      } finally {
        if (scopedBytes?.byteLength) structuredClone(null, {transfer:[scopedBytes.buffer]});
        else if (seat.lent && live && !descriptor.privateMemory) live.revoke();
        seat.busy = false;
      }
      if (seat.lent === 2) throw new TypeError('a scoped compute call cannot lend its views to a promise');
    }
  }
  const bind = (tree, {module, name}, f) => { entryDict(tree, module)[name] = f; };
  const decoders = entries.map(entry => boundedDecoder(entry.result,descriptor));
  function members(seat, role, typed, raw) {
    for (const entry of entries) {
      if (entry.role !== role) continue;
      const result = decoders[entry.id], lent = boundedDecoder(entry.result,descriptor,true);
      const f = (...args) => execute(seat, entry, args.pop(), null, args, null, result);
      // `<entry>.scoped(...arguments, limits, use)`: byte fields are views valid only during `use`.
      f.scoped = (...args) => {
        const use = args.pop();
        if (typeof use !== 'function') throw new TypeError('expected a use callback');
        return execute(seat, entry, args.pop(), null, args, null, lent, use);
      };
      bind(typed, entry.key, f);
      bind(raw, entry.key, (dest, frame, limits) => execute(seat, entry, limits, frame, null, dest, null));
    }
  }
  const call = namespace(), rawInto = namespace();
  members(calls, 'call', call, rawInto);
  if (descriptor.state === null) return {call,rawInto};
  pool.live = await ready();
  const open = namespace();
  for (const entry of entries) {
    if (entry.role !== 'open') continue;
    const result = decoders[entry.id];
    bind(open, entry.key, (...args) => {
      const seat = {live:pool.live};
      pool.live = undefined;
      // `Result[S, E]` crossed as `Result[(), E]`, and `S` as the empty frame.
      const whole = entry.result.root[0] === 0;
      let made = false, outcome;
      try {
        outcome = execute(seat, entry, args.pop(), null, args, null, result);
        made = seat.live?.rest() === 5;
        abi(made === (outcome.tag === 'Returned' && (whole || outcome.value.tag === 'Ok')), 'invalid open result');
      } catch (error) {
        // An instance that broke the ABI is not reused.
        if (error instanceof EngineFault) retire(seat);
        throw error;
      } finally {
        if (!made) pool.live ??= seat.live;
        refill(pool);
      }
      if (!made) return outcome;
      seat.machine = true;
      const rawInto = {}, value = {
        rawInto,
        get held() { return seat.live?.held() ?? 0n; },
        get retired() { return !!seat.retired; },
        close() {
          if (seat.busy) throw new Error('reentrant compute call');
          const live = seat.live;
          if (!live) return;
          try {
            abi(live.e.hc_close() === 0 && live.rest() === 0, 'invalid close');
          } catch (error) {
            retire(seat);
            throw error;
          }
          seat.live = undefined;
          pool.live = live;
        },
      };
      for (const role of ['step','view']) members(seat, role, value[role] = namespace(), rawInto[role] = namespace());
      outcome.value = whole ? value : {tag:'Ok',value};
      return outcome;
    });
  }
  return {call,rawInto,open};
}
