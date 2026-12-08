#!/usr/bin/env python3
"""Check installed compute exports, parity and uncompressed release ceilings."""
from pathlib import Path
import hashlib
import json
import os
import re
import shutil
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[2]
STD = '("std", Toolchain(package: "std", major: 1, authority: []))'
# Package, source fixture, selected entry, toolchain dependencies, ceiling in KiB.
FIXTURES = (
    ('scalar', None, 'identity', (), 32),
    ('rules', 'core/programs/checkbox_rules/rules.hirsel', 'validate_bit', (), 96),
    ('numbers', 'core/programs/wasm_numbers/numbers.hirsel', 'parse_decimal', (STD,), 128),
)


LEDGER = '''
pub type LedgerPosting: codec = Debit(u32, u64) | Credit(u32, u64)
pub opaque type Token: codec via u64(to: token_wire, from: token_read) { value: u64 }
fn token_wire(token: Token) -> View[u64] in token { view token.value }
fn token_read(take value: u64) -> Result[Token, ()] { Ok(Token(value: value)) }
pub type Ledger: codec {
    postings: List[LedgerPosting], nested: List[List[u32]], payload: Bytes, token: Token,
    scalars: ((), bool, char, u8, u16, u32, u64, i8, i16, i32, i64, f32, f64, String),
    status: Result[u32, String], optional: Option[(String, u32)],
    named: Map[u32, String], descending: std.codec.Desc[u32], guaranteed: Result[u32, Never],
}
pub fn echo(take ledger: Ledger) -> Ledger { take ledger }
pub fn batch(take packets: List[Bytes]) -> List[Bytes] {
    result.unwrap(bound bytes 0 { take packets })
}
fn native_limit() -> u64 { runtime.root_limit() }
fn native_relay() -> u64 { native_limit() }
pub fn refused_host() -> u64 { native_relay() }
pub fn selected() -> u64 {
    if target.arch == (Wasm32 : target.Arch) { 37 } else { native_relay() }
}
pub fn refused_wait() -> u64 waits {
    let (_clock, hand0) = provide.clock(0, 0)
    let mut hand = hand0
    let _ = clock.idle(mut hand)
    1
}
pub fn traffic_input(take secret: Secret) -> Result[schedule.Schedule, (schedule.ScheduleError, Option[Secret])] {
    schedule.import_traffic(Tls13(Aes128GcmSha256), take secret)
}
pub fn sealer_input(sealer: packet.Sealer) -> u64 { 0 }
pub fn opener_input(opener: packet.Opener) -> u64 { 0 }
pub fn mask_input(mask: packet.HeaderMask) -> u64 { 0 }
pub fn initial_schedule() -> u64 {
    match schedule.quic_initial(Client, b"public dcid") {
        Ok(_) => 1,
        Error(_) => 0,
    }
}

pub fn expected() -> Bytes {
    let mut postings: List[LedgerPosting] = list.new()
    list.push(mut postings, Debit(0x01020304u32, 9u64))
    list.push(mut postings, Credit(2u32, 10u64))
    let mut group: List[u32] = list.new()
    list.push(mut group, 7u32)
    let mut nested: List[List[u32]] = list.new()
    list.push(mut nested, take group)
    let mut named: Map[u32, String] = map.new()
    map.insert(mut named, 3u32, "mapped")
    let ledger = Ledger(postings: take postings, nested: take nested, payload: string.into_bytes("x"), token: Token(value: 17u64),
        scalars: ((), true, 'é', 1u8, 2u16, 3u32, 4u64, -5i8, -6i16, -7i32, -8i64, -0.5f32, 1.25f64, "é"),
        status: Error("closed"), optional: Some(("open", 31u32)), named: take named,
        descending: std.codec.Desc(value: 19u32), guaranteed: Ok(23u32))
    let c: std.codec.Codec[Ledger] = std.codec.of()
    let mut out: Bytes = list.new()
    result.unwrap(std.codec.encode(c, mut out, ledger))
    take out
}
pub fn map_revision() -> u64 {
    match code.revision(code.describe(expected)) {
        Some(revision) => list.len(revision),
        None => 0,
    }
}
pub fn unselected() -> u32 { 5 }
pkg fn hidden() -> u32 { 7 }
pub fn generic[T](take x: T) -> T { take x }
'''

CONSUMER = '''
import assert from 'node:assert/strict';
import {webcrypto} from 'node:crypto';
import {readFile, writeFile} from 'node:fs/promises';
import {load} from './sdk/index.js';
import {makeCodec} from './sdk/codec.js';
import {load as renamed} from './renamed/index.js';
import {load as mapFree} from './map-free/index.js';
const bytes = await readFile(new URL('./sdk/compute.wasm', import.meta.url));
const changed = await readFile(new URL('./renamed/compute.wasm', import.meta.url));
const binding = await load(bytes, {crypto: webcrypto}), other = await renamed(changed, {crypto: webcrypto});
const descriptor = bytes => JSON.parse(new TextDecoder().decode(
    WebAssembly.Module.customSections(new WebAssembly.Module(bytes), 'hirsel.compute.v2')[0])).descriptor;
const limits = {bytes: 1_000_000n, steps: 10_000_000n};
const withoutMap = await readFile(new URL('./map-free/compute.wasm', import.meta.url));
assert.equal(descriptor(withoutMap).mapKey, false);
assert.equal(descriptor(bytes).mapKey, true);
let keyDraws = 0;
const crypto = {
    subtle: webcrypto.subtle,
    getRandomValues(key) {
        keyDraws += 1;
        return webcrypto.getRandomValues(key);
    },
};
const keyless = await mapFree(withoutMap, {crypto});
const keyed = await load(bytes, {crypto});
const revision = new Uint8Array(8);
for (let i = 0; i < 2; i++) {
    assert.equal(keyless.rawInto.modules.ledger.entries.map_revision(revision, new Uint8Array(0), limits), 8);
    assert.equal(new DataView(revision.buffer).getBigUint64(0, true), 32n);
}
assert.equal(keyDraws, 0);
assert.equal(keyed.call.modules.ledger.entries.expected(limits).tag, 'Returned');
assert.equal(keyDraws, 1);
// Copy an encoded call's result out of a reused destination for comparison.
const dest = new Uint8Array(4096);
const into = (f, frame) => {
    const n = f(dest, frame, limits);
    return typeof n === 'number' ? {tag: 'Returned', value: dest.slice(0, n)} : n;
};
for (const [name, args, message] of [
    ['abort_missing', [], 'NotFound("missing")'],
    ['abort_depth', [], 'Deep(A(B(C(D(...)))))'],
    ['abort_long', ['é'.repeat(300)], 'NotFound("' + 'é'.repeat(121) + '...'],
    ['abort_private', [], 'Private(<AbortPrivate>)'],
]) {
    const outcome = binding.call.modules.ledger.entries[name](...args, limits);
    assert.equal(outcome.tag, 'Failed');
    assert.deepEqual(outcome.causes.map(({kind, message}) => [kind, message]), [['Unwrap', message]]);
}
const value = {
    postings: [{tag: 'Debit', values: [0x01020304, 9n]}, {tag: 'Credit', values: [2, 10n]}],
    nested: [[7]], payload: Uint8Array.of(120), token: 17n,
    scalars: [undefined, true, 'é', 1, 2, 3, 4n, -5, -6, -7, -8n, -0.5, 1.25, 'é'],
    status: {tag: 'Error', value: 'closed'}, optional: {tag: 'Some', value: ['open', 31]},
    named: new Map([[3, 'mapped']]), descending: 19, guaranteed: {tag: 'Ok', value: 23},
};
const expected = binding.call.modules.ledger.entries.expected(limits);
assert.equal(expected.tag, 'Returned');
const echo = descriptor(bytes).entries.find(({path}) => path.join('.') === 'ledger.echo');
const {root, definitions} = echo.parameters[0];
assert.deepEqual(makeCodec(root, definitions).encode(value), expected.value);
assert.deepEqual(into(binding.rawInto.modules.ledger.entries.echo, expected.value), expected);
// A destination one byte short is refused with the needed length and left untouched.
const short = new Uint8Array(expected.value.length - 1).fill(0xee);
assert.deepEqual(binding.rawInto.modules.ledger.entries.echo(short, expected.value, limits),
    {tag: 'Refused', error: {kind: 'Destination', required: expected.value.length}});
assert.ok(short.every(byte => byte === 0xee));
assert.deepEqual(into(binding.rawInto.modules.ledger.entries.echo, expected.value), expected);
assert.deepEqual(binding.call.modules.ledger.entries.echo(value, limits), {tag: 'Returned', value});
assert.deepEqual(binding.call.modules.ledger.entries.selected(limits), {tag: 'Returned', value: 37n});
const packets = [Uint8Array.of(71, 31), new Uint8Array(), Uint8Array.of(9, 0, 62)];
const batch = binding.call.modules.ledger.entries.batch(packets, limits);
assert.deepEqual(batch, {tag: 'Returned', value: packets});
assert.deepEqual(binding.call.modules.ledger.entries.batch([Uint8Array.of(255, 255)], limits),
    {tag: 'Returned', value: [Uint8Array.of(255, 255)]});
assert.deepEqual(other.call.modules.ledger.entries.batch([Uint8Array.of(12)], limits),
    {tag: 'Returned', value: [Uint8Array.of(12)]});
const transferred = await new Promise(resolve => {
    const {port1, port2} = new MessageChannel();
    port1.onmessage = ({data}) => { port1.close(); port2.close(); resolve(data); };
    port2.postMessage(batch.value, batch.value.map(packet => packet.buffer));
});
assert.deepEqual(transferred, packets);
assert.deepEqual(binding.call.modules.ledger.entries.batch(packets, limits), {tag: 'Returned', value: packets});

const invalid = expected.value.slice();
const at = invalid.length - 8;
invalid[at] = 1;
assert.deepEqual(into(binding.rawInto.modules.ledger.entries.echo, invalid), {tag: 'Refused', error: {kind: 'Invalid', offset: BigInt(at)}});
await writeFile(new URL('./ledger-parity.json', import.meta.url), JSON.stringify(
    [expected.value, invalid].map(input => ({export: echo.definition, input: Buffer.from(input).toString('hex')}))));
assert.equal(binding.call.modules.ledger.entries.unselected, undefined);
const words = Uint8Array.of(3, 0, 0, 0, 5, 0, 0, 0, 7, 0, 0, 0, 11, 0, 0, 0, 13, 0, 0, 0);
const labels = [3, 5, 7, 11, 13, limits];
const expectedLabel = {tag: 'Returned', value: Uint8Array.of(180, 0, 0, 0)};
for (const sdk of [binding, other]) {
    assert.deepEqual(sdk.call.modules.labels.entries.apply(...labels), {tag: 'Returned', value: 180});
    assert.deepEqual(into(sdk.rawInto.modules.labels.entries.apply, words), expectedLabel);
    const child = sdk.call.modules.labels.modules.apply;
    assert.equal(Object.getPrototypeOf(child.entries), null);
    assert.deepEqual(child.entries.leaf(limits), {tag: 'Returned', value: 41});
    assert.deepEqual(into(sdk.rawInto.modules.labels.modules.apply.entries.leaf, new Uint8Array()),
        {tag: 'Returned', value: Uint8Array.of(41, 0, 0, 0)});
}
const signatures = bytes => descriptor(bytes).entries.map(({id, path, argumentsFingerprint, resultFingerprint}) =>
    ({id, path, argumentsFingerprint, resultFingerprint}));
assert.deepEqual(signatures(bytes), signatures(changed));
assert.deepEqual(descriptor(bytes).entries.slice(0, 2).map(({id, definition, path}) => [id, definition, path]), [
    [0, 'app.example/compute_dx@1/labels/apply', ['labels', 'apply']],
    [1, 'app.example/compute_dx@1/labels/apply/leaf', ['labels', 'apply', 'leaf']],
]);
'''


def check_dx(compiler, scratch, node, tsc):
    scratch = scratch / 'dx'
    scratch.mkdir()
    package = scratch / 'app'
    package.mkdir()
    native = scratch / 'native'
    native.mkdir()
    (scratch / 'hirsel.hcfg').write_text('pkg_v1.Workspace(members: ["app", "native"])\n')
    (native / 'hirsel.hcfg').write_text(
        'pkg_v1.Package(name: "app.example/native", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, '
        'sources: [("native.hirsel", "native")], dependencies: [], program: Some(Program(grants: Some([Clock])))'
        ')\n')
    (native / 'native.hirsel').write_text('pub fn read_clock(clock: Clock) -> u64 { 7 }\n')
    env = {'PATH': '', 'HOME': str(scratch), 'TMPDIR': str(scratch), 'HIRSEL_JOBS': '1'}
    identity = 'app.example/compute_dx@1'

    def manifest(entries, profile=''):
        (package / 'hirsel.hcfg').write_text(
            'pkg_v1.Package(name: "app.example/compute_dx", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, '
            'sources: [("ledger.hirsel", "ledger"), ("labels.hirsel", "labels"), '
            '("overlap.hirsel", "labels.apply")], '
            f'dependencies: [{STD}], compute_exports: Some({json.dumps(entries)}){profile})\n')

    aborts = (ROOT / 'core/front/fixtures/unwrap-abort.hirsel').read_text()
    (package / 'ledger.hirsel').write_text(LEDGER + '\n' + aborts)
    (package / 'overlap.hirsel').write_text('pub fn leaf() -> u32 { 41 }\n')
    labels = package / 'labels.hirsel'
    source = '''pub fn apply(shard: u32, debit: u32, credit: u32, limits: u32, class: u32) -> u32 {
        shard + debit * 2u32 + credit * 3u32 + limits * 5u32 + class * 7u32
    }\n'''
    labels.write_text(source)
    selected = ['ledger.echo', 'ledger.expected', 'ledger.batch', 'ledger.selected', 'labels.apply', 'labels.apply.leaf',
                'ledger.abort_missing', 'ledger.abort_depth', 'ledger.abort_long', 'ledger.abort_private']
    manifest(selected)
    subprocess.run([compiler, 'lock', scratch], cwd=scratch, env=env, check=True)
    lock = (scratch / 'hirsel.lock').read_bytes()

    def run(command, output, entries=(), target='wasm32'):
        return subprocess.run([compiler, *command, package, '--locked', '--target', target,
                               '--store', scratch / 'store', '-o', output, *entries],
                              cwd=scratch, env=env, capture_output=True)

    def explicit(entries):
        return [part for entry in entries for part in ('--entry', f'{identity}/{entry.replace(".", "/")}')]

    build, sdk = ['build'], ['sdk', 'ts']
    for command, output, entries, target in (
        (build, 'declared.wasm', [], 'wasm32'),
        (build, 'explicit.wasm', explicit(selected[::-1]), 'wasm32-unknown-unknown'),
        (sdk, 'sdk', [], 'wasm32'),
        (sdk, 'explicit', explicit(selected[::-1]), 'wasm32-unknown-unknown'),
    ):
        result = run(command, output, entries, target)
        assert result.returncode == 0, result.stderr.decode()
    wasm = (scratch / 'declared.wasm').read_bytes()
    measured = run(build, 'measured.wasm', ['--json'])
    assert measured.returncode == 0, measured.stderr.decode()
    report = json.loads(measured.stdout)['result']
    assert (scratch / 'measured.wasm').read_bytes() == wasm
    assert (report['raw_bytes'], report['sha256']) == (len(wasm), hashlib.sha256(wasm).hexdigest())
    assert report['exports'] == sorted(explicit(selected)[1::2])
    compressed = report['compressed']
    assert compressed['format'] == 'zstd' and compressed['level'] == 9
    assert 0 < compressed['bytes'] < len(wasm)
    symbols = report['retained_symbols']
    assert any(row['name'] == 'hc_run' and row['section'] == 'code' for row in symbols)
    assert any(row['section'] == 'data' and row['bytes'] > 0 for row in symbols)
    assert all(not row['name'].startswith('hirsel_core_packet_') for row in symbols)
    definitions = {row.get('definition') for row in symbols}
    # Optimisation may inline an export's body into its entry; its thunk, a
    # `batch$...` adapter, still names it.
    batch = f'{identity}/ledger/batch'
    assert any(d == batch or str(d).startswith(f'{batch}$') for d in definitions), sorted(map(str, definitions))
    assert f'{identity}/ledger/native_limit' not in definitions
    assert wasm == (scratch / 'explicit.wasm').read_bytes() == (scratch / 'sdk/compute.wasm').read_bytes()
    for file in (scratch / 'sdk').iterdir():
        assert file.read_bytes() == (scratch / 'explicit' / file.name).read_bytes(), file.name
    plain_files = {'compute.wasm', 'index.js', 'index.d.ts', 'codec.js', 'codec.d.ts', 'modules.json'}
    assert {file.name for file in (scratch / 'sdk').iterdir()} == plain_files
    result = run(sdk, 'map-free', [*explicit(['ledger.map_revision']), '--package', 'my-pkg'])
    assert result.returncode == 0, result.stderr.decode()
    assert {file.name for file in (scratch / 'map-free').iterdir()} == plain_files | {'package.json'}
    package_json = json.loads((scratch / 'map-free/package.json').read_text())
    assert package_json['name'] == 'my-pkg' and package_json['type'] == 'module'
    decl = (scratch / 'sdk/index.d.ts').read_text()
    assert re.search(r'\[shard: Arg\d+_0, debit: Arg\d+_1, credit: Arg\d+_2, '
                     r'\$limits: Arg\d+_3, \$class: Arg\d+_4, limits: Limits\]', decl), decl
    subprocess.run([node, tsc, '--strict', '--noEmit', '--target', 'es2022', scratch / 'sdk/index.d.ts'], check=True)
    labels.write_text(source.replace('shard', 'lane_'))
    manifest(selected[::-1])
    result = run(sdk, 'renamed')
    assert result.returncode == 0, result.stderr.decode()
    assert 'lane_: Arg' in (scratch / 'renamed/index.d.ts').read_text()
    (scratch / 'consumer.mjs').write_text(CONSUMER)
    subprocess.run([node, scratch / 'consumer.mjs'], check=True)
    parity_agrees(compiler, package, scratch, env, 2, '--inputs', scratch / 'ledger-parity.json')
    for entries, diagnostic in (
        (['ledger.missing'], 'not found'),
        (['ledger.refused_host'], f'{identity}/ledger/refused_host -> {identity}/ledger/native_relay -> '
                                  f'{identity}/ledger/native_limit'),
        (['ledger.refused_wait'], 'compute requires a closed synchronous function'),
        (['ledger.traffic_input'], 'boundary carries a capability'),
        (['ledger.sealer_input'], 'resource or borrowed boundary type'),
        (['ledger.opener_input'], 'resource or borrowed boundary type'),
        (['ledger.mask_input'], 'resource or borrowed boundary type'),
        (['ledger.initial_schedule'], 'unavailable runtime operation schedule.quic_initial'),
        (['ledger.hidden'], 'compute requires a public function'),
        (['ledger.generic'], 'compute requires a closed synchronous function'),
        (['ledger.echo', 'ledger.echo'], 'DuplicateStubName'),
    ):
        manifest(entries)
        for command in (build, sdk):
            declared = run(command, 'refused')
            flags = run(command, 'refused', explicit(entries))
            assert declared.returncode == flags.returncode == 2, (entries, declared, flags)
            assert declared.stderr == flags.stderr and diagnostic in declared.stderr.decode(), (entries, declared, flags)
            if entries == ['ledger.refused_host']:
                assert b'runtime.root_limit' in declared.stderr, declared.stderr
    # 16 pages are 1 MiB: the declared 1 MiB stack and the 1 MiB wire buffer cannot both fit.
    manifest(selected, ', compute: Some(Compute(memory_pages: 16, stack_bytes: 1048576))')
    for command in (build, sdk):
        refused = run(command, 'refused')
        assert refused.returncode == 2 and b'compute.memory_pages: 16 pages' in refused.stderr, refused
    assert (scratch / 'hirsel.lock').read_bytes() == lock


RESERVATION_CONSUMER = '''
import assert from 'node:assert/strict';
import {readFile, writeFile} from 'node:fs/promises';
import {PerformanceObserver, performance} from 'node:perf_hooks';
import v8 from 'node:v8';
import vm from 'node:vm';
import {load} from './reservation-sdk/index.js';
import {load as loadOracle} from './reservation-oracle/index.js';
import {makeCodec} from './reservation-sdk/codec.js';
const wasm = await readFile(new URL('./reservation.wasm', import.meta.url));
const module = new WebAssembly.Module(wasm);
assert.deepEqual(WebAssembly.Module.imports(module), []);
const binding = await load(wasm);
const oracle = await loadOracle(await readFile(new URL('./reservation-oracle/compute.wasm', import.meta.url)));
const limits = {bytes: 1_000_000n, steps: 10_000_000n};
const octets = text => new TextEncoder().encode(text);
const terms = {
    id: {coordinator: octets('coordinator'), order_id: 1n, leg: 0},
    participant: octets('participant'), resource_key: octets('resource'), unit: octets('usd'),
    side: {tag: 'Credit'}, amount: 7n, expires_at: 10n,
};
const expected = oracle.call.modules.client.entries.expected(limits);
assert.equal(expected.tag, 'Returned');
const {descriptor} = JSON.parse(new TextDecoder().decode(WebAssembly.Module.customSections(module, 'hirsel.compute.v2')[0]));
const [entry] = descriptor.entries;
assert.deepEqual(entry.path, ['client', 'amount']);
const {root, definitions} = entry.parameters[0];
const codec = makeCodec(root, definitions);
assert.deepEqual(codec.encode(terms), expected.value);
const amount = Uint8Array.of(7, 0, 0, 0, 0, 0, 0, 0);
const dest = new Uint8Array(4096);
const into = (f, frame) => {
    const n = f(dest, frame, limits);
    return typeof n === 'number' ? {tag: 'Returned', value: dest.slice(0, n)} : n;
};
assert.deepEqual(into(binding.rawInto.modules.client.entries.amount, expected.value), {tag: 'Returned', value: amount});
// After warm-up, steady-state encoded calls allocate nothing on the JS heap: a
// per-call object of even 16 bytes would fill new space and force scavenges.
assert.ok(!descriptor.mapKey, 'the allocation law needs an artifact without a Map key');
const out = new Uint8Array(8);
const step = () => binding.rawInto.modules.client.entries.amount(out, expected.value, limits);
for (let i = 0; i < 20_000; i++) step();
const youngBytes = () => v8.getHeapSpaceStatistics().find(space => space.space_name === 'new_space').space_used_size;
// Empty the young generation so warm-up garbage cannot force a collection
// inside the measured loop, then count only collections that start in it.
v8.setFlagsFromString('--expose-gc');
vm.runInNewContext('gc')();
const starts = [];
const observer = new PerformanceObserver(list => { for (const entry of list.getEntries()) starts.push(entry.startTime); });
observer.observe({entryTypes: ['gc']});
const calls = 1_000_000;
const before = youngBytes();
const opened = performance.now();
let written = 0;
for (let i = 0; i < calls; i++) written += step();
const closed = performance.now();
const grown = youngBytes() - before;
await new Promise(resolve => setTimeout(resolve, 10));
observer.disconnect();
const collections = starts.filter(at => at >= opened && at <= closed).length;
assert.equal(written, amount.length * calls);
assert.deepEqual(out, amount);
assert.ok(collections === 0 && grown < calls,
    `${calls} steady rawInto calls caused ${collections} collections and ${grown} young bytes`);
console.log(`dist: ${calls} steady rawInto calls allocated ${grown} young bytes with ${collections} collections`);
assert.deepEqual(binding.call.modules.client.entries.amount(terms, limits), {tag: 'Returned', value: 7n});
assert.deepEqual(into(oracle.rawInto.modules.client.entries.echo, expected.value), expected);
assert.deepEqual(oracle.call.modules.client.entries.echo(terms, limits), {tag: 'Returned', value: terms});
await writeFile(new URL('./reservation-parity.json', import.meta.url), JSON.stringify(['amount', 'echo'].map(name => ({
    export: entry.definition.replace(/amount$/, name), input: Buffer.from(expected.value).toString('hex'),
}))));
'''


def check_reservation(compiler, scratch, env, node):
    package = scratch / 'reservation_consumer'
    package.mkdir()
    name = 'app.example/reservation_consumer'
    (package / 'hirsel.hcfg').write_text(
        f'pkg_v1.Package(name: "{name}", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, '
        'sources: [("client.hirsel", "client")], '
        f'dependencies: [{STD}, ("reservation", Toolchain(package: "reservation", major: 1, authority: []))], '
        'compute_exports: Some(["client.amount"]))\n')
    (package / 'client.hirsel').write_text(
        '''pub fn amount(terms: reservation.Terms) -> u64 { terms.amount }
pub fn echo(take terms: reservation.Terms) -> reservation.Terms { take terms }
pub fn expected() -> Bytes {
    let terms = reservation.Terms(id: reservation.ReservationId(coordinator: b"coordinator", order_id: 1, leg: 0),
        participant: b"participant", resource_key: b"resource", unit: b"usd", side: Credit, amount: 7, expires_at: 10)
    let c: std.codec.Codec[reservation.Terms] = std.codec.of()
    let mut out: Bytes = list.new()
    result.unwrap(std.codec.encode(c, mut out, terms))
    take out
}
''')
    oracle = ['--entry', f'{name}@1/client/expected', '--entry', f'{name}@1/client/echo']
    for command, output, entries in (
        (['build'], 'reservation.wasm', []),
        (['sdk', 'ts'], 'reservation-sdk', []),
        (['sdk', 'ts'], 'reservation-oracle', oracle),
    ):
        subprocess.run([compiler, *command, package, '--target', 'wasm32', '-o', scratch / output, *entries],
                       cwd=scratch, env=env, check=True)
    (scratch / 'reservation.mjs').write_text(RESERVATION_CONSUMER)
    subprocess.run([node, scratch / 'reservation.mjs'], check=True)
    parity_agrees(compiler, package, scratch, env, 2, '--inputs', scratch / 'reservation-parity.json')


def parity_agrees(compiler, package, scratch, env, calls, *selection):
    agreement = subprocess.run([compiler, 'compute', 'parity', package, *selection],
                               cwd=scratch, env=env, text=True, capture_output=True)
    if agreement.returncode or f'{calls} calls agree on native and Wasm32' not in agreement.stdout:
        raise ValueError(f'compute parity expected agreement, got '
                         f'{agreement.returncode}\n{agreement.stdout}{agreement.stderr}')
    print(agreement.stdout, end='', flush=True)


MACHINE = """
pub type Counter { seen: Map[u64, u64] }
pub fn open(first: u64) -> Counter {
    let mut seen: Map[u64, u64] = map.new()
    map.insert(mut seen, first, 1)
    Counter(seen: take seen)
}
pub fn restore(take seed: List[(u64, u64)]) -> Result[Counter, ()] {
    if list.len(seed) == 0 {
        return Error(())
    }
    let mut seen: Map[u64, u64] = map.new()
    let mut i = 0u64
    while i < list.len(seed) {
        let (key, n) = seed[i]
        map.insert(mut seen, key, n)
        i += 1
    }
    Ok(Counter(seen: take seen))
}
pub fn bump(mut counter: Counter, key: u64) -> u64 {
    let n = match map.remove(mut counter.seen, key) {
        Some(n) => n + 1,
        None => 1,
    }
    map.insert(mut counter.seen, key, n)
    n
}
pub fn spend(mut counter: Counter, key: u64) -> u64 {
    match map.remove(mut counter.seen, key) {
        Some(n) => 42 / (n - 1),
        None => 0,
    }
}
pub fn rows(counter: Counter) -> List[(u64, u64)] {
    let mut out: List[(u64, u64)] = list.new()
    for (key, n) in counter.seen {
        list.push(mut out, (key, n))
    }
    take out
}
pub fn skewed(mut counter: Counter, key: u64) -> u64 {
    bump(mut counter, different(key))
}
pub fn inspect(counter: Counter, divisor: u64) -> u64 { map.len(counter.seen) / divisor }
pub fn decline(mut counter: Counter) -> Result[(), u64] { Error(map.len(counter.seen)) }
"""


def parity(compiler, scratch, env):
    package = scratch / 'parity'
    package.mkdir()

    def manifest(state=''):
        (package / 'hirsel.hcfg').write_text(
            'pkg_v1.Package(name: "app.example/parity", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, '
            f'sources: [("parity.hirsel", "parity")], dependencies: []{state})\n')

    manifest()
    (package / 'parity.hirsel').write_text(
        'pub fn identity(x: u64) -> u64 { x }\n'
        'pub fn division(x: u64) -> u64 { 42 / x }\n'
        'pub fn timeout(x: u64) -> u64 { let mut i = 0u64; while i < x { i += 1 }; i }\n'
        'pub fn different(x: u64) -> u64 {\n'
        '    if target.arch == (Wasm32 : target.Arch) { x + 1 } else { x }\n'
        '}\n' + MACHINE)
    root = 'app.example/parity@1/parity/'
    zero = '0000000000000000'
    command = [compiler, 'compute', 'parity', package]
    parity_agrees(compiler, package, scratch, env, 2,
                  '--export', root + 'identity', '--input', '2a00000000000000', '--input', '00')
    parity_agrees(compiler, package, scratch, env, 1,
                  '--export', root + 'timeout', '--input', 'ffffffffffffffff')
    inputs = scratch / 'parity.json'
    inputs.write_text(json.dumps([
        {'export': root + 'division', 'input': zero},
        {'export': root + 'different', 'input': zero},
        {'export': root + 'different', 'input': '0500000000000000'},
    ]))
    mismatch = subprocess.run([*command, '--inputs', inputs], cwd=scratch, env=env,
                              text=True, capture_output=True)
    expected = [
        f'{root}different input 2: result byte 0 differs (native 00, Wasm32 01)',
        f'{root}different input 3: result byte 0 differs (native 05, Wasm32 06)',
    ]
    if mismatch.returncode != 1 or mismatch.stderr.splitlines() != expected:
        raise ValueError(f'compute parity expected two byte divergences, got '
                         f'{mismatch.returncode}\n{mismatch.stdout}{mismatch.stderr}')

    # M1. The state holds a Map, so its probing depends on the key each target opens with.
    def word(n):
        return n.to_bytes(8, 'little').hex()

    def frame(name, *words):
        return {'export': root + name, 'input': ''.join(words)}

    state = ['--state', root + 'Counter']
    pairs = '02000000' + word(7) + word(2) + word(5) + word(1)
    inputs.write_text(json.dumps([
        # The second spend removes the 5 and then divides by zero: Retired from there on.
        {'open': frame('open', word(7)),
         'frames': [frame('bump', word(7)), frame('bump', word(5)), frame('rows'), frame('identity', word(42)),
                    frame('spend', word(7)), frame('rows'), frame('spend', word(5)), frame('rows'),
                    frame('identity', word(42))]},
        # The open returns Error, so both frames are NoMachine.
        {'open': frame('restore', '00000000'), 'frames': [frame('rows'), frame('bump', word(7))]},
        {'open': frame('restore', pairs), 'frames': [frame('rows'), frame('bump', word(5)), frame('rows')]},
        {'frames': [frame('identity', word(1)), frame('division', zero), frame('identity', word(2))]},
        frame('identity', word(3)),
    ]))
    parity_agrees(compiler, package, scratch, env, 21, *state, '--inputs', inputs)
    manifest(', compute_state: Some("parity.Counter")')
    parity_agrees(compiler, package, scratch, env, 21, '--inputs', inputs)
    # A step that differs by target is reported at its frame, and so is the view of what it wrote.
    inputs.write_text(json.dumps([
        frame('identity', word(3)),
        {'open': frame('open', word(1)), 'frames': [frame('skewed', word(1)), frame('rows')]},
    ]))
    mismatch = subprocess.run([*command, '--inputs', inputs], cwd=scratch, env=env,
                              text=True, capture_output=True)
    expected = [
        f'{root}skewed input 2 frame 1: result byte 0 differs (native 02, Wasm32 01)',
        f'{root}rows input 2 frame 2: result byte 0 differs (native 01, Wasm32 02)',
    ]
    if mismatch.returncode != 1 or mismatch.stderr.splitlines() != expected:
        raise ValueError(f'compute parity expected two frame divergences, got '
                         f'{mismatch.returncode}\n{mismatch.stdout}{mismatch.stderr}')
    # Each follows a valid trace, so the artifact has an open export.
    for trace, refusal in (
        ({'frames': [frame('rows')]}, 'rows input 2 frame 1: a step or view needs a trace with an `open`'),
        ({'open': frame('open', word(1)), 'frames': [frame('restore', pairs)]},
         'restore input 2 frame 1: an open belongs in the trace\'s `open`'),
        ({'open': frame('rows'), 'frames': []}, 'rows input 2 frame 0: expected an open export'),
        (frame('bump', word(1)), 'bump input 2: a step or view needs a trace with an `open`'),
    ):
        inputs.write_text(json.dumps([{'open': frame('open', word(1)), 'frames': []}, trace]))
        refused = subprocess.run([*command, '--inputs', inputs], cwd=scratch, env=env,
                                 text=True, capture_output=True)
        if refused.returncode != 2 or refusal not in refused.stderr:
            raise ValueError(f'compute parity expected {refusal!r}, got '
                             f'{refused.returncode}\n{refused.stdout}{refused.stderr}')
    manifest()
    print('dist: compute parity agrees on values, codec refusals, division traps and machine traces, '
          'and reports the seeded pair and frame divergences', flush=True)


def check_machine_sdk(compiler, scratch, env, node):
    root = 'app.example/parity@1/parity/'
    entries = [part for name in ('open', 'spend', 'inspect', 'decline', 'rows')
               for part in ('--entry', root + name)]
    selection = [scratch / 'parity', '--target', 'wasm32', '--state', root + 'Counter', *entries]
    (scratch / 'machine.mjs').write_text("""
import assert from 'node:assert/strict';
import {webcrypto} from 'node:crypto';
import {readFile} from 'node:fs/promises';
import {load} from './machine-sdk/index.js';
const wasm = await readFile(new URL('./machine-sdk/compute.wasm', import.meta.url));
const binding = await load(wasm, {crypto: webcrypto});
const limits = {bytes: 1_000_000n, steps: 10_000_000n};
const first = binding.open.modules.parity.entries.open(7n, limits);
const second = binding.open.modules.parity.entries.open(11n, limits);
assert.equal(first.tag, 'Returned');
assert.equal(second.tag, 'Returned');
const machine = first.value, peer = second.value, held = machine.held;
assert.ok(held > 0n);
assert.deepEqual(machine.step.modules.parity.entries.decline(limits), {tag: 'Returned', value: {tag: 'Error', value: 1n}});
assert.equal(machine.retired, false);
const view = machine.view.modules.parity.entries.inspect(0n, limits);
assert.equal(view.tag, 'Failed');
assert.deepEqual(view.causes.map(({kind}) => kind), ['Division']);
assert.equal(machine.retired, false);
assert.equal(machine.held, held);
assert.deepEqual(machine.view.modules.parity.entries.rows(limits), {tag: 'Returned', value: [[7n, 1n]]});
const step = machine.step.modules.parity.entries.spend(7n, limits);
assert.equal(step.tag, 'Failed');
assert.deepEqual(step.causes.map(({kind}) => kind), ['Division']);
assert.equal(machine.retired, true);
assert.equal(machine.held, 0n);
assert.deepEqual(peer.view.modules.parity.entries.rows(limits), {tag: 'Returned', value: [[11n, 1n]]});
peer.close();
assert.equal(peer.retired, false);
assert.equal(peer.held, 0n);
""")
    modules = []
    for goal in ['speed', 'size', None]:
        flags = ['--opt-goal', goal] if goal else []
        wasm = scratch / 'machine.wasm'
        subprocess.run([compiler, 'build', *selection, '--emit', 'wasm', *flags, '-o', wasm],
                       cwd=scratch, env=env, check=True)
        subprocess.run([compiler, 'sdk', 'ts', *selection, *flags, '-o', scratch / 'machine-sdk'],
                       cwd=scratch, env=env, check=True)
        modules.append(wasm.read_bytes())
        assert modules[-1] == (scratch / 'machine-sdk/compute.wasm').read_bytes()
        subprocess.run([node, scratch / 'machine.mjs'], check=True)
    assert modules[0] == modules[2]
    print(f'compute SDK module: speed {len(modules[0])} bytes, size {len(modules[1])} bytes', flush=True)
    assert len(modules[1]) < len(modules[0])


def check(compiler, work):
    with tempfile.TemporaryDirectory(prefix='compute-smoke-', dir=work) as temporary:
        scratch = Path(temporary)
        env = {'PATH': '', 'HOME': str(scratch), 'TMPDIR': str(scratch), 'HIRSEL_JOBS': '1'}
        parity(compiler, scratch, env)


class SizeRefusal(ValueError):
    """A built compute fixture exceeded its release budget."""


def doc_binding():
    """The Published binding shared by the perf canary and the Wasm checks."""
    manifest = (ROOT / 'bench/perf-canary/doc/hirsel.hcfg').read_text()
    binding = re.search(r'^        \(\n            "doc",\n            Published\([\s\S]*?^        \),$', manifest, re.M)
    if binding is None:
        raise ValueError('Doc canary manifest lacks its package pin')
    return binding[0]


def check_sizes(compiler, work):
    with tempfile.TemporaryDirectory(prefix='compute-size-', dir=work) as temporary:
        scratch = Path(temporary)
        env = {'PATH': '', 'HOME': str(scratch), 'TMPDIR': str(scratch), 'HIRSEL_JOBS': '1'}
        documents = ('docs', 'crates/hirsel-core-driver/examples/wasm_compute/docs.hirsel',
                     'apply_patch', (doc_binding().strip().removesuffix(','), STD), 726)
        for name, source, entry, deps, kib in (*FIXTURES, documents):
            package = scratch / name
            package.mkdir()
            (package / 'hirsel.hcfg').write_text(
                f'pkg_v1.Package(name: "app.example/{name}", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, '
                f'sources: [("{name}.hirsel", "{name}")], dependencies: [{", ".join(deps)}])\n')
            (package / f'{name}.hirsel').write_text(
                (ROOT / source).read_text() if source else 'pub fn identity(value: u64) -> u64 { value }\n')
            with tempfile.TemporaryDirectory(dir=scratch) as store:
                selection = [package, '--target', 'wasm32-unknown-unknown', '--store', store,
                             '--entry', f'app.example/{name}@1/{name}/{entry}']
                wasm = scratch / f'{name}.wasm'
                subprocess.run([compiler, 'build', *selection, '-o', wasm], cwd=scratch, env=env, check=True)
                size = wasm.stat().st_size
                if size > kib * 1024:
                    raise SizeRefusal(f'{name} compute module is {size} bytes, over {kib} KiB')
                if name == 'scalar':
                    sdk = scratch / 'sdk'
                    subprocess.run([compiler, 'sdk', 'ts', *selection, '--output', sdk],
                                   cwd=scratch, env=env, check=True)
                    if wasm.read_bytes() != (sdk / 'compute.wasm').read_bytes():
                        raise ValueError('installed build and sdk ts emitted different compute bytes')
                    ceiling = int((ROOT / 'crates/hirsel-sdk/src/compute_loader_bytes').read_text())
                    loader_size = sum((sdk / file).stat().st_size for file in ('index.js', 'codec.js'))
                    if loader_size >= ceiling:
                        raise SizeRefusal(f'scalar compute loader and codec are {loader_size} bytes, ceiling {ceiling}')
                print(f'dist: installed {name} compute module {size} bytes (ceiling {kib} KiB)', flush=True)


if __name__ == '__main__':
    with tempfile.TemporaryDirectory(prefix='compute-dx-') as temporary:
        scratch = Path(temporary)
        root = scratch / 'toolchain'
        compiler = Path(os.environ['HIRSEL_COMPUTE_COMPILER']).resolve()
        runtime = Path(os.environ['HIRSEL_NATIVE_RUNTIME']).resolve()
        link_kit = Path(os.environ['HIRSEL_NATIVE_LINK_KIT']).resolve()
        env = {**os.environ, 'HOME': str(scratch), 'TMPDIR': str(scratch)}
        subprocess.run([compiler, 'core-product', '--install', root, '--target', os.environ['HIRSEL_NATIVE_TARGET'],
                        '--runtime', runtime, '--link-kit', link_kit], env=env, check=True)
        shutil.copytree(os.environ['HIRSEL_COMPUTE_KIT'], root / 'compute')
        packet_oracle = Path(os.environ['HIRSEL_WASM_PACKET_ORACLE']).resolve()
        subprocess.run([packet_oracle, root / 'compute'], env=env, check=True)
        packet_fixture = Path(os.environ['HIRSEL_COMPUTE_PACKET_FIXTURE']).resolve()
        fixture = subprocess.run([packet_fixture, '--exact', 'compute::packet_fixture::packet_boundary',
                                  '--ignored', '--nocapture'],
                                 env={**env, 'HIRSEL_PACKET_FIXTURE_KIT': str(root / 'compute'),
                                      'HIRSEL_PACKET_FIXTURE_SOURCE': str(ROOT / 'tools/toolchain-dist/fixtures/compute-packet.hirsel')},
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        print(fixture.stdout.decode(), flush=True)
        fixture.check_returncode()
        assert b'1 passed' in fixture.stdout, fixture.stdout
        shutil.copyfile(os.environ['HIRSEL_RESERVATION_PACKAGE'], root / 'core-packages/reservation-1.hpkg')
        node = Path(os.environ['HIRSEL_NODE']).resolve()
        check_reservation(root / 'hirsel', scratch, env, node)
        with tarfile.open(os.environ['HIRSEL_TYPESCRIPT']) as archive:
            archive.extractall(scratch, filter='data')
        check_dx(root / 'hirsel', scratch, node, scratch / 'package/lib/tsc.js')
        parity(root / 'hirsel', scratch, env)
        check_machine_sdk(root / 'hirsel', scratch, env, node)
