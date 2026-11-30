import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFile } from "node:fs/promises";

const module = await WebAssembly.compile(await readFile(process.argv[2]));
assert.deepEqual(WebAssembly.Module.imports(module), []);
assert.deepEqual(WebAssembly.Module.exports(module).map(({name, kind}) => [name, kind]).sort(), [
    ["hc_begin", "function"], ["hc_control", "function"], ["hc_detail", "function"],
    ["hc_release", "function"], ["hc_run", "function"], ["memory", "memory"],
]);

let completedRuns = 0;
function instantiate() {
    const {memory, hc_begin, hc_control, hc_detail, hc_release, hc_run} =
        new WebAssembly.Instance(module, {}).exports;
    const data = new DataView(memory.buffer);
    const base = hc_control();
    assert.ok(base > 0 && base + 32 <= data.byteLength);
    assert.equal(hc_control(), base);
    const control = () => Array.from({length: 8}, (_, i) => data.getUint32(base + 4 * i, true));
    const check = (phase, tag = 0) => {
        const [version, actualPhase, , , , , detail] = control();
        assert.deepEqual([version, actualPhase, detail], [1, phase, tag]);
    };
    const begin = (entry, size = 0, bytes = 0n, steps = 1000n) =>
        hc_begin(entry, size, bytes, steps, 0n, 0n);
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
    return { data, base, control, check, begin, cause, hc_detail, hc_release, hc_run() {
        const status = hc_run();
        if (status !== 4) completedRuns++;
        return status;
    }};
}

const {data, base, control, check, begin, cause, hc_detail, hc_release, hc_run} = instantiate();
check(0);
assert.equal(hc_run(), 4);
assert.equal(hc_detail(0), 4);
assert.equal(hc_release(), 4);
assert.equal(begin(-1), 4);
assert.equal(begin(0, -1), 5);
assert.equal(begin(0), 0);
check(1);
const staged = control();
assert.equal(begin(1), 4);
assert.deepEqual(control(), staged);
data.setUint32(base + 12, 0xffffffff, true);
assert.equal(hc_run(), 0);
check(2);
assert.deepEqual(control().slice(2, 6), [0, 0, 0, 0]);
assert.equal(hc_run(), 4);
assert.equal(hc_detail(0), 4);
assert.equal(hc_release(), 0);
assert.deepEqual(control(), [1, 0, 0, 0, 0, 0, 0, 0]);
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
assert.deepEqual(control(), [1, 4, 0, 0, 0, 0, 32, 0]); // HostMemory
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
const section = WebAssembly.Module.customSections(module, 'hirsel.compute.v1');
assert.equal(section.length, 1);
const {descriptor} = JSON.parse(new TextDecoder().decode(section[0]));
assert.deepEqual(descriptor.entries.map(e => e.id), [0,1,2,3,4,5,6,7,8,9]);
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
console.log(`compute ABI v1 passed on Node ${process.version} in ${completedRuns} invocations`);

if (process.argv[4]) {
    const {resolve, join} = await import('node:path');
    const {pathToFileURL} = await import('node:url');
    const sdk = resolve(process.argv[4]);
    const {mkdtemp, copyFile, symlink, rm} = await import('node:fs/promises');
    const {tmpdir} = await import('node:os');
    const work = await mkdtemp(join(tmpdir(),'compute-ts-'));
    try {
        await symlink(sdk, join(work,'sdk'));
        await copyFile(new URL('./consumer.mts', import.meta.url),join(work,'consumer.mts'));
        execFileSync(process.env.TSC ?? 'tsc',['--strict','--noEmit','--target','es2022','--module','nodenext','consumer.mts'],{cwd:work,stdio:'inherit'});
    } finally { await rm(work,{recursive:true,force:true}); }
    const {load} = await import(pathToFileURL(join(sdk,'index.js')));
    const binary = new Uint8Array(await readFile(process.argv[2]));
    const mismatch = binary.slice();
    mismatch[mismatch.length-1] ^= 1;
    await assert.rejects(load(mismatch), /digest mismatch/);
    const limits = {bytes:1400000n,steps:10000000n};
    const original = WebAssembly.Instance;
    let memory, inject, instances = 0;
    WebAssembly.Instance = new Proxy(original,{construct(ctor,args) {
        const instance = Reflect.construct(ctor,args);
        instances++;
        const exports = instance.exports;
        memory = exports.memory;
        return {exports:{...exports,hc_run() {
            if (inject === 'trap') throw new WebAssembly.RuntimeError('injected');
            const status = exports.hc_run();
            if (inject === 'bad status') return 99;
            if (inject === 'bad span') new DataView(memory.buffer).setUint32(exports.hc_control()+16,0xffffffff,true);
            return status;
        }}};
    }});
    try {
        const binding = await load(binary);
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
        assert.equal(instances,1);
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
        assert.equal(instances,1);
        assert.deepEqual(call.abi4_memory({...limits,bytes:0xffffffffffffffffn}),{tag:'Stopped',reason:'HostMemory'});
        empty();
        assert.equal(instances,2);
        for (const injection of ['trap','bad status','bad span']) {
            inject = injection;
            const before = instances;
            assert.throws(() => call.abi6_echo(1n,limits),e => e.code === 'EngineFault');
            inject = undefined;
            empty();
            assert.equal(instances,before+1);
        }
        console.log('SDK recovery and 64 KiB byte echo passed, one payload crossing each way');
    } finally { WebAssembly.Instance = original; }
}
