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

export function fixtures(nativeDigest) {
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
    const [section] = WebAssembly.Module.customSections(module, 'hirsel.compute.v1');
    const {descriptor} = JSON.parse(new TextDecoder().decode(section));
    const row = descriptor.entries.find(entry => entry.path.join('.') === 'compute.abi7_nested');
    equal(row.argumentsFingerprint.storage, nativeDigest, 'AbiRow argument fingerprint');
    equal(row.resultFingerprint.storage, nativeDigest, 'AbiRow result fingerprint');
    const reused = independent ? null : await load(binary);
    const results = [];
    for (const test of cases) {
        const binding = reused ?? await load(binary);
        const [namespace, name] = test.entry.split('.');
        const outcome = normalize(binding.raw[namespace][name](fromHex(test.input), limits(test.limits)));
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
