// G4 size and speed baselines from a `wasm_parity --emit DIR` directory:
//
//   node bench.mjs DIR [OUT.json]
//
// For each emitted module: raw bytes, brotli bytes (quality 11), and per call the
// fastest Wasmtime run (`wasm_parity` timed it) and the fastest V8 run (timed here
// the same way: at least three runs, then more until 300 ms or 1,000 runs). Every
// V8 run must return the word Wasmtime returned. Prints the geomeans per corpus
// (the label's prefix before `:`).
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { brotliCompressSync, constants } from 'node:zlib';

const KEY = 0x5a5a5a5a5a5a5a5an; // wasm_parity's MAP_KEY_LO and MAP_KEY_HI
const STEPS = 0xffffffffffffffffn;
const [dir, out] = process.argv.slice(2);
if (!dir) throw new Error('usage: node bench.mjs DIR [OUT.json]');

const geomean = (xs) => Math.exp(xs.reduce((s, x) => s + Math.log(x), 0) / xs.length);
const records = readFileSync(join(dir, 'modules.jsonl'), 'utf8')
  .trim()
  .split('\n')
  .map((line) => JSON.parse(line));

const rows = [];
for (const record of records) {
  const bytes = readFileSync(join(dir, record.module));
  const brotli = brotliCompressSync(bytes, {
    params: {
      [constants.BROTLI_PARAM_QUALITY]: 11,
      [constants.BROTLI_PARAM_SIZE_HINT]: bytes.length,
    },
  }).length;
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const { memory, hc_control, hc_begin, hc_run, hc_release } = instance.exports;
  const control = hc_control();
  // A call through the compute ABI, `hc_begin` to `hc_release`, as Wasmtime ran it.
  const run = ({ export: id, args, limit, word0, label }) => {
    const input = new BigUint64Array(args.map(BigInt));
    const begun = hc_begin(id, input.byteLength, BigInt(limit), STEPS, KEY, KEY);
    let record = new Uint32Array(memory.buffer, control, 8);
    if (begun !== 0) throw new Error(`${label}: V8 hc_begin ${begun}`);
    new Uint8Array(memory.buffer, record[2], input.byteLength).set(new Uint8Array(input.buffer));
    const status = hc_run();
    record = new Uint32Array(memory.buffer, control, 8);
    const word =
      record[5] >= 8 ? new DataView(memory.buffer, record[4], 8).getBigUint64(0, true) : null;
    if (status !== 0 || word !== (word0 === null ? null : BigInt(word0))) {
      throw new Error(`${label}: V8 status ${status} word ${word}, Wasmtime word ${word0}`);
    }
    if (hc_release() !== 0) throw new Error(`${label}: V8 hc_release`);
  };
  const calls = record.calls.map((c) => {
    const started = performance.now();
    let best = Infinity;
    for (let runs = 0; runs < 3 || (performance.now() - started < 300 && runs < 1000); runs++) {
      const t = performance.now();
      run(c);
      best = Math.min(best, performance.now() - t);
    }
    return { label: c.label, wasmtime_ns: c.wasmtime_ns, v8_ns: Math.round(best * 1e6) };
  });
  const corpus = record.calls[0]?.label.split(':')[0] ?? record.module;
  rows.push({ corpus, module: record.module, bytes: bytes.length, brotli, calls });
}

const corpora = [...new Set(rows.map((r) => r.corpus))].map((corpus) => {
  const modules = rows.filter((r) => r.corpus === corpus);
  const calls = modules.flatMap((m) => m.calls);
  return {
    corpus,
    modules: modules.length,
    calls: calls.length,
    raw_bytes: Math.round(geomean(modules.map((m) => m.bytes))),
    brotli_bytes: Math.round(geomean(modules.map((m) => m.brotli))),
    wasmtime_ns: Math.round(geomean(calls.map((c) => c.wasmtime_ns))),
    v8_ns: Math.round(geomean(calls.map((c) => c.v8_ns))),
  };
});
console.log(`node ${process.version}`);
console.table(corpora);
if (out) writeFileSync(out, JSON.stringify({ node: process.version, corpora, rows }, null, 2));
