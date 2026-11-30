import { equal } from './image.js';
// Each tuple gives the default and the largest exact value accepted by the host API.
const clientFields = {
    // Milliseconds sent in the u32 wire deadline. A local timeout after possible execution reports LocallyUnknown.
    'client.call.deadline_ms': [30000, 4294967295],
    // Milliseconds between checks while an unsent Set waits for the socket.
    'host.sdk.room_check_ms': [16, 2147483647],
    // Unsent socket bytes. Set waits at equality and Send drops above the threshold.
    'host.sdk.pending_byte_threshold': [65536, Number.MAX_SAFE_INTEGER],
};
export function resolveSettings(settings = {}) {
    for (const key of Object.keys(settings)) {
        if (!Object.hasOwn(clientFields, key))
            throw new RangeError(`SDK client settings: unknown setting ${key}`);
    }
    function resolve(key) {
        const [fallback, max] = clientFields[key];
        if (!Object.hasOwn(settings, key))
            return fallback;
        const value = settings[key];
        if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1 || value > max)
            throw new RangeError(`SDK client settings: ${key} must be an integer from 1 through ${max}`);
        return value;
    }
    return { deadlineMs: resolve('client.call.deadline_ms'), checkMs: resolve('host.sdk.room_check_ms'), threshold: resolve('host.sdk.pending_byte_threshold') };
}
export class ClientError extends Error {
    code;
    constructor(code) {
        super(code);
        this.code = code;
        this.name = 'ClientError';
    }
}
export class SubjectTooLong extends ClientError {
    limit;
    actual;
    constructor(limit, actual) {
        super('SubjectTooLong');
        this.limit = limit;
        this.actual = actual;
    }
}
export class WindowRefused extends ClientError {
    head;
    max;
    constructor(head, max) {
        super('WindowRefused');
        this.head = head;
        this.max = max;
    }
}
export function connectionError(phase, code) {
    return phase.tag === 'SubjectTooLong'
        ? new SubjectTooLong(phase.limit, phase.actual)
        : new ClientError(code);
}
export function compareIdentity(options, actual) {
    const expected = options.identity;
    if (actual.digest.length === 0)
        options.onDiagnostic?.('identity unknown');
    else if (expected && expected.n_place !== actual.n_place)
        options.onDiagnostic?.(`launch identity mismatch: these bindings were generated with n_place ${expected.n_place} and the place serves ${actual.n_place}; regenerate with hirsel sdk ts --set place.n_place=${actual.n_place}`);
    else if (expected && (!equal(expected.digest, actual.digest) || expected.target !== actual.target))
        options.onDiagnostic?.('launch identity mismatch');
}
