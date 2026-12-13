/**
 * @import {Caller, StreamId, Want} from './protocol/frame.js'
 */
import { equal } from './image.js';
import { StorageVersion } from './client-api.js';
/**
 * @import {Outcome} from './outcome.js'
 */
/**
 * @import {KeptDriver} from './kept.js'
 */
export const formContentType = 'application/x-www-form-urlencoded';
/**
 * @typedef {{ readonly path: string; readonly body?: string; readonly contentType?: typeof formContentType }} HttpRequest
 */
/**
 * @typedef {{ p: bigint; readonly intent: bigint; readonly order: bigint; readonly want: Want; readonly args: Uint8Array; slot: number; readonly http?: HttpRequest; inflight: boolean; untouched: boolean; remintsLeft: 0 | 1; readonly queue?: string }} Pending
 */
/**
 * @typedef {Exclude<Outcome<Uint8Array>, {tag: 'Abandoned' | 'InDoubt'}> | {tag: 'LocalRefusal'; value: string}} RetainedOutcome
 */
/**
 * @typedef {{ readonly unit: bigint; readonly index: number; readonly epoch: bigint; readonly stream: string; readonly version?: bigint; readonly outcome: Exclude<Outcome<Uint8Array>, {tag: 'Abandoned' | 'InDoubt'}> }} OwedDelivery
 */
/**
 * @typedef {{ readonly queue: bigint; readonly key: string; readonly order: bigint; readonly intent: bigint; readonly caller: Caller | null; readonly want: Want; readonly args: Uint8Array; readonly at: number; readonly deadlineMs?: number; readonly position?: bigint; readonly sent?: true; readonly delivery?: OwedDelivery; readonly retained?: {readonly outcome: RetainedOutcome; readonly deliveryVersion?: bigint} }} Stored
 */
/**
 * @typedef {{ token: bigint; epoch: bigint; genesis: boolean; history: {hi: bigint; lo: bigint}; branch: number; settled?: bigint; allocated?: bigint }} QueueHeader
 */
/**
 * @typedef {{ ordered?: QueueHeader; readonly caller: Caller | null; next: bigint; pending?: Pending; retired: boolean; readonly id?: StreamId; minter: bigint | null; sent: boolean }} StreamRecord
 */
export const RECOVERY_VERSION = 8;
/**
 * @typedef {{ readonly version: typeof RECOVERY_VERSION; readonly installation: bigint; readonly generation: bigint; caller: Caller | null; directory: string[]; streams: Record<string, StreamRecord>; queue: Record<string, Stored> }} Installation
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
 * @typedef {Readonly<Record<string, Stored | null>>} QueueEdits
 */
/**
 * @typedef {{ readonly caller: Caller | null; stream(name: string): Readonly<StreamRecord> | undefined; intent(key: string): Stored | undefined; nextDeliveryUnit(lastGroup: number): bigint }} InstallationRows
 */
/**
 * @typedef {{ readonly queue: bigint; readonly key: string; readonly order: bigint; readonly intent: bigint; caller: Caller | null; readonly want: Want; readonly args: Uint8Array; readonly at: number; readonly deadlineMs?: number; position?: bigint; sent?: true; delivery?: OwedDelivery; retained?: {readonly outcome: RetainedOutcome; readonly deliveryVersion?: bigint}; readonly epoch: number; live: boolean }} MemorySlot
 */
/**
 * @typedef {{ stream: string; slot: MemorySlot; position: bigint; once: boolean; allocate: boolean }} MemoryIssueEntry
 */
/**
 * @typedef {{ slot: MemorySlot; delivery: OwedDelivery; retained?: {readonly outcome: RetainedOutcome; readonly deliveryVersion?: bigint} }} MemorySettleEntry
 */
/**
 * @typedef {{ readonly caller: Caller | null; readonly epoch: number; matchesCaller(caller: Caller | null): boolean; stream(name: string): Readonly<StreamRecord> | undefined; nextDeliveryUnit(lastGroup: number): bigint; slot(queue: bigint, order: bigint, cached?: MemorySlot): MemorySlot | undefined; admit(records: readonly Stored[], slots: (MemorySlot | undefined)[], shareRequest: boolean, count?: number): void; admitOne(record: Stored, shareRequest: boolean): MemorySlot; commitIssue(entries: readonly MemoryIssueEntry[], count?: number): void; commitIssueOne(stream: string, slot: MemorySlot, position: bigint, once: boolean, allocate: boolean): void; commitSettle(entries: readonly MemorySettleEntry[], settledStreams: readonly string[], settledPositions: readonly bigint[],
    shareRequest: boolean, retiring?: string, entryCount?: number, settledCount?: number): void; commitSettleOne(slot: MemorySlot, delivery: OwedDelivery, retained: Stored['retained'] | undefined,
    stream: string, settled: bigint | undefined, shareRequest: boolean): void; commitReceipt(slots: readonly MemorySlot[], count?: number): void; commitReceiptOne(slot: MemorySlot): void }} MemoryLedger
 */
// The installation shell, directory, stream records and pending records are mutable working
// state between read and write. Nested caller, want, args, http and stream id are immutable once stored.
// Hold the installation lease across a read/modify/write sequence.
export const runMemoryInstallation = Symbol('runMemoryInstallation');
export const tryMemoryLock = Symbol('tryMemoryLock');
export const unlockMemoryLock = Symbol('unlockMemoryLock');
export const patchMemory = Symbol('patchMemory');
export const readInstallationRows = Symbol('readInstallationRows');
export const memoryLedger = Symbol('memoryLedger');
/**
 * @typedef {{ [patchMemory]?(scope: InstallationScope, streams: StreamEdits, queue: QueueEdits, shareRequest: boolean): boolean | undefined; [runMemoryInstallation]?<T>(work: () => T | Promise<T>): {value: T | Promise<T>} | undefined; [tryMemoryLock]?(): boolean; [unlockMemoryLock]?(): void; [readInstallationRows]?(scope: InstallationScope): InstallationRows | undefined | Promise<InstallationRows | undefined>; [memoryLedger]?(scope: InstallationScope): MemoryLedger | undefined; readonly version: number; readonly durability?: 'crash'; readonly kept?: KeptDriver; lock(name: string, wait: boolean): Promise<Lease | null>; read(): Promise<Installation | null>; write(state: Installation): Promise<void>; patch(scope: InstallationScope, streams: StreamEdits, queue: QueueEdits): Promise<boolean>; image(key: string): Promise<Uint8Array | null>; putImage(key: string, snapshot: Uint8Array, bytesMax: number): Promise<void>; clearImages(): Promise<void> }} Storage
 */
/**
 * @typedef {{ readonly slot: number; readonly key: Uint8Array; readonly value: Uint8Array }} SnapshotRow
 */
/**
 * @typedef {{ readonly value: Uint8Array; readonly rows: readonly SnapshotRow[] }} Snapshot
 */
// The key of a snapshot: the Caller, the entry's identity and fingerprints, and the SHA-256
// digest of the subscription's argument bytes.
/**
 * @param {Caller} caller
 * @param {Want} want
 * @param {Uint8Array} args
 * @returns {Promise<string>}
 */
export async function imageKey(caller, want, args) {
    const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', args.slice()));
    return [caller.issuer, bytesHex(caller.subject), bytesHex(want.identity), hex(want.args_fp, 16), hex(want.result_fp, 16),
        bytesHex(digest)].join('.');
}
const bytesHex = (/**
 * @param {Uint8Array} bytes
 */
(bytes) => Array.from(bytes, n => n.toString(16).padStart(2, '0')).join(''));
const snapshotMagic = 0x48534931; // HSI1
// The record holds its own key, so a record read under another key is refused. Its length is
// what the bound counts.
/**
 * @param {string} key
 * @param {Snapshot} arg1
 * @returns {Uint8Array}
 */
export function encodeSnapshot(key, { value, rows }) {
    const name = new TextEncoder().encode(key);
    let length = 16 + name.length + value.length;
    for (const row of rows)
        length += 12 + row.key.length + row.value.length;
    const bytes = new Uint8Array(length), view = new DataView(bytes.buffer);
    let at = 0;
    const u32 = (/**
     * @param {number} n
     */
    (n) => { view.setUint32(at, n); at += 4; });
    const put = (/**
     * @param {Uint8Array} part
     */
    (part) => { u32(part.length); bytes.set(part, at); at += part.length; });
    u32(snapshotMagic);
    put(name);
    put(value);
    u32(rows.length);
    for (const row of rows) {
        u32(row.slot);
        put(row.key);
        put(row.value);
    }
    return bytes;
}
/**
 * @param {Uint8Array} bytes
 * @param {string} key
 * @returns {Snapshot | null}
 */
export function decodeSnapshot(bytes, key) {
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    let at = 0;
    const u32 = () => { if (at + 4 > bytes.length)
        throw new CorruptState(); const n = view.getUint32(at); at += 4; return n; };
    const take = () => {
        const n = u32();
        if (at + n > bytes.length)
            throw new CorruptState();
        return bytes.slice(at, at += n);
    };
    try {
        if (u32() !== snapshotMagic || new TextDecoder().decode(take()) !== key)
            return null;
        const value = take();
        /**
         * @type {SnapshotRow[]}
         */
        const rows = [];
        for (let count = u32(); count > 0; count--)
            rows.push({ slot: u32(), key: take(), value: take() });
        return at === bytes.length ? { value, rows } : null;
    }
    catch (error) {
        if (error instanceof CorruptState)
            return null;
        throw error;
    }
}
/**
 * @typedef {{ seq: number; entries: Record<string, [bytes: number, seq: number]> }} ImageIndex
 */
// Plans one snapshot write under the bound: returns whether to store it and the keys to delete.
/**
 * @param {ImageIndex} index
 * @param {string} key
 * @param {number} bytes
 * @param {number} bytesMax
 * @returns {{store: boolean; evict: string[]}}
 */
export function admitImage(index, key, bytes, bytesMax) {
    delete index.entries[key];
    if (bytes > bytesMax)
        return { store: false, evict: [key] };
    let total = bytes;
    for (const [size] of Object.values(index.entries))
        total += size;
    /**
     * @type {string[]}
     */
    const evict = [];
    for (const [name, [size]] of Object.entries(index.entries).sort((a, b) => a[1][1] - b[1][1])) {
        if (total <= bytesMax)
            break;
        total -= size;
        delete index.entries[name];
        evict.push(name);
    }
    index.entries[key] = [bytes, ++index.seq];
    return { store: true, evict };
}
export const matchesScope = (/**
 * @param {InstallationScope} state
 * @param {InstallationScope} scope
 */
(state, scope) => state.installation === scope.installation && state.generation === scope.generation);
/**
 * @param {Installation} state
 * @param {StreamEdits} edits
 * @returns {boolean}
 */
export function matchesRecords(state, edits) {
    for (const name in edits) {
        if (Object.hasOwn(edits, name) && (!Object.hasOwn(state.streams, name) ||
            !sameCaller(state.streams[name].caller, edits[name].caller)))
            return false;
    }
    return true;
}
export const fresh = (/**
 * @returns {Installation}
 */
(installation = randomGeneration()) => ({
    version: RECOVERY_VERSION, installation, generation: randomGeneration(), caller: null, directory: [], streams: {}, queue: {},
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
export const queueLock = (/**
 * @param {InstallationScope} state
 * @param {bigint} queue
 */
(state, queue) => `queue-${state.generation}-${hex(queue, 32)}`);
export const queueKey = (/**
 * @param {bigint} queue
 * @param {bigint} order
 */
(queue, order) => `${hex(queue, 32)}-${hex(order, 16)}`);
/**
 * @param {Record<string, Stored>} queue
 * @param {QueueEdits} edits
 * @returns {void}
 */
export function applyQueue(queue, edits) {
    for (const [key, record] of Object.entries(edits)) {
        if (record === null)
            delete queue[key];
        else
            queue[key] = record;
    }
}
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
        && (request.body === undefined || typeof request.body === 'string')
        && (request.contentType === undefined
            || (request.contentType === formContentType && request.body !== undefined));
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
 * @param {{version?: number} | null} value
 * @returns {void}
 */
function checkVersion(value) {
    if (typeof value?.version === 'number' && value.version !== RECOVERY_VERSION)
        throw new StorageVersion(value.version, RECOVERY_VERSION);
}
/**
 * @param {Installation} s
 * @returns {boolean}
 */
export function intact(s) {
    checkVersion(s);
    if (s.version !== RECOVERY_VERSION || typeof s.installation !== 'bigint' ||
        typeof s.generation !== 'bigint' || !recordMap(s.queue) || !validBound(s.caller))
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
 * @param {Installation['queue']} queue
 * @returns {bigint}
 */
export function nextDeliveryUnit(queue) {
    let next = 0n;
    for (const row of Object.values(queue))
        if (row.delivery && row.delivery.unit >= next)
            next = row.delivery.unit + 1n;
    return next;
}
/**
 * @param {Installation} state
 * @returns {InstallationRows}
 */
export function installationRows(state, next = (/**
 * @param {number} _lastGroup
 */
(_lastGroup) => nextDeliveryUnit(state.queue))) {
    return { caller: state.caller, stream: name => state.streams[name], intent: key => state.queue[key], nextDeliveryUnit: next };
}
/**
 * @param {object} value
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
export function parseRecoveryValue(text, installation = false) {
    try {
        const value = JSON.parse(text);
        if (installation)
            checkVersion(value);
        return reviveState(value);
    }
    catch (error) {
        if (error instanceof CorruptState || error instanceof StorageVersion)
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
    (parseRecoveryValue(text, true)));
    if (!state || state.version !== RECOVERY_VERSION || !token(state.generation) || !token(state.installation)
        || !validDirectory(state.directory) || !recordMap(state.streams) || !validBound(state.caller)
        || !recordMap(state.queue))
        throw new CorruptState();
    // Missing directory members are retained for generation fencing in Client.open().
    const names = new Set(state.directory);
    for (const [name, record] of Object.entries(state.streams)) {
        if (!names.has(name) || !validRecord(record, name))
            throw new CorruptState();
    }
    for (const [key, record] of Object.entries(state.queue))
        if (!validStored(record, key))
            throw new CorruptState();
    return state;
}
/**
 * @param {string} text
 * @param {string} key
 * @returns {Stored}
 */
export function decodeStored(text, key) {
    const record = (/**
     * @type {Stored}
     */
    (parseRecoveryValue(text)));
    if (!validStored(record, key))
        throw new CorruptState();
    return record;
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
 * @typedef {{ directory?: string[]; bound?: {caller: Caller | null}; streams: Record<string, StreamRecord | null>; queue?: Record<string, Stored | null> }} StatePatch
 */
export const encodeEdits = (/**
 * @param {StreamEdits} streams
 * @param {QueueEdits} queue
 * @returns {string}
 */
(streams, queue) => encodeState({ streams, queue }));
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
    if (!sameCaller(before.caller, after.caller))
        patch.bound = { caller: after.caller };
    /**
     * @type {Record<string, Stored | null>}
     */
    const queue = {};
    for (const key of Object.keys(before.queue))
        if (!Object.hasOwn(after.queue, key))
            queue[key] = null;
    // A stored intent is replaced whole, so identity decides whether it changed.
    for (const [key, record] of Object.entries(after.queue))
        if (before.queue[key] !== record)
            queue[key] = record;
    if (Object.keys(queue).length > 0)
        patch.queue = queue;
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
    if (patch.bound !== undefined) {
        if (!patch.bound || !validBound(patch.bound.caller))
            throw new CorruptState();
        state.caller = patch.bound.caller;
    }
    if (patch.queue !== undefined) {
        if (!recordMap(patch.queue))
            throw new CorruptState();
        for (const [key, record] of Object.entries(patch.queue)) {
            if (record === null)
                delete state.queue[key];
            else if (!validStored(record, key))
                throw new CorruptState();
            else
                state.queue[key] = record;
        }
    }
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
const validBound = (/**
 * @param {Caller | null} caller
 */
(caller) => caller === null || validCaller(caller));
const localRefusal = /^[A-Za-z]{1,32}$/;
/**
 * @param {Stored} r
 * @param {string} key
 * @returns {boolean}
 */
function validStored(r, key) {
    if (!r || !token(r.queue) || !u64(r.order) || key !== queueKey(r.queue, r.order) || !token(r.intent)
        || typeof r.key !== 'string' || !validBound(r.caller) || !want(r.want) || !(r.args instanceof Uint8Array)
        || !Number.isSafeInteger(r.at) || r.at < 0 || (r.deadlineMs !== undefined && !u32(r.deadlineMs))
        || (r.position !== undefined && !u64(r.position)) || (r.sent !== undefined && r.sent !== true))
        return false;
    if (r.delivery !== undefined) {
        const d = r.delivery;
        if (!d || !u64(d.unit) || !u32(d.index) || !u64(d.epoch) || !streamKey(d.stream)
            || (d.version !== undefined && !u64(d.version)) || !validOutcome(d.outcome))
            return false;
    }
    if (r.retained === undefined)
        return true;
    const { outcome, deliveryVersion } = r.retained;
    if (!outcome || (deliveryVersion !== undefined && !u64(deliveryVersion)))
        return false;
    return validOutcome(outcome);
}
/**
 * @param {RetainedOutcome} outcome
 * @returns {boolean}
 */
function validOutcome(outcome) {
    switch (outcome?.tag) {
        case 'Returned': return outcome.value instanceof Uint8Array;
        case 'LocalRefusal': return typeof outcome.value === 'string' && localRefusal.test(outcome.value);
        case 'Failed':
        case 'Refused': return !!outcome.value && typeof outcome.value.tag === 'string';
        case 'LocallyUnknown': return true;
        default: return false;
    }
}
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
        && (p.http === undefined || validHttpRequest(p.http))
        && (p.queue === undefined || (typeof p.queue === 'string' && /^[a-f0-9]{32}-[a-f0-9]{16}$/.test(p.queue)));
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
    if (r.ordered) {
        const h = r.ordered;
        if (!r.id || r.pending || !token(h.token) || !u64(h.epoch) || typeof h.genesis !== 'boolean'
            || !h.history || !u64(h.history.hi) || !u64(h.history.lo) || !u32(h.branch)
            || (h.allocated !== undefined && !u64(h.allocated))
            || (h.settled !== undefined && (!u64(h.settled) || h.allocated === undefined || h.settled > h.allocated)))
            return false;
    }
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
 * @param {{has(name: string): boolean}} held
 * @returns {Promise<[string, Lease]>}
 */
export async function leaseIdleStream(storage, state, caller, held) {
    for (const name of state.directory) {
        const record = state.streams[name];
        if (record.ordered || held.has(name) || record.retired || record.pending || !sameCaller(record.caller, caller))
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
// Leases the first free stream of the last bound Caller, and every other free stream of that
// Caller that still holds a call, so each recovered call resumes on its own lane; else a new
// empty stream. Empty when none can be leased.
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
        for (const n of state.directory) {
            const record = state.streams[n];
            const own = record.caller === null || sameCaller(record.caller, state.caller);
            if (record.ordered || record.retired || !own || (leased.length > 0 && !record.pending))
                continue;
            const lease = await storage.lock(streamLock(state, n), false);
            if (!lease)
                continue;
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
            state.streams[stream] = emptyStream(state.caller);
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
