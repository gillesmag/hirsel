import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {copyFile, readFile, writeFile} from 'node:fs/promises';
import {createServer} from 'node:http';
import {join, resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import {fixtures, readDocGolden, runFixtures, scopedLaw, toHex} from './fixtures.mjs';

const [mode, sdkArg, fingerprintArg, workArg] = process.argv.slice(2);
if (mode === 'payer-scopes') {
    await payerScopes(await readFile(sdkArg));
    process.exit(0);
}
const docGoldenArg = mode === 'consumer' ? process.argv[6] : process.argv[11];
const sdk = resolve(sdkArg);
const work = resolve(workArg);
const fingerprint = await readFile(fingerprintArg);
assert.equal(fingerprint.length, 32);
const digest = fingerprint.toString('hex');
const binary = await readFile(join(sdk, 'compute.wasm'));
const docGolden = docGoldenArg ? readDocGolden(await readFile(docGoldenArg)) : undefined;
const cases = fixtures(digest, docGolden);
const {load} = await import(pathToFileURL(join(sdk, 'index.js')));

if (mode === 'consumer') {
    const results = await runFixtures(load, binary, cases, digest, false);
    await writeFile(join(work, 'results.json'), JSON.stringify(results));
    const version = globalThis.Deno?.version.deno ?? process.versions.bun ?? process.version;
    const scoped = await scopedLaw(load, binary);
    console.log(JSON.stringify({version, fixtureCount: cases.length, invocations: results.length, scoped}));
} else if (mode === 'matrix') {
    await matrix();
} else {
    throw new Error('expected matrix or consumer mode');
}

async function matrix() {
    const [deno, bun, tsc, playwright, wasmtimeRunner] = process.argv.slice(6);
    const url = new URL(import.meta.url);
    const {vectors} = await import(pathToFileURL(join(process.env.HIRSEL_CHECKOUT, 'core/std/tests/codec.mjs')));
    const codec = await import(pathToFileURL(join(sdk, 'codec.js')));
    console.log(`Shared SDK codec passed ${vectors(codec).cases} vectors`);
    const keys = new Set();
    const provider = {
        subtle: crypto.subtle,
        getRandomValues(bytes) {
            crypto.getRandomValues(bytes);
            keys.add(toHex(bytes));
            return bytes;
        },
    };
    const baseline = await runFixtures(source => load(source, {crypto: provider}), binary, cases, digest, false);
    const keyed = cases.filter(test => !test.machine || test.role === 'open').length;
    if (docGolden) assert.equal(keys.size, keyed, 'fresh Map key for each call entry and open');
    const scoped = await scopedLaw(load, binary);
    console.log(JSON.stringify({engine: 'Node', version: process.version, fixtureCount: cases.length, invocations: baseline.length, scoped}));
    for (const [engine, command, flags] of [
        ['Deno', deno, ['run', '--allow-read', '--allow-write']],
        ['Bun', bun, []],
    ]) {
        const args = [decodeURIComponent(url.pathname), 'consumer', sdk, fingerprintArg, work];
        if (docGoldenArg) args.push(docGoldenArg);
        const log = execFileSync(command, [...flags, ...args], {encoding: 'utf8'});
        const comparable = JSON.parse(await readFile(join(work, 'results.json')));
        assert.deepEqual(comparable, baseline, engine);
        console.log(JSON.stringify({engine, ...JSON.parse(log)}));
    }

    await writeFile(join(work, 'fixtures.json'), JSON.stringify({cases, expected: baseline}));
    const raw = execFileSync(wasmtimeRunner, [process.env.HIRSEL_CHECKOUT, process.env.HIRSEL_COMPUTE_KIT,
        'matrix', join(sdk, 'compute.wasm'), join(work, 'fixtures.json')], {encoding: 'utf8'});
    process.stdout.write(raw);

    const typedSource = join(work, 'consumer.mts');
    await copyFile(new URL('./consumer.mts', url), typedSource);
    execFileSync(tsc, ['--strict', '--target', 'es2022', '--module', 'nodenext', typedSource], {stdio: 'inherit'});
    const {echo} = await import(pathToFileURL(join(work, 'consumer.mjs')));
    const payload = Uint8Array.of(0xff);
    const typed = await echo(binary.buffer.slice(binary.byteOffset, binary.byteOffset + binary.byteLength), payload);
    const returned = value => ({tag: 'Returned', value});
    assert.deepEqual(typed, {
        number: returned(18446744073709551615n),
        bytes: returned(payload),
        nested: returned({label: 'é', value: {tag: 'Present', value: payload}, number: -0}),
        wire: {tag: 'Refused', error: {kind: 'Truncated', offset: 0n}},
        scoped: 0xff,
    });
    console.log('TypeScript consumer executed 5 calls');

    const tools = await import(pathToFileURL(resolve(playwright)));
    const sources = new Map([
        ['/', ['text/html', '<!doctype html><script type="module" src="/browser.mjs"></script>']],
        ['/browser.mjs', ['text/javascript', await readFile(new URL('./browser.mjs', url))]],
        ['/fixtures.mjs', ['text/javascript', await readFile(new URL('./fixtures.mjs', url))]],
    ]);
    for (const file of ['index.js', 'codec.js', 'compute.wasm']) {
        sources.set('/sdk/' + file, [file.endsWith('.wasm') ? 'application/wasm' : 'text/javascript', await readFile(join(sdk, file))]);
    }
    const server = createServer((request, response) => {
        const asset = sources.get(request.url);
        response.writeHead(asset ? 200 : 404, {'Content-Type': asset?.[0] ?? 'text/plain'});
        response.end(asset?.[1]);
    });
    await new Promise((ready, reject) => server.listen(0, '127.0.0.1', ready).once('error', reject));
    try {
        const origin = 'http://127.0.0.1:' + server.address().port;
        for (const [engine, launcher] of [['Chromium', tools.chromium], ['Firefox', tools.firefox]]) {
            const browser = await launcher.launch({headless: true});
            try {
                const page = await browser.newPage();
                const external = [];
                await page.route('**/*', route => {
                    if (new URL(route.request().url()).origin === origin) return route.continue();
                    external.push(route.request().url());
                    return route.abort();
                });
                await page.goto(origin);
                const arms = await page.evaluate(data => globalThis.runMatrix(data), {digest, docGolden});
                for (const arm of arms) assert.deepEqual(arm.results, baseline, engine + ' ' + arm.name);
                const scoped = arms.map(arm => arm.scoped);
                assert.deepEqual(scoped, ['revoked', 'revoked', 'revoked', 'revoked'], engine + ' scoped borrow');
                assert.deepEqual(external, [], engine + ' made an external request');
                console.log(JSON.stringify({engine, version: browser.version(), fixtureCount: cases.length,
                    invocations: arms.reduce((count, arm) => count + arm.results.length, 0), scoped: scoped[0]}));
            } finally {
                await browser.close();
            }
        }
    } finally {
        await new Promise((ready, reject) => server.close(error => error ? reject(error) : ready()));
    }
}

async function payerScopes(binary) {
    const module = await WebAssembly.compile(binary);
    function guest() {
        const {exports: abi} = new WebAssembly.Instance(module);
        const control = () => new Uint32Array(abi.memory.buffer, abi.hc_control(), 10);
        return (entry, arg, bytes) => {
            assert.equal(abi.hc_begin(entry, arg === undefined ? 0 : 8, bytes, 100000n, 0n, 0n), 0);
            const view = new DataView(abi.memory.buffer);
            if (arg !== undefined) view.setBigUint64(control()[2], arg, true);
            switch (abi.hc_run()) {
                case 0: {
                    const [, phase, , , start, size] = control();
                    assert.equal(phase, 2);
                    assert.ok(size === 0 || size === 8);
                    const value = size === 8 ? view.getBigUint64(start, true) : undefined;
                    assert.equal(abi.hc_release(), 0);
                    return {value};
                }
                case 2: {
                    assert.equal(abi.hc_detail(0), 0);
                    const [, phase, , , offset, , kind, site] = control();
                    assert.equal(phase, 3);
                    assert.notEqual(site, 0);
                    const a = view.getBigUint64(offset + 8, true);
                    const b = view.getBigUint64(offset + 16, true);
                    assert.equal(abi.hc_detail(1), 6);
                    assert.equal(abi.hc_release(), 0);
                    return {kind, a, b};
                }
                case 3:
                    assert.deepEqual([...control()], [2, 4, 0, 0, 0, 0, 32, 0, 0, 0]);
                    assert.equal(abi.hc_release(), 4);
                    assert.equal(abi.hc_begin(entry, 0, bytes, 100000n, 0n, 0n), 4);
                    return {stop: 'HostMemory'};
                default:
                    assert.fail('unexpected framed status');
            }
        };
    }

    // Framed result encoding needs its own bytes. The raw runner tests promotion
    // at 8 versus 7 bytes, and exact nested scope entry at 8 versus 7 bytes.
    const [section] = WebAssembly.Module.customSections(module, 'hirsel.compute.v2');
    const {descriptor: {entries}} = JSON.parse(new TextDecoder().decode(section));
    const entryId = name => entries.find(({path}) => path[0] === 'compute' && path[1] === name).id;
    const [promotion, edges, physical] =
        ['payer_promotion', 'payer_edges', 'payer_physical'].map(entryId);
    const call = guest();
    assert.deepEqual(call(promotion, undefined, 64n), {value: 45n});
    assert.deepEqual(call(edges, 0n, 64n), {value: 11n});
    assert.deepEqual(call(edges, 1n, 64n), {value: 41n});
    assert.deepEqual(call(edges, 2n, 64n), {kind: 2, a: 0n, b: 0n});

    // Find the exact physical frontier in this artifact. Beyond it the list
    // itself cannot fit. At it only the variant that enters a byte scope stops.
    const fill = (size, bound) => guest()(physical, 2n * size + BigInt(bound), 0xffffffffffffffffn);
    let room = 0n;
    let refused = BigInt(new WebAssembly.Instance(module).exports.memory.buffer.byteLength);
    while (refused - room > 1n) {
        const mid = (room + refused) / 2n;
        if (fill(mid, false).stop) refused = mid;
        else room = mid;
    }
    assert.ok(room > 0n);
    assert.deepEqual(fill(room, false), {value: undefined});
    assert.deepEqual(fill(room + 1n, false), {stop: 'HostMemory'});
    assert.deepEqual(fill(room, true), {stop: 'HostMemory'});
    // The aligned block prefix is 40 bytes and the payer payload is 16 bytes.
    assert.deepEqual(fill(room - 56n, true), {value: undefined});
    assert.deepEqual(fill(room - 55n, true), {stop: 'HostMemory'});
    console.log(`payer-scopes framed: payer fits after a payload of ${room - 56n}; one byte more stopped with HostMemory`);
}
