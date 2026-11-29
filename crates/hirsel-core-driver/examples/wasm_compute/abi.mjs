import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

const module = await WebAssembly.compile(await readFile(process.argv[2]));
assert.deepEqual(WebAssembly.Module.imports(module), []);
assert.deepEqual(WebAssembly.Module.exports(module).map(({name, kind}) => [name, kind]).sort(), [
    ["hc_begin", "function"], ["hc_control", "function"], ["hc_detail", "function"],
    ["hc_release", "function"], ["hc_run", "function"], ["memory", "memory"],
]);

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
    return { data, base, control, check, begin, cause, hc_detail, hc_release, hc_run };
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
console.log(`compute ABI v1 passed on Node ${process.version} in 8 invocations`);
