/**
 * @import {Clock, Socket} from './browser.js'
 */
/**
 * @import {CallOptions, Subscription, SubscriptionCodec} from './image.js'
 */
import { equal } from './image.js';
/**
 * @import {HttpOptions, HttpReply} from './delivery.js'
 */
/**
 * @import {DecodePayload} from './event.js'
 */
/**
 * @import {Storage} from './persistence.js'
 */
/**
 * @import {LiveRoom, RoomCodec, RoomHandlers, RoomPacing} from './room.js'
 */
/**
 * @import {Codec} from './protocol/codec.js'
 */
/**
 * @import {Frame, Want} from './protocol/frame.js'
 */
/**
 * @import {Outcome} from './outcome.js'
 */
/**
 * @import {Open} from './protocol/step.js'
 */
/**
 * @import {Phase} from './state.js'
 */
/**
 * @import {PendingCall, Publications, Publication} from './publication.js'
 */
/**
 * @typedef {Publications & { call<R>(want: Want, args: Uint8Array, decode: (bytes: Uint8Array) => R, options?: CallOptions): PendingCall<Outcome<R>>; subscribe<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    decode?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys>; room<S, M, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    handlers: RoomHandlers<S, M>, decode: SubscriptionCodec<V, Slots, Keys>, live: RoomCodec<S, M>): LiveRoom<S, M, V, Slots, Keys> }} Transport
 */
/**
 * @typedef {Transport & { subscribeEvent<P, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, topic: Uint8Array,
    payload: DecodePayload<P>, codec?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys> }} EventTransport
 */
/**
 * @typedef {'Connecting' | 'Ready' | 'Backoff' | 'ConnectDenied' | 'Incompatible' | 'Unbound' | 'CredentialNeeded' | 'Fenced' | 'StorageUnavailable' | 'SubjectTooLong' | 'Closed'} State
 */
/**
 * @typedef {{ digest: Uint8Array; target: string; n_place: bigint }} Identity
 */
/**
 * @typedef {'compute' | 'transact' | 'query' | 'granted' | 'room' | 'event'} EntryKind
 */
/**
 * @typedef {{ readonly enqueuedAt: number; readonly admittedAt?: number; readonly outcomeAt: number }} CallTiming
 */
// Each tuple gives the default and the largest exact value accepted by the host API.
const clientFields = (/**
 * @type {const}
 */
({
    // Milliseconds sent in the u32 wire deadline. A local timeout after possible execution reports LocallyUnknown.
    'client.call.deadline_ms': [30000, 4294967295],
    // Milliseconds between checks while an unsent Set waits for the socket.
    'host.sdk.room_check_ms': [16, 2147483647],
    // Unsent socket bytes. Set waits at equality and Send drops above the threshold.
    'host.sdk.pending_byte_threshold': [65536, Number.MAX_SAFE_INTEGER],
}));
/**
 * @typedef {Partial<Record<keyof typeof clientFields, number>>} ClientSettings
 */
/**
 * @typedef {RoomPacing & { readonly deadlineMs: number }} BoundSettings
 */
/**
 * @param {ClientSettings} [settings]
 * @returns {BoundSettings}
 */
export function resolveSettings(settings = {}) {
    for (const key of Object.keys(settings)) {
        if (!Object.hasOwn(clientFields, key))
            throw new RangeError(`SDK client settings: unknown setting ${key}`);
    }
    /**
     * @param {keyof typeof clientFields} key
     * @returns {number}
     */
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
/**
 * @typedef {{ settings?: ClientSettings; open?: Open; crashDurable?: boolean; url: string; storage: Storage; frame?: Codec<Frame>; wants: Want[]; kinds: readonly EntryKind[]; identity?: Identity; credential?: () => Promise<Uint8Array | undefined>; http?: HttpOptions; onHttpRecovered?: (reply: HttpReply) => void; socket?: (url: string, protocol: string) => Socket; clock?: Clock; onState?: (state: State, lastCloseCode?: number) => void; onDiagnostic?: (diagnostic: string) => void; onRecovered?: (outcome: Outcome<Uint8Array>) => void; onPublication?: (unit: Publication) => void; onCallTiming?: (timing: CallTiming) => void }} Options
 */
/**
 * @extends {Error}
 */
export class ClientError extends Error {
    code;
    /**
     * @param {string} code
     */
    constructor(code) {
        super(code);
        this.code = code;
        this.name = 'ClientError';
    }
}
/**
 * @extends {ClientError}
 */
export class SubjectTooLong extends ClientError {
    limit;
    actual;
    /**
     * @param {bigint} limit
     * @param {bigint} actual
     */
    constructor(limit, actual) {
        super('SubjectTooLong');
        this.limit = limit;
        this.actual = actual;
    }
}
/**
 * @extends {ClientError}
 */
export class WindowRefused extends ClientError {
    head;
    max;
    /**
     * @param {number} head
     * @param {number} max
     */
    constructor(head, max) {
        super('WindowRefused');
        this.head = head;
        this.max = max;
    }
}
/**
 * @param {Phase} phase
 * @param {string} code
 * @returns {ClientError}
 */
export function connectionError(phase, code) {
    return phase.tag === 'SubjectTooLong'
        ? new SubjectTooLong(phase.limit, phase.actual)
        : new ClientError(code);
}
/**
 * @param {Options} options
 * @param {Identity} actual
 * @returns {void}
 */
export function compareIdentity(options, actual) {
    const expected = options.identity;
    if (actual.digest.length === 0)
        options.onDiagnostic?.('identity unknown');
    else if (expected && expected.n_place !== actual.n_place)
        options.onDiagnostic?.(`launch identity mismatch: these bindings were generated with n_place ${expected.n_place} and the place serves ${actual.n_place}; regenerate with hirsel sdk ts --set place.n_place=${actual.n_place}`);
    else if (expected && (!equal(expected.digest, actual.digest) || expected.target !== actual.target))
        options.onDiagnostic?.('launch identity mismatch');
}
