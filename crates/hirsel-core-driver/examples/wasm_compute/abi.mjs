import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFile } from "node:fs/promises";

const module = await WebAssembly.compile(await readFile(process.argv[2]));
assert.deepEqual(WebAssembly.Module.imports(module), []);
assert.deepEqual(WebAssembly.Module.exports(module).map(({name, kind}) => [name, kind]).sort(), [
    ["hc_begin", "function"], ["hc_close", "function"], ["hc_control", "function"],
    ["hc_detail", "function"], ["hc_release", "function"], ["hc_run", "function"],
    ["memory", "memory"],
]);
const section = WebAssembly.Module.customSections(module, 'hirsel.compute.v2');
assert.equal(section.length, 1);
const {descriptor} = JSON.parse(new TextDecoder().decode(section[0]));
assert.deepEqual(descriptor.entries.map(e => e.id), Array.from({length: 17}, (_, i) => i));
assert.equal(descriptor.state, 'hirsel.ai/wasm_laws@1/compute/Tally');
assert.deepEqual(descriptor.entries.map(e => [e.path[1], e.role]).slice(10), [
    ['m0_open', 'open'], ['m1_restore', 'open'], ['m2_push', 'step'], ['m3_take', 'step'],
    ['m4_snapshot', 'view'], ['m5_sum', 'view'], ['m6_fail', 'view'],
]);
assert.ok(descriptor.entries.slice(0, 10).every(e => e.role === 'call'));
const [OPEN, RESTORE, PUSH, TAKE, SNAPSHOT, SUM, FAIL] = [10, 11, 12, 13, 14, 15, 16];

let completedRuns = 0;
function instantiate() {
    const {memory, hc_begin, hc_close, hc_control, hc_detail, hc_release, hc_run} =
        new WebAssembly.Instance(module, {}).exports;
    const data = new DataView(memory.buffer);
    const base = hc_control();
    assert.ok(base > 0 && base + 40 <= data.byteLength);
    assert.equal(hc_control(), base);
    const control = () => Array.from({length: 10}, (_, i) => data.getUint32(base + 4 * i, true));
    const check = (phase, tag = 0) => {
        const [version, actualPhase, , , , , detail] = control();
        assert.deepEqual([version, actualPhase, detail], [2, phase, tag]);
    };
    const begin = (entry, size = 0, bytes = 0n, steps = 1000n, low = 0n, high = 0n) =>
        hc_begin(entry, size, bytes, steps, low, high);
    const held = () => {
        const words = control();
        return BigInt(words[8]) + (BigInt(words[9]) << 32n);
    };
    const cause = (index, kind, a = 0n, b = 0n) => {
        assert.equal(hc_detail(index), 0);
        const [, , , , ptr, len, tag, site] = control();
        assert.equal(len, 32);
        assert.ok(ptr > 0 && ptr + len <= data.byteLength);
        assert.equal(tag, kind);
        const row = new DataView(memory.buffer, ptr, len);
        assert.equal(row.getUint32(0, true), kind);
        assert.equal(row.getUint32(4, true), site);
        assert.equal(row.getBigUint64(8, true), a);
        assert.equal(row.getBigUint64(16, true), b);
        assert.equal(row.getUint32(24, true), 0);
        assert.equal(row.getUint32(28, true), 0);
        return site;
    };
    return { data, base, control, check, begin, held, cause, hc_close, hc_detail, hc_release, hc_run() {
        const status = hc_run();
        if (status !== 4) completedRuns++;
        return status;
    }};
}

const {data, base, control, check, begin, cause, hc_close, hc_detail, hc_release, hc_run} = instantiate();
check(0);
assert.equal(hc_run(), 4);
assert.equal(hc_close(), 4);
// A step or a view has no state to run on.
assert.equal(begin(PUSH, 8, 4096n), 4);
assert.equal(begin(SNAPSHOT, 0, 4096n), 4);
check(0);
assert.equal(hc_detail(0), 4);
assert.equal(hc_release(), 4);
assert.equal(begin(-1), 4);
assert.equal(begin(0, -1), 5);
assert.equal(begin(0), 0);
check(1);
const staged = control();
assert.equal(begin(1), 4);
assert.deepEqual(control(), staged);
assert.equal(hc_close(), 4);
data.setUint32(base + 12, 0xffffffff, true);
assert.equal(hc_run(), 0);
check(2);
assert.deepEqual(control().slice(2, 6), [0, 0, 0, 0]);
assert.equal(hc_run(), 4);
assert.equal(hc_detail(0), 4);
assert.equal(hc_release(), 0);
assert.deepEqual(control(), [2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
assert.equal(hc_release(), 4);

assert.equal(begin(0, 1), 0);
assert.equal(hc_run(), 1);
check(3, 20); // Trailing at byte zero.
assert.equal(cause(0, 20), 0);
assert.equal(hc_detail(-1), 6);
assert.equal(hc_detail(1), 6);
assert.deepEqual(control().slice(4, 6), [0, 0]);
assert.equal(hc_release(), 0);

assert.equal(begin(1, 0, 0n, 13n), 0);
assert.equal(hc_run(), 2);
check(3, 8); // OutOfTime
assert.notEqual(cause(0, 8, 13n), 0);
assert.equal(hc_detail(1), 6);
assert.equal(hc_release(), 0);

assert.equal(begin(2, 0, 31n), 0);
assert.equal(hc_run(), 2);
check(3, 7); // Capacity
assert.notEqual(cause(0, 7, 32n, 31n), 0);
assert.equal(hc_release(), 0);

assert.equal(begin(3, 0, 65536n), 0);
assert.equal(hc_run(), 2);
check(3, 2); // Bounds, then Division during cleanup
const primary = cause(0, 2);
const cleanup = cause(1, 3);
assert.notEqual(primary, 0);
assert.notEqual(cleanup, 0);
assert.notEqual(primary, cleanup);
assert.equal(hc_detail(2), 6);
assert.equal(hc_release(), 0);

assert.equal(begin(0), 0);
assert.equal(hc_release(), 0);
assert.equal(hc_run(), 4);

assert.equal(begin(4, 0, 0xffffffffffffffffn), 0);
assert.equal(hc_run(), 3);
assert.deepEqual(control(), [2, 4, 0, 0, 0, 0, 32, 0, 0, 0]); // HostMemory
assert.equal(hc_detail(0), 4);
assert.equal(hc_release(), 4);
assert.equal(begin(0), 4);
const fresh = instantiate();
assert.equal(fresh.begin(0), 0);
assert.equal(fresh.hc_run(), 0);
assert.equal(fresh.hc_release(), 0);
assert.equal(fresh.begin(5, 0, 65536n), 0);
assert.equal(fresh.hc_run(), 0);
assert.equal(fresh.hc_release(), 0);
assert.equal(fresh.begin(6, 8, 65536n), 0);
const max64 = Uint8Array.of(255,255,255,255,255,255,255,255);
new Uint8Array(fresh.data.buffer, fresh.control()[2], 8).set(max64);
assert.equal(fresh.hc_run(), 0);
assert.equal(fresh.control()[5], 8);
assert.deepEqual(new Uint8Array(fresh.data.buffer, fresh.control()[4], 8), max64);
assert.equal(fresh.hc_release(), 0);
const row = descriptor.entries[7];
assert.deepEqual(row.path, ['compute','abi7_nested']);
const nativeDigest = execFileSync(process.argv[3]);
assert.equal(nativeDigest.length, 32);
assert.equal(row.argumentsFingerprint.storage, nativeDigest.toString('hex'));
assert.equal(row.resultFingerprint.storage, nativeDigest.toString('hex'));

function frame(entry, input, status, checkFrame) {
    assert.equal(fresh.begin(entry,input.length,1400000n,10000000n),0);
    new Uint8Array(fresh.data.buffer, fresh.control()[2], input.length).set(input);
    const actual = fresh.hc_run();
    assert.equal(actual,status,
        `entry ${entry}, detail ${fresh.control()[6]}, site ${fresh.control()[7]}`);
    if (status === 0) {
        const [, , , , ptr, n] = fresh.control();
        checkFrame(new Uint8Array(fresh.data.buffer,ptr,n));
    } else {
        assert.deepEqual(fresh.control().slice(4,6),[0,0]);
        checkFrame();
    }
    assert.equal(fresh.hc_release(),0);
}
const nested = Uint8Array.from(Buffer.from('02000000c3a90100000001000000ff0000000000000080','hex'));
frame(7,nested,0, data => assert.deepEqual(data,nested));
// core.string switches to the byte-vector validator at 128 bytes.
const longLabel = new TextEncoder().encode('é'.repeat(64));
const longRow = Uint8Array.of(128,0,0,0, ...longLabel, ...nested.subarray(6));
frame(7,longRow,0, data => assert.deepEqual(data,longRow));
longRow[4+64] = 255;
frame(7,longRow,1, () => fresh.cause(0,18,68n));
frame(7,Uint8Array.of(1,0,0,0,255),1, () => fresh.cause(0,18,4n));
frame(7,Uint8Array.of(0,0,0,0,1,0,0,0,0,0,0,0),1, () => fresh.cause(0,22,8n));
frame(7,Uint8Array.of(0,0,0,0,2,0,0,0),1, () => fresh.cause(0,17,4n));
frame(6,new Uint8Array(9),1, () => fresh.cause(0,20,8n));
frame(9,new Uint8Array(),0, data => {
    assert.equal(data.length,36);
    assert.deepEqual(Array.from(data.subarray(0,4)),[32,0,0,0]);
    assert.deepEqual(Buffer.from(data.subarray(4)),nativeDigest);
});
// Reusing one instance must reclaim the staged, decoded and result buffers.
// Alternate sizes so leaking either allocation eventually exhausts fixed memory.
const echoes = [1024,65536].map(n => {
    const bytes = new Uint8Array(4+n);
    new DataView(bytes.buffer).setUint32(0,n,true);
    bytes.fill(0xa5,4);
    return bytes;
});
let peak = 0;
for (let i = 0; i < 2000; i++) {
    const bytes = echoes[i % 2];
    // One exact-capacity decoded payload, then the output rounded to eight bytes.
    const room = BigInt((bytes.length-4) + Math.ceil(bytes.length/8)*8);
    assert.equal(fresh.begin(8,bytes.length,room,10000000n),0);
    const start = fresh.control()[2];
    new Uint8Array(fresh.data.buffer,start,bytes.length).set(bytes);
    assert.equal(fresh.hc_run(),0);
    const [, , , , at, size] = fresh.control();
    assert.equal(size,bytes.length);
    assert.deepEqual(new Uint8Array(fresh.data.buffer,at,size),bytes);
    const end = Math.max(start+bytes.length,at+size);
    if (i < 2) peak = Math.max(peak,end);
    else assert.ok(end <= peak,'transport high-water mark grew on reuse');
    assert.equal(fresh.hc_release(),0);
}
// The machine laws on the Tally machine, whose held bytes are eight times the
// capacity of its cell list (MEM-24).
const u64s = (...xs) => {
    const bytes = new Uint8Array(8 * xs.length);
    xs.forEach((x, i) => new DataView(bytes.buffer).setBigUint64(8 * i, BigInt(x), true));
    return bytes;
};
const cells = (...xs) => Uint8Array.of(xs.length, 0, 0, 0, ...u64s(...xs));
const join = (...parts) => Uint8Array.from(parts.flatMap(part => Array.from(part)));
const none = new Uint8Array();
const ok = (...value) => Uint8Array.of(0, 0, 0, 0, ...value);
const empty = Uint8Array.of(1, 0, 0, 0, 0, 0, 0, 0); // Error(Empty)
const drained = Uint8Array.of(1, 0, 0, 0, 1, 0, 0, 0); // Error(Drained)
function machine() {
    const m = instantiate();
    // One frame from begin to release: the status, and the result bytes or the detail kind.
    m.frame = (entry, input, {bytes = 4096n, steps = 100000n, key = [0n, 0n], failed} = {}) => {
        assert.equal(m.begin(entry, input.length, bytes, steps, ...key), 0);
        new Uint8Array(m.data.buffer, m.control()[2], input.length).set(input);
        const status = m.hc_run();
        const [, , , , at, size, kind] = m.control();
        const out = status === 0 ? Uint8Array.from(new Uint8Array(m.data.buffer, at, size)) : kind;
        failed?.();
        assert.equal(m.hc_release(), 0);
        return [status, out];
    };
    m.rest = (phase, held) => {
        assert.deepEqual(m.control(), [2, phase, 0, 0, 0, 0, 0, 0, Number(held), 0]);
    };
    return m;
}
const a = machine();
// An open that returns Error, and one that fails, leave an idle instance.
assert.deepEqual(a.frame(RESTORE, cells()), [0, empty]);
a.rest(0, 0);
assert.deepEqual(a.frame(RESTORE, join(cells(1), [0]), {failed: () => a.cause(0, 20, 12n)}), [1, 20]);
a.rest(0, 0);
assert.deepEqual(a.frame(OPEN, u64s(4), {key: [1n, 2n]}), [0, none]);
a.rest(5, 32);
// Held: no second open, no map key, and no budget under the held bytes.
assert.equal(a.begin(OPEN, 8, 4096n), 4);
assert.equal(a.begin(SNAPSHOT, 0, 4096n, 1000n, 1n, 0n), 4);
assert.equal(a.begin(SNAPSHOT, 0, 4096n, 1000n, 0n, 1n), 4);
assert.equal(a.begin(SNAPSHOT, 0, 31n), 4);
a.rest(5, 32);
// A step that returns Error is a return, and the state stays held.
assert.deepEqual(a.frame(TAKE, u64s(1)), [0, drained]);
a.rest(5, 32);
[10, 20, 30, 40].forEach((x, i) => {
    assert.deepEqual(a.frame(PUSH, u64s(x)), [0, u64s(i + 1)]);
    a.rest(5, 32);
});
// M2: a view and a call return every block they took.
const four = cells(10, 20, 30, 40);
assert.deepEqual(a.frame(SNAPSHOT, none), [0, four]);
a.rest(5, 32);
assert.deepEqual(a.frame(SUM, cells(1, 2, 3)), [0, u64s(106)]);
a.rest(5, 32);
// A call entry gives on a held machine the bytes it gives on an idle instance.
assert.deepEqual(a.frame(7, nested, {bytes: 1400000n}), [0, nested]);
assert.deepEqual(a.frame(6, max64), [0, max64]);
a.rest(5, 32);
// The budget is the ceiling with the state included: the 8-byte result fits in 40 and not in 39.
assert.deepEqual(a.frame(SUM, cells(), {bytes: 40n}), [0, u64s(100)]);
assert.deepEqual(a.frame(SUM, cells(), {bytes: 39n, failed: () => a.cause(0, 7, 8n, 7n)}), [2, 7]);
a.rest(5, 32);
// Capacity point: four cells in four slots, which is what a restore of the snapshot makes.
const twin = machine();
assert.deepEqual(twin.frame(RESTORE, four, {key: [3n, 4n]}), [0, ok()]);
twin.rest(5, 32);

// M3: each failure of a view crosses a copy of the cells and the decoded `extra`.
const fail = (how, input = join(u64s(how), cells(7, 8)), options) => a.frame(FAIL, input, options);
const clean = () => {
    a.rest(5, 32);
    assert.deepEqual(a.frame(SNAPSHOT, none), twin.frame(SNAPSHOT, none));
    a.rest(5, 32);
};
// Bounds, then Division in a finalizer.
assert.deepEqual(fail(0, undefined, {failed: () => {
    assert.notEqual(a.cause(0, 2), a.cause(1, 3));
    assert.equal(a.hc_detail(2), 6);
}}), [2, 2]);
clean();
// 1000 cells ask for 8000 bytes; 4096 less the state's 32, the 16 of `extra` and the copy's 32 are left.
assert.deepEqual(fail(1, undefined, {failed: () => a.cause(0, 7, 8000n, 4016n)}), [2, 7]);
clean();
assert.deepEqual(fail(2, undefined, {steps: 5000n, failed: () => a.cause(0, 8, 5000n)}), [2, 8]);
clean();
// One byte after the last argument: Trailing at 28, once `extra` has decoded.
assert.deepEqual(fail(3, join(u64s(3), cells(7, 8), [0]), {failed: () => a.cause(0, 20, 28n)}), [1, 20]);
clean();
// The result is six bytes over the wire limit.
const wire = descriptor.wireBytes;
assert.equal(fail(wire, undefined, {bytes: BigInt(4 * wire)})[0], 5);
clean();

// M2 between capacity points: the fifth cell doubles four slots to eight, and nothing shrinks.
assert.deepEqual(a.frame(PUSH, u64s(50)), [0, u64s(5)]);
a.rest(5, 64);
assert.deepEqual(a.frame(TAKE, u64s(5)), [0, ok(...u64s(10))]);
a.rest(5, 64);
[50, 60, 70, 80].forEach(x => a.frame(PUSH, u64s(x)));
a.rest(5, 64);
// Capacity point: eight cells in eight slots.
const eight = cells(10, 20, 30, 40, 50, 60, 70, 80);
assert.deepEqual(a.frame(SNAPSHOT, none), [0, eight]);
const second = machine();
assert.deepEqual(second.frame(RESTORE, eight), [0, ok()]);
second.rest(5, 64);
a.rest(5, 64);

// A close frees the state without a call, and the instance opens again.
assert.equal(second.hc_close(), 0);
second.rest(0, 0);
assert.equal(second.hc_close(), 4);
assert.deepEqual(second.frame(OPEN, u64s(2)), [0, none]);
second.rest(5, 16);
assert.deepEqual(second.frame(SNAPSHOT, none), [0, cells()]);
// A run stop retires a held machine with no release.
assert.equal(second.begin(4, 0, 0xffffffffffffffffn), 0);
assert.equal(second.hc_run(), 3);
assert.deepEqual(second.control(), [2, 4, 0, 0, 0, 0, 32, 0, 0, 0]);
assert.equal(second.hc_release(), 4);

// M4: the step popped 80 and then divided by zero, so the state is torn.
assert.deepEqual(a.frame(TAKE, u64s(0), {failed: () => {
    a.check(3, 3);
    a.cause(0, 3);
}}), [2, 3]);
a.rest(4, 0);
assert.equal(a.begin(SNAPSHOT, 0, 4096n), 4);
assert.equal(a.begin(0, 0, 4096n), 4);
assert.equal(a.hc_run(), 4);
assert.equal(a.hc_detail(0), 4);
assert.equal(a.hc_release(), 4);
assert.equal(a.hc_close(), 4);
a.rest(4, 0);
console.log(`compute ABI v2 passed on Node ${process.version} in ${completedRuns} invocations`);

if (process.argv[4]) {
    const {resolve, join} = await import('node:path');
    const {pathToFileURL} = await import('node:url');
    const sdk = resolve(process.argv[4]);
    const {mkdtemp, copyFile, symlink, rm} = await import('node:fs/promises');
    const {tmpdir} = await import('node:os');
    const work = await mkdtemp(join(tmpdir(),'compute-ts-'));
    try {
        await symlink(sdk, join(work,'sdk'));
        const sources = ['consumer.mts','machine.mts'];
        for (const name of sources) await copyFile(new URL('./' + name, import.meta.url),join(work,name));
        execFileSync(process.env.TSC ?? 'tsc',['--strict','--noEmit','--target','es2022','--module','nodenext',...sources],{cwd:work,stdio:'inherit'});
    } finally { await rm(work,{recursive:true,force:true}); }
    const {load, EngineFault} = await import(pathToFileURL(join(sdk,'index.js')));
    const binary = new Uint8Array(await readFile(process.argv[2]));
    const mismatch = binary.slice();
    mismatch[mismatch.length-1] ^= 1;
    await assert.rejects(load(mismatch), /digest mismatch/);
    // A Response compiles from its stream and is still refused unless its digest matches.
    const served = bytes => new Response(bytes, {headers:{'Content-Type':'application/wasm'}});
    await assert.rejects(load(served(mismatch)), /digest mismatch/);
    assert.ok((await load(served(binary))).open);
    const limits = {bytes:1400000n,steps:10000000n};
    const original = WebAssembly.Instance, later = WebAssembly.instantiate;
    // `instances` counts every instance made, `sync` those made by `new WebAssembly.Instance`.
    let memory, inject, instances = 0, sync = 0;
    // `memory` is the memory of the instance that began the latest call.
    const wrap = instance => {
        instances++;
        const exports = instance.exports;
        return {exports:{...exports,hc_begin(...args) {
            memory = exports.memory;
            return exports.hc_begin(...args);
        },hc_run() {
            if (inject === 'trap') throw new WebAssembly.RuntimeError('injected');
            const status = exports.hc_run();
            if (inject === 'bad status') return 99;
            if (inject === 'bad span') new DataView(memory.buffer).setUint32(exports.hc_control()+16,0xffffffff,true);
            return status;
        }}};
    };
    WebAssembly.Instance = new Proxy(original,{construct(ctor,args) {
        sync++;
        return wrap(Reflect.construct(ctor,args));
    }});
    WebAssembly.instantiate = async (...args) => wrap(await later(...args));
    // Background instances land after a few tasks.
    const until = async n => {
        for (let i = 0; i < 1000 && instances < n; i++) await new Promise(r => setTimeout(r,1));
        assert.equal(instances,n);
    };
    try {
        const binding = await load(binary);
        // The call instance and the idle one for the first open, neither synchronous.
        assert.deepEqual([instances,sync],[2,0]);
        const {call:{compute:call},rawInto:{compute:raw}} = binding;
        const dest = new Uint8Array(64);
        const ok = {tag:'Returned',value:undefined};
        const empty = () => assert.deepEqual(call.abi0_empty(limits),ok);
        empty();
        for (const [fail,kind] of [
            [() => call.abi1_steps({...limits,steps:13n}),'OutOfTime'],
            [() => call.abi2_capacity({...limits,bytes:31n}),'Capacity'],
            [() => call.abi3_cleanup(limits),'Bounds'],
        ]) {
            const result = fail();
            assert.equal(result.tag,'Failed');
            assert.equal(result.causes[0].kind,kind);
            empty();
        }
        assert.deepEqual(raw.abi6_echo(dest,new Uint8Array(9),limits),{tag:'Refused',error:{kind:'Trailing',offset:8n}});
        assert.equal(instances,2);
        empty();
        const nestedValue = {label:'é',value:{tag:'Present',value:Uint8Array.of(255)},number:-0};
        assert.deepEqual(call.abi7_nested(nestedValue,limits),{tag:'Returned',value:nestedValue});
        const refusal = call.abi7_nested({...nestedValue,value:{tag:'Present',value:new Uint8Array()}},limits);
        assert.deepEqual(refusal,{tag:'Refused',error:{kind:'Value',offset:10n}});
        const reentrant = {...nestedValue,get label() {
            assert.throws(() => call.abi0_empty(limits),/reentrant/);
            return 'é';
        }};
        assert.deepEqual(call.abi7_nested(reentrant,limits),{tag:'Returned',value:nestedValue});
        const ar = Uint8Array, set = ar.prototype.set;
        let inputs = 0, outputs = 0;
        const sub = new ar(65540).subarray(3,65539);
        for (let i=0;i<sub.length;i++) sub[i] = i & 255;
        ar.prototype.set = function(src,at) {
            if (this.buffer === memory.buffer && src.length >= 65536) inputs++;
            return set.call(this,src,at);
        };
        globalThis.Uint8Array = new Proxy(ar,{construct(ctor,args) {
            if (args[0]?.buffer === memory.buffer && args[0].byteLength >= 65536) outputs++;
            return Reflect.construct(ctor,args);
        }});
        let echo;
        try {
            echo = call.abi8_bytes(sub,limits);
            assert.deepEqual(echo,{tag:'Returned',value:sub});
            assert.deepEqual([inputs,outputs],[1,1]);
            assert.notEqual(echo.value.buffer,memory.buffer);
        } finally {
            globalThis.Uint8Array = ar;
            ar.prototype.set = set;
        }
        const held = echo.value;
        sub.fill(42);
        assert.deepEqual(call.abi8_bytes(sub,limits),{tag:'Returned',value:sub});
        assert.equal(held[0],0);
        assert.equal(held.at(-1),255);
        ar.prototype.set = function(src,at) {
            if (this.buffer === memory.buffer) throw new Error('caller staging error');
            return set.call(this,src,at);
        };
        try { assert.throws(() => raw.abi6_echo(dest,max64,limits),/caller staging error/); }
        finally { ar.prototype.set = set; }
        empty();
        assert.equal(instances,2);
        // A retire refills the call seat in the background.
        assert.deepEqual(call.abi4_memory({...limits,bytes:0xffffffffffffffffn}),{tag:'Stopped',reason:'HostMemory'});
        await until(3);
        empty();
        for (const injection of ['trap','bad status','bad span']) {
            inject = injection;
            const before = instances;
            assert.throws(() => call.abi6_echo(1n,limits),e => e instanceof EngineFault && e.name === 'EngineFault'
                && e.code === 'EngineFault' && e.cause instanceof EngineFault);
            inject = undefined;
            await until(before+1);
            empty();
        }
        assert.equal(sync,0);
        // Each machine owns an instance beside the binding's own.
        const {open:{compute:open}} = binding;
        // The first open takes the idle instance. A second open that outruns its
        // background refill makes one synchronously.
        let count = instances;
        const {value:first} = open.m0_open(4n,limits);
        assert.deepEqual([instances,sync],[count,0]);
        const {value:other} = open.m0_open(2n,limits);
        assert.deepEqual([instances,sync],[count+1,1]);
        await until(count+2);
        assert.deepEqual([first.held,other.held],[32n,16n]);
        assert.deepEqual(first.step.modules.compute.entries.m2_push(5n,limits),{tag:'Returned',value:1n});
        assert.deepEqual(other.step.modules.compute.entries.m2_push(9n,limits),{tag:'Returned',value:1n});
        assert.deepEqual(first.view.modules.compute.entries.m4_snapshot(limits),{tag:'Returned',value:[5n]});
        empty();
        assert.deepEqual(first.view.modules.compute.entries.m5_sum([1n],{...limits,bytes:31n}),
            {tag:'Refused',error:{kind:'Held',required:32n}});
        assert.deepEqual(first.view.modules.compute.entries.m5_sum([1n],limits),{tag:'Returned',value:6n});
        // An open that makes no machine leaves its instance to the next open.
        count = instances;
        assert.equal(open.m1_restore([],limits).value.tag,'Error');
        const restored = open.m1_restore([1n,2n],limits).value;
        assert.equal(restored.tag,'Ok');
        assert.equal(instances,count);
        await until(count+1);
        // An open that traps still refills the idle instance in the background.
        inject = 'trap';
        assert.throws(() => open.m0_open(1n,limits),e => e instanceof EngineFault);
        inject = undefined;
        await until(count+2);
        assert.deepEqual(restored.value.view.modules.compute.entries.m4_snapshot(limits),{tag:'Returned',value:[1n,2n]});
        // A failed step retires its machine and no other.
        const torn = first.step.modules.compute.entries.m3_take(0n,limits);
        assert.equal(torn.tag,'Failed');
        assert.equal(torn.causes[0].kind,'Division');
        assert.deepEqual([first.retired,first.held],[true,0n]);
        assert.throws(() => first.view.modules.compute.entries.m4_snapshot(limits),/not held/);
        assert.deepEqual(other.view.modules.compute.entries.m4_snapshot(limits),{tag:'Returned',value:[9n]});
        // A closed machine's instance opens the next one, with nothing of the old state.
        other.close();
        assert.equal(other.retired,false);
        assert.throws(() => other.step.modules.compute.entries.m2_push(1n,limits),/not held/);
        count = instances;
        const next = open.m0_open(1n,limits).value;
        assert.deepEqual([instances,sync],[count,1]);
        assert.equal(next.held,8n);
        assert.deepEqual(next.view.modules.compute.entries.m4_snapshot(limits),{tag:'Returned',value:[]});
        console.log('SDK recovery, machines and 64 KiB byte echo passed, one payload crossing each way');
    } finally {
        WebAssembly.Instance = original;
        WebAssembly.instantiate = later;
    }
}
