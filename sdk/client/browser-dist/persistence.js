/**
 * @import {Caller, StreamId, Want} from './protocol/frame.js'
 */
import { equal } from './image.js';
/**
 * @typedef {{ readonly path: string; readonly body?: string }} HttpRequest
 */
/**
 * @typedef {{ p: bigint; readonly intent: bigint; readonly order: bigint; readonly want: Want; readonly args: Uint8Array; slot: number; readonly http?: HttpRequest; inflight: boolean; untouched: boolean; remintsLeft: 0 | 1 }} Pending
 */
/**
 * @typedef {{ readonly caller: Caller | null; next: bigint; pending?: Pending; retired: boolean; readonly id?: StreamId; minter: bigint | null; sent: boolean }} StreamRecord
 */
export const RECOVERY_VERSION = 6;
/**
 * @typedef {{ readonly version: typeof RECOVERY_VERSION; readonly installation: bigint; readonly generation: bigint; directory: string[]; streams: Record<string, StreamRecord> }} Installation
 */
/**
 * @typedef {{ release(): Promise<void>; lost: Promise<void> }} Lease
 */
/**
 * @typedef {Pick<Installation, 'installation' | 'generation'>} InstallationScope
 */
/**
 * @typedef {Readonly<Record<string, StreamRecord>>} StreamEdits
 */
/**
 * @typedef {{ readonly durability?: 'crash'; lock(name: string, wait: boolean): Promise<Lease | null>; read(): Promise<Installation | null>; write(state: Installation): Promise<void>; patch(scope: InstallationScope, streams: StreamEdits): Promise<boolean> }} Storage
 */
export const matchesScope = (/**
 * @param {InstallationScope} state
 * @param {InstallationScope} scope
 */
(state, scope) => state.installation === scope.installation && state.generation === scope.generation);
export const matchesRecords = (/**
 * @param {Installation} state
 * @param {StreamEdits} edits
 */
(state, edits) => Object.entries(edits).every(([name, record]) => Object.hasOwn(state.streams, name) && sameCaller(state.streams[name].caller, record.caller)));
export const fresh = (/**
 * @returns {Installation}
 */
(installation = randomGeneration()) => ({
    version: RECOVERY_VERSION, installation, generation: randomGeneration(), directory: [], streams: {},
}));
export const emptyStream = (/**
 * @param {Caller | null} [caller]
 * @returns {StreamRecord}
 */
(caller = null) => ({ caller, next: 0n, retired: false, minter: null, sent: false }));
export const maxU64 = 0xffffffffffffffffn;
export const hex = (/**
 * @param {bigint} value
 * @param {number} width
 */
(value, width) => value.toString(16).padStart(width, '0'));
export const streamHex = (/**
 * @param {StreamId} id
 */
(id) => hex(id.t, 16) + hex(id.n, 16));
export const streamLock = (/**
 * @param {Installation} state
 * @param {string} stream
 */
(state, stream) => `stream-${state.generation}-${stream}`);
export const u64 = (/**
 * @param {unknown} n
 * @returns {n is bigint}
 */
(n) => typeof n === 'bigint' && n >= 0n && n <= maxU64);
/**
 * @param {Caller} c
 * @returns {boolean}
 */
export function validCaller(c) {
    return !!c && Number.isInteger(c.issuer) && c.issuer >= 0 && c.issuer <= 255
        && c.subject instanceof Uint8Array && c.subject.length <= 64;
}
/**
 * @param {HttpRequest} request
 * @returns {boolean}
 */
export function validHttpRequest(request) {
    return !!request && typeof request.path === 'string'
        && /^\/\.hirsel\/op\/[a-z0-9][a-z0-9_.-]{0,63}(\?[^#\s]*)?$/.test(request.path)
        && (request.body === undefined || typeof request.body === 'string');
}
/**
 * @extends {Error}
 */
export class CorruptState extends Error {
}
/**
 * @returns {bigint}
 */
export function randomGeneration() {
    const bytes = crypto.getRandomValues(new Uint32Array(4));
    return bytes.reduce((n, b) => (n << 32n) | BigInt(b), 0n);
}
/**
 * @param {Installation} s
 * @returns {boolean}
 */
export function intact(s) {
    if (s.version !== RECOVERY_VERSION || typeof s.installation !== 'bigint' ||
        typeof s.generation !== 'bigint')
        return false;
    const { directory, streams } = s;
    for (const name of directory) {
        if (!Object.hasOwn(streams, name))
            return false;
        const { caller, next, pending } = streams[name];
        if (caller === null ? next !== 0n || !!pending : !validCaller(caller))
            return false;
    }
    return true;
}
/**
 * @param {Installation | StatePatch | StreamRecord} value
 * @returns {string}
 */
export function encodeState(value) {
    return JSON.stringify(value, (_, value) => typeof value === 'bigint' ? { $bigint: value.toString() }
        : value instanceof Uint8Array ? { $bytes: [...value] } : value);
}
// Parse JSON on the native fast path, then visit only the containers that can hold tagged values.
/**
 * @param {unknown} value
 * @returns {unknown}
 */
function reviveState(value) {
    if (value === null || typeof value !== 'object')
        return value;
    if (Array.isArray(value)) {
        for (let i = 0; i < value.length; i++) {
            if (value[i] !== null && typeof value[i] === 'object')
                value[i] = reviveState(value[i]);
        }
        return value;
    }
    const object = (/**
     * @type {Record<string, unknown>}
     */
    (value)), keys = Object.keys(object);
    if (keys.length === 1) {
        if (keys[0] === '$bigint') {
            const text = object.$bigint;
            if (typeof text !== 'string' || !/^(0|[1-9][0-9]*)$/.test(text))
                throw new CorruptState();
            return BigInt(text);
        }
        if (keys[0] === '$bytes') {
            const bytes = object.$bytes;
            if (!Array.isArray(bytes) || !bytes.every(byte))
                throw new CorruptState();
            return Uint8Array.from(bytes);
        }
    }
    for (const key of keys) {
        const child = object[key];
        if (child !== null && typeof child === 'object')
            object[key] = reviveState(child);
    }
    return object;
}
/**
 * @param {string} text
 * @returns {unknown}
 */
function parseRecoveryValue(text) {
    try {
        return reviveState(JSON.parse(text));
    }
    catch (error) {
        if (error instanceof CorruptState)
            throw error;
        throw new CorruptState('unreadable client state');
    }
}
/**
 * @param {string} text
 * @returns {Installation}
 */
export function decodeState(text) {
    const state = (/**
     * @type {Installation}
     */
    (parseRecoveryValue(text)));
    if (!state || state.version !== RECOVERY_VERSION || !token(state.generation) || !token(state.installation)
        || !validDirectory(state.directory) || !recordMap(state.streams))
        throw new CorruptState();
    // Missing directory members are retained for generation fencing in Client.open().
    const names = new Set(state.directory);
    for (const [name, record] of Object.entries(state.streams)) {
        if (!names.has(name) || !validRecord(record, name))
            throw new CorruptState();
    }
    return state;
}
/**
 * @param {string} text
 * @param {string} name
 * @returns {StreamRecord}
 */
export function decodeRecord(text, name) {
    const record = (/**
     * @type {StreamRecord}
     */
    (parseRecoveryValue(text)));
    if (!streamKey(name) || !validRecord(record, name))
        throw new CorruptState();
    return record;
}
/**
 * @typedef {{ directory?: string[]; streams: Record<string, StreamRecord | null> }} StatePatch
 */
/**
 * @template {object} T
 * @param {T} before
 * @param {T} after
 * @param {keyof T} [nested]
 * @returns {boolean}
 */
function sameFields(before, after, nested) {
    if (before === after)
        return true;
    const keys = (/**
     * @type {Array<keyof T>}
     */
    (Object.keys(before)));
    return keys.length === Object.keys(after).length
        && keys.every(key => Object.hasOwn(after, key) && (key === nested || before[key] === after[key]));
}
/**
 * @param {Installation} before
 * @param {Installation} after
 * @returns {string}
 */
export function encodePatch(before, after) {
    /**
     * @type {StatePatch}
     */
    const patch = { streams: {} };
    if (before.directory.length !== after.directory.length ||
        before.directory.some((name, index) => name !== after.directory[index]))
        patch.directory = after.directory;
    for (const name of Object.keys(before.streams)) {
        if (!Object.hasOwn(after.streams, name))
            patch.streams[name] = null;
    }
    for (const [name, record] of Object.entries(after.streams)) {
        const old = before.streams[name];
        if (!old || !sameFields(old, record, 'pending') ||
            (old.pending && record.pending ? !sameFields(old.pending, record.pending) : old.pending !== record.pending)) {
            patch.streams[name] = record;
        }
    }
    return encodeState(patch);
}
/**
 * @param {Installation} state
 * @param {string} text
 * @returns {void}
 */
export function applyPatch(state, text) {
    const patch = (/**
     * @type {StatePatch}
     */
    (parseRecoveryValue(text)));
    if (!patch || !recordMap(patch.streams))
        throw new CorruptState();
    if (patch.directory !== undefined) {
        if (!validDirectory(patch.directory))
            throw new CorruptState();
        state.directory = patch.directory;
    }
    const names = new Set(state.directory);
    for (const [name, record] of Object.entries(patch.streams)) {
        if (!streamKey(name))
            throw new CorruptState();
        if (record === null)
            delete state.streams[name];
        else {
            if (!names.has(name) || !validRecord(record, name))
                throw new CorruptState();
            state.streams[name] = record;
        }
    }
    if (patch.directory && Object.keys(state.streams).some(name => !names.has(name)))
        throw new CorruptState();
}
const recordMap = (/**
 * @param {unknown} value
 */
(value) => !!value && typeof value === 'object' && !Array.isArray(value));
const validDirectory = (/**
 * @param {unknown} value
 * @returns {value is string[]}
 */
(value) => Array.isArray(value) && value.every(streamKey) && new Set(value).size === value.length);
const byte = (/**
 * @param {unknown} n
 */
(n) => Number.isInteger(n) && ((/**
 * @type {number}
 */
(n))) >= 0 && ((/**
 * @type {number}
 */
(n))) <= 255);
const u32 = (/**
 * @param {unknown} n
 */
(n) => Number.isInteger(n) && ((/**
 * @type {number}
 */
(n))) >= 0 && ((/**
 * @type {number}
 */
(n))) <= 0xffffffff);
const token = (/**
 * @param {unknown} n
 */
(n) => typeof n === 'bigint' && n >= 0n && n < 1n << 128n);
const streamKey = (/**
 * @param {unknown} name
 */
(name) => typeof name === 'string' && /^(?:pending-)?[a-f0-9]{32}$/.test(name));
/**
 * @param {Want} w
 * @returns {boolean}
 */
function want(w) {
    return !!w && w.identity instanceof Uint8Array && u64(w.args_fp) && u64(w.result_fp)
        && (w.recovery?.tag === 'None' || (w.recovery?.tag === 'Some' &&
            (w.recovery.value?.tag === 'Recovered' || w.recovery.value?.tag === 'Unrecovered'
                || w.recovery.value?.tag === 'Participating')));
}
/**
 * @param {Pending} p
 * @param {StreamRecord} r
 * @returns {boolean}
 */
function pending(p, r) {
    return p.p === r.next && token(p.intent) && u64(p.order) && want(p.want)
        && p.args instanceof Uint8Array && u32(p.slot) && r.caller !== null
        && typeof p.inflight === 'boolean' && (!p.inflight || r.sent)
        && typeof p.untouched === 'boolean' && (p.remintsLeft === 0 || p.remintsLeft === 1)
        && (p.http === undefined || validHttpRequest(p.http));
}
/**
 * @param {StreamRecord} r
 * @param {string} name
 * @returns {boolean}
 */
function validRecord(r, name) {
    if (!r || (r.caller !== null && !validCaller(r.caller)) || !u64(r.next) ||
        typeof r.retired !== 'boolean' || typeof r.sent !== 'boolean' ||
        (r.minter !== null && !token(r.minter)))
        return false;
    if (r.id === undefined) {
        return name.startsWith('pending-') && r.next === 0n && !r.pending && !r.sent && r.minter === null;
    }
    if (!r.id || !u64(r.id.t) || !u64(r.id.n) || streamHex(r.id) !== name || r.caller === null ||
        (!r.sent && r.minter === null) || (r.pending && !pending(r.pending, r)))
        return false;
    return true;
}
export const decimalU64 = (/**
 * @param {string | null} value
 * @returns {bigint | undefined}
 */
(value) => {
    if (!value || !/^(0|[1-9][0-9]{0,19})$/.test(value))
        return undefined;
    const parsed = BigInt(value);
    return u64(parsed) ? parsed : undefined;
});
// Leases `stream` and moves `record` there in memory; the caller writes the installation once.
/**
 * @param {Storage} storage
 * @param {Installation} state
 * @param {string | undefined} previous
 * @param {string} stream
 * @param {StreamRecord} record
 * @param {boolean} keepOld
 * @returns {Promise<Lease>}
 */
export async function claimStream(storage, state, previous, stream, record, keepOld) {
    if (Object.hasOwn(state.streams, stream))
        throw new Error('stream id collision');
    const lease = await storage.lock(streamLock(state, stream), false);
    if (!lease)
        throw new Error('stream lease unavailable');
    if (keepOld || previous === undefined)
        state.directory.push(stream);
    else {
        state.directory[state.directory.indexOf(previous)] = stream;
        delete state.streams[previous];
    }
    state.streams[stream] = record;
    return lease;
}
/**
 * @param {Storage} storage
 * @param {Installation} state
 * @param {string} previous
 * @param {string} stream
 * @param {StreamRecord} record
 * @param {boolean} keepOld
 * @returns {Promise<Lease>}
 */
export async function replaceStream(storage, state, previous, stream, record, keepOld) {
    const lease = await claimStream(storage, state, previous, stream, record, keepOld);
    try {
        await storage.write(state);
    }
    catch (error) {
        await lease.release();
        throw error;
    }
    return lease;
}
/**
 * @param {Storage} storage
 * @param {Installation} state
 * @param {Caller | null} caller
 * @param {ReadonlyMap<string, unknown>} held
 * @returns {Promise<[string, Lease]>}
 */
export async function leaseIdleStream(storage, state, caller, held) {
    for (const name of state.directory) {
        const record = state.streams[name];
        if (held.has(name) || record.retired || record.pending || !sameCaller(record.caller, caller))
            continue;
        const lease = await storage.lock(streamLock(state, name), false);
        if (!lease)
            continue;
        recover(state, name, false, () => { });
        return [name, lease];
    }
    /**
     * @type {string}
     */
    let name;
    do {
        name = 'pending-' + hex(randomGeneration(), 32);
    } while (Object.hasOwn(state.streams, name));
    return [name, await claimStream(storage, state, undefined, name, emptyStream(caller), true)];
}
export const sameCaller = (/**
 * @param {Caller | null} a
 * @param {Caller | null} b
 */
(a, b) => a === b || (a !== null && b !== null && a.issuer === b.issuer && equal(a.subject, b.subject)));
// Leases the first free stream, and every other free stream of its Caller that still holds a
// call, so each recovered call resumes on its own lane; else a new empty stream. Empty when
// none can be leased.
/**
 * @param {Storage} storage
 * @param {Installation} state
 * @returns {Promise<Array<[string, Lease]>>}
 */
export async function leaseStreams(storage, state) {
    /**
     * @type {Array<[string, Lease]>}
     */
    const leased = [];
    try {
        /**
         * @type {Caller | null}
         */
        let caller = null;
        for (const n of state.directory) {
            const record = state.streams[n];
            if (record.retired || (leased.length > 0 && !(record.pending && sameCaller(record.caller, caller))))
                continue;
            const lease = await storage.lock(streamLock(state, n), false);
            if (!lease)
                continue;
            if (leased.length === 0)
                caller = record.caller;
            leased.push([n, lease]);
        }
        if (leased.length === 0) {
            /**
             * @type {string}
             */
            let stream;
            do {
                stream = 'pending-' + hex(randomGeneration(), 32);
            } while (Object.hasOwn(state.streams, stream));
            const lease = await storage.lock(streamLock(state, stream), false);
            if (!lease)
                return leased;
            leased.push([stream, lease]);
            state.directory.push(stream);
            state.streams[stream] = emptyStream();
            await storage.write(state);
        }
        return leased;
    }
    catch (error) {
        for (const [, lease] of leased)
            await lease.release();
        throw error;
    }
}
// Rewrites a stream this process has just leased. A granted body runs once per delivery and
// nothing is stored for it, so an attempt that may have been delivered is reported LocallyUnknown
// (`onLost`) and never re-sent; any other such attempt is resent
// under its key but is no longer untouched. A stream minted by another installation is imported.
/**
 * @param {Installation} state
 * @param {string} stream
 * @param {boolean} granted
 * @param {(intent: bigint) => void} onLost
 * @returns {boolean}
 */
export function recover(state, stream, granted, onLost) {
    const before = state.streams[stream], pending = before.pending;
    const imported = before.id !== undefined && before.minter !== state.installation;
    if (!pending?.inflight && !imported)
        return false;
    const record = { ...before };
    if (pending?.inflight && granted) {
        delete record.pending;
        onLost(pending.intent);
    }
    else if (pending)
        record.pending = { ...pending, inflight: false, untouched: false };
    if (imported) {
        record.minter = null;
        record.sent = true;
    }
    state.streams[stream] = record;
    return true;
}
