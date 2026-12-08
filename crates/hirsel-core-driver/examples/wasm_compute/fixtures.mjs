export const fromHex = hex => Uint8Array.from(hex.match(/../g) ?? [], byte => parseInt(byte, 16));
export const toHex = bytes => Array.from(bytes, byte => byte.toString(16).padStart(2, '0')).join('');

const text = new TextEncoder();
function stringFrame(value) {
    const payload = text.encode(value);
    const frame = new Uint8Array(4 + payload.length);
    new DataView(frame.buffer).setUint32(0, payload.length, true);
    frame.set(payload, 4);
    return toHex(frame);
}

export const bitCases = [
    [0, '00000000', '0000000000000000'],
    [999999, '3f420f00', '000000003f420f00'],
    [1000000, '40420f00', '0100000000000000'],
    [0xffffffff, 'ffffffff', '0100000000000000'],
];

export const decimalCases = [
    ['18446744073709551615', '00000000ffffffffffffffff', {tag: 'Ok', value: 18446744073709551615n}],
    ['18446744073709551616', '0100000002000000', {tag: 'Error', value: {tag: 'OutOfRange'}}],
    ['', '0100000000000000', {tag: 'Error', value: {tag: 'Empty'}}],
    ['12x', '01000000010000000200000000000000', {tag: 'Error', value: {tag: 'Invalid', value: 2n}}],
];

const returned = value => ({tag: 'Returned', value});
const refused = (kind, offset) => ({tag: 'Refused', error: {kind, offset: String(offset)}});
const failed = (...causes) => ({tag: 'Failed', causes});
const compute = (entry, input, expected, limits) => ({entry: 'compute.' + entry, input, expected, limits});

export function readDocGolden(bytes) {
    const data = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    let at = 0;
    const frames = Array.from({length: 4}, () => {
        const length = data.getUint32(at, true);
        const end = at + 4 + length;
        if (!length || end > bytes.length) throw new Error('invalid native Doc golden');
        const frame = toHex(bytes.subarray(at, end));
        at = end;
        return frame;
    });
    if (at !== bytes.length) throw new Error('extra native Doc golden bytes');
    return frames;
}

function docCases([base, replace, lateTest, patched]) {
    const corrupt = (frame, keyOffset) => {
        const bytes = fromHex(frame);
        bytes[4 + keyOffset] = 0xff;
        return toHex(bytes);
    };
    const doc = (input, expected) => ({entry: 'docs.apply_patch', input, expected});
    const success = doc(base + replace, returned('00000000' + patched));
    // M5. `twin` restores the snapshot `original` gave, and both then take the same steps.
    const machine = (name, role, entry, input, expected) =>
        ({entry: 'docs.' + entry, machine: name, role, input, expected});
    const late = '01000000000000000100000000000000060000002f7469746c65';
    const steps = name => [
        machine(name, 'step', 'apply', replace, returned('00000000')),
        machine(name, 'step', 'apply', lateTest, returned(late)),
    ];
    return [
        machine('refused', 'open', 'restore', corrupt(base, 3), refused('Value', 0)),
        machine('original', 'open', 'restore', base, returned('')),
        machine('original', 'view', 'snapshot', '', returned(base)),
        machine('twin', 'open', 'restore', base, returned('')),
        ...steps('original'),
        ...steps('twin'),
        machine('original', 'view', 'snapshot', '', returned(patched)),
        {...machine('twin', 'view', 'snapshot', '', returned(patched)), same: 'original'},
        success,
        doc(corrupt(base, 3) + replace, refused('Value', 0)),
        success,
        doc(base + corrupt(replace, 5), refused('Value', base.length / 2)),
        success,
        doc(base + lateTest, returned('01000000000000000100000000000000060000002f7469746c65')),
        success,
    ];
}

export function fixtures(nativeDigest, docGolden) {
    const nested = '02000000c3a90100000001000000ff0000000000000080';
    const bytes = '00000100' + 'a5'.repeat(65536);
    return [
        compute('abi0_empty', '', returned('')),
        compute('abi0_empty', '00', refused('Trailing', 0)),
        compute('abi1_steps', '', failed({kind: 'OutOfTime', steps: '13'}), {steps: '13'}),
        compute('abi2_capacity', '', failed({kind: 'Capacity', requested: '32', available: '31'}), {bytes: '31'}),
        compute('abi3_cleanup', '', failed({kind: 'Bounds'}, {kind: 'Division'})),
        compute('abi4_memory', '', {tag: 'Stopped', reason: 'HostMemory'}, {bytes: '18446744073709551615'}),
        compute('abi5_codec', '', returned('')),
        compute('abi6_echo', 'ffffffffffffffff', returned('ffffffffffffffff')),
        compute('abi6_echo', '000000000000000000', refused('Trailing', 8)),
        compute('abi7_nested', nested, returned(nested)),
        compute('abi7_nested', '01000000ff', refused('Utf8', 4)),
        compute('abi7_nested', '000000000100000000000000', refused('Value', 8)),
        compute('abi7_nested', '0000000002000000', refused('Invalid', 4)),
        compute('abi8_bytes', bytes, returned(bytes)),
        compute('abi9_fingerprint', '', returned('20000000' + nativeDigest)),
        ...bitCases.map(([, input, output]) =>
            ({entry: 'rules.validate_bit', input, expected: returned(output)})),
        ...decimalCases.map(([value, output]) =>
            ({entry: 'numbers.parse_decimal', input: stringFrame(value), expected: returned(output)})),
        ...(docGolden ? docCases(docGolden) : []),
    ];
}

function limits(overrides) {
    return {bytes: BigInt(overrides?.bytes ?? 32 * 1024 * 1024), steps: BigInt(overrides?.steps ?? 20_000_000)};
}

function normalize(outcome) {
    if (outcome.tag === 'Returned') return returned(toHex(outcome.value));
    return JSON.parse(JSON.stringify(outcome, (_, value) => typeof value === 'bigint' ? String(value) : value));
}

function equal(actual, expected, label) {
    if (JSON.stringify(actual) !== JSON.stringify(expected)) {
        throw new Error(label + ' returned ' + JSON.stringify(actual) + ', expected ' + JSON.stringify(expected));
    }
}

export async function runFixtures(load, binary, cases, nativeDigest, independent) {
    const module = await WebAssembly.compile(binary);
    const [section] = WebAssembly.Module.customSections(module, 'hirsel.compute.v2');
    const {descriptor} = JSON.parse(new TextDecoder().decode(section));
    const selected = [...new Set(cases.map(test => test.entry))].sort();
    equal(descriptor.entries.map(entry => entry.path.join('.')).sort(), selected, 'qualified exports');
    const row = descriptor.entries.find(entry => entry.path.join('.') === 'compute.abi7_nested');
    equal(row.argumentsFingerprint.storage, nativeDigest, 'AbiRow argument fingerprint');
    equal(row.resultFingerprint.storage, nativeDigest, 'AbiRow result fingerprint');
    const reused = independent ? null : await load(binary);
    // The largest fixture result is the 64 KiB byte echo.
    const dest = new Uint8Array(65540);
    const results = [];
    // A machine outlives the binding call that opened it; the last result of each is kept for `same`.
    const machines = new Map(), last = new Map();
    for (const test of cases) {
        const binding = reused ?? await load(binary);
        const [namespace, name] = test.entry.split('.');
        const input = fromHex(test.input);
        let n;
        if (test.role === 'open') {
            // An open has no encoded form. A Doc argument is the payload of its frame.
            n = binding.open.modules[namespace].entries[name](input.subarray(4), limits(test.limits));
            if (n.tag === 'Returned') {
                machines.set(test.machine, n.value);
                n = 0;
            }
        } else if (test.machine) {
            n = machines.get(test.machine).rawInto[test.role].modules[namespace].entries[name](dest, input, limits(test.limits));
        } else {
            n = binding.rawInto.modules[namespace].entries[name](dest, input, limits(test.limits));
        }
        const outcome = normalize(typeof n === 'number' ? returned(dest.subarray(0, n)) : n);
        if (test.same) equal(outcome, last.get(test.same), test.entry + ' on the twin');
        if (test.machine) last.set(test.machine, outcome);
        if (namespace === 'docs') equal(toHex(input), test.input, 'Doc argument bytes after ' + outcome.tag);
        if (outcome.tag === 'Failed') {
            const semantic = outcome.causes.map(({site, ...cause}) => {
                if (!site) throw new Error(test.entry + ' returned a failure without a source site');
                return cause;
            });
            equal(failed(...semantic), test.expected, test.entry);
        } else {
            equal(outcome, test.expected, test.entry);
        }
        results.push(outcome);
    }
    return results;
}

// A view of a detached buffer is empty, and its buffer refuses to be copied.
function dead(view, label) {
    if (view.byteLength !== 0 || view.length !== 0 || view[0] !== undefined) throw new Error(label + ': the view still reads memory');
    try { view.buffer.slice(0); } catch (error) {
        if (error instanceof TypeError) return;
        throw error;
    }
    throw new Error(label + ': the view kept its buffer');
}

// The scoped borrow law: a byte view `use` keeps is dead once the call returns, whatever
// `use` did, and the binding's own views are rebuilt for the next call.
export async function scopedLaw(load, binary) {
    const binding = await load(binary);
    const {abi0_empty, abi1_steps, abi8_bytes} = binding.call.modules.compute.entries;
    const bound = limits();
    const payload = new Uint8Array(65536).fill(0xa5);
    const frame = fromHex('00000100' + 'a5'.repeat(65536));
    const dest = new Uint8Array(65540);
    // An encoded call before and after a scoped one copies the same span: a stale cached view would copy nothing.
    const copied = label => {
        dest.fill(0);
        const n = binding.rawInto.modules.compute.entries.abi8_bytes(dest, frame, bound);
        if (n !== frame.length || dest.some((b, i) => b !== frame[i])) throw new Error(label + ': the encoded call after a scoped call lost its result');
    };
    copied('warm-up');
    let kept;
    const used = abi8_bytes.scoped(payload, bound, outcome => {
        if (outcome.tag !== 'Returned') throw new Error('scoped echo returned ' + outcome.tag);
        kept = outcome.value;
        if (kept.byteLength !== payload.length || kept.buffer.byteLength === kept.byteLength) throw new Error('scoped bytes are not a view into the instance');
        if (kept.some(b => b !== 0xa5)) throw new Error('scoped echo bytes differ');
        return 'used';
    });
    equal(used, 'used', 'scoped echo');
    dead(kept, 'returned use');
    copied('returned use');

    const marker = new Error('use threw');
    try {
        abi8_bytes.scoped(payload, bound, outcome => { kept = outcome.value; throw marker; });
        throw new Error('a throwing use returned');
    } catch (error) { if (error !== marker) throw error; }
    dead(kept, 'throwing use');
    copied('throwing use');

    let promise;
    try {
        abi8_bytes.scoped(payload, bound, outcome => (promise = Promise.resolve(outcome.value)));
        throw new Error('a promise from use was accepted');
    } catch (error) { if (!(error instanceof TypeError)) throw error; }
    dead(await promise, 'promised use');

    try {
        abi8_bytes.scoped(payload, bound, () => abi0_empty(bound));
        throw new Error('a compute call inside use ran');
    } catch (error) { if (error.message !== 'reentrant compute call') throw error; }
    // An outcome that is not `Returned` reaches `use` too.
    equal(abi1_steps.scoped(limits({steps: 13}), outcome => outcome.tag), 'Failed', 'scoped OutOfTime');
    copied('after the cases');
    return 'revoked';
}
