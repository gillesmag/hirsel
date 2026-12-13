import type {Caller, StreamId, Want} from './protocol/frame.js';
export type {Caller, StreamId} from './protocol/frame.js';
import {equal} from './image.js';
import {StorageVersion} from './client-api.js';
import type {Outcome} from './outcome.js';
import type {KeptDriver} from './kept.js';

export const formContentType = 'application/x-www-form-urlencoded';
export interface HttpRequest {
  readonly path: string;
  readonly body?: string;
  readonly contentType?: typeof formContentType;
}
export interface Pending {
  p: bigint; readonly intent: bigint; readonly order: bigint; readonly want: Want; readonly args: Uint8Array; slot: number; readonly http?: HttpRequest;
  inflight: boolean; untouched: boolean; remintsLeft: 0 | 1;
  // The key of the stored intent this position is bound to (CLIENT-SPEC §6 "Position").
  readonly queue?: string;
}
// The outcome a failed stored intent is retained with until the host acknowledges it.
export type RetainedOutcome = Exclude<Outcome<Uint8Array>, {tag: 'Abandoned' | 'InDoubt'}> | {tag: 'LocalRefusal'; value: string};
// One stored intent (CLIENT-SPEC §6 "Stored intents"). A record is replaced whole and never edited in place.
export interface OwedDelivery {
  readonly unit: bigint; readonly index: number; readonly epoch: bigint; readonly stream: string;
  readonly version?: bigint; readonly outcome: Exclude<Outcome<Uint8Array>, {tag: 'Abandoned' | 'InDoubt'}>;
}
export interface Stored {
  readonly queue: bigint; readonly key: string; readonly order: bigint; readonly intent: bigint;
  readonly caller: Caller | null; readonly want: Want; readonly args: Uint8Array;
  // Submission time on the clock driver, and the host's deadline measured from it.
  readonly at: number; readonly deadlineMs?: number;
  // The single send of an `unrecovered` entry has left. A reply lost after it is LocallyUnknown.
  readonly position?: bigint;
  readonly sent?: true;
  readonly delivery?: OwedDelivery;
  readonly retained?: {readonly outcome: RetainedOutcome; readonly deliveryVersion?: bigint};
}
// Authority and high-water marks of a Store-owned FIFO. Missing positions mean the empty prefix.
export interface QueueHeader {
  token: bigint; epoch: bigint; genesis: boolean; history: {hi: bigint; lo: bigint}; branch: number;
  settled?: bigint; allocated?: bigint;
}
export interface StreamRecord {
  ordered?: QueueHeader;
  readonly caller: Caller | null; next: bigint; pending?: Pending; retired: boolean;
  readonly id?: StreamId; minter: bigint | null; sent: boolean;
}
export const RECOVERY_VERSION = 8;
export interface Installation {
  readonly version: typeof RECOVERY_VERSION; readonly installation: bigint; readonly generation: bigint;
  // The last bound Caller, the stream records, and the stored intents keyed by queue and order.
  caller: Caller | null; directory: string[]; streams: Record<string, StreamRecord>; queue: Record<string, Stored>;
}
export interface Lease { release(): Promise<void>; lost: Promise<void> }
export type InstallationScope = Pick<Installation, 'installation' | 'generation'>;
export type StreamEdits = Readonly<Record<string, StreamRecord>>;
// A stored intent to write, or null to delete it.
export type QueueEdits = Readonly<Record<string, Stored | null>>;
// Borrowed only under the installation lease. Ordered dispatch reads these
// rows and commits changes through patch; it never exposes or modifies them.
export interface InstallationRows {
  readonly caller: Caller | null;
  stream(name: string): Readonly<StreamRecord> | undefined;
  intent(key: string): Stored | undefined;
  nextDeliveryUnit(lastGroup: number): bigint;
}
export interface MemorySlot {
  readonly queue: bigint;
  readonly key: string;
  readonly order: bigint;
  readonly intent: bigint;
  caller: Caller | null;
  readonly want: Want;
  readonly args: Uint8Array;
  readonly at: number;
  readonly deadlineMs?: number;
  position?: bigint;
  sent?: true;
  delivery?: OwedDelivery;
  retained?: {readonly outcome: RetainedOutcome; readonly deliveryVersion?: bigint};
  readonly epoch: number;
  live: boolean;
}
export interface MemoryIssueEntry {
  stream: string;
  slot: MemorySlot;
  position: bigint;
  once: boolean;
  allocate: boolean;
}
export interface MemorySettleEntry {
  slot: MemorySlot;
  delivery: OwedDelivery;
  retained?: {readonly outcome: RetainedOutcome; readonly deliveryVersion?: bigint};
}
// Direct in-memory ledger behind un-overridden MemoryStorage hooks.
// Accessed only under the installation lease.
export interface MemoryLedger {
  readonly caller: Caller | null;
  readonly epoch: number;
  matchesCaller(caller: Caller | null): boolean;
  stream(name: string): Readonly<StreamRecord> | undefined;
  nextDeliveryUnit(lastGroup: number): bigint;
  slot(queue: bigint, order: bigint, cached?: MemorySlot): MemorySlot | undefined;
  admit(records: readonly Stored[], slots: (MemorySlot | undefined)[], shareRequest: boolean, count?: number): void;
  admitOne(record: Stored, shareRequest: boolean): MemorySlot;
  commitIssue(entries: readonly MemoryIssueEntry[], count?: number): void;
  commitIssueOne(stream: string, slot: MemorySlot, position: bigint, once: boolean, allocate: boolean): void;
  commitSettle(entries: readonly MemorySettleEntry[], settledStreams: readonly string[], settledPositions: readonly bigint[],
    shareRequest: boolean, retiring?: string, entryCount?: number, settledCount?: number): void;
  commitSettleOne(slot: MemorySlot, delivery: OwedDelivery, retained: Stored['retained'] | undefined,
    stream: string, settled: bigint | undefined, shareRequest: boolean): void;
  commitReceipt(slots: readonly MemorySlot[], count?: number): void;
  commitReceiptOne(slot: MemorySlot): void;
}
// The installation shell, directory, stream records and pending records are mutable working
// state between read and write. Nested caller, want, args, http and stream id are immutable once stored.
// Hold the installation lease across a read/modify/write sequence.
export const runMemoryInstallation = Symbol('runMemoryInstallation');
export const tryMemoryLock = Symbol('tryMemoryLock');
export const unlockMemoryLock = Symbol('unlockMemoryLock');
export const patchMemory = Symbol('patchMemory');
export const readInstallationRows = Symbol('readInstallationRows');
export const memoryLedger = Symbol('memoryLedger');
export interface Storage {
  [patchMemory]?(scope: InstallationScope, streams: StreamEdits, queue: QueueEdits, shareRequest: boolean): boolean | undefined;
  [runMemoryInstallation]?<T>(work: () => T | Promise<T>): {value: T | Promise<T>} | undefined;
  [tryMemoryLock]?(): boolean;
  [unlockMemoryLock]?(): void;
  [readInstallationRows]?(scope: InstallationScope): InstallationRows | undefined | Promise<InstallationRows | undefined>;
  [memoryLedger]?(scope: InstallationScope): MemoryLedger | undefined;
  // The recovery format this driver stores: the installation state, the stored intents and the
  // image snapshots of that version. A client refuses a driver of any other version at open.
  readonly version: number;
  readonly durability?: 'crash';
  // Kept images and the host code cache. Absent on a host that cannot reopen a release offline.
  readonly kept?: KeptDriver;
  lock(name: string, wait: boolean): Promise<Lease | null>;
  read(): Promise<Installation | null>;
  write(state: Installation): Promise<void>;
  // Atomically replace existing lease records and write or delete stored intents, or return
  // false if the scope or the ownership of a stream changed.
  patch(scope: InstallationScope, streams: StreamEdits, queue: QueueEdits): Promise<boolean>;
  // The encoded snapshot stored under `key` (`encodeSnapshot`), or null.
  image(key: string): Promise<Uint8Array | null>;
  // Stores a snapshot in place of any under its key. The snapshots together hold at most `bytesMax`
  // bytes: the least recently stored go first, and one larger than the bound is not stored and
  // leaves no older copy under its key (CLIENT-SPEC §6 "Image snapshot").
  putImage(key: string, snapshot: Uint8Array, bytesMax: number): Promise<void>;
  // Deletes every snapshot of the installation.
  clearImages(): Promise<void>;
}

// One stored image: a query handle's value bytes and slot rows as received.
export interface SnapshotRow { readonly slot: number; readonly key: Uint8Array; readonly value: Uint8Array }
export interface Snapshot { readonly value: Uint8Array; readonly rows: readonly SnapshotRow[] }
// The key of a snapshot: the Caller, the entry's identity and fingerprints, and the SHA-256
// digest of the subscription's argument bytes.
export async function imageKey(caller: Caller, want: Want, args: Uint8Array): Promise<string> {
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', args.slice()));
  return [caller.issuer, bytesHex(caller.subject), bytesHex(want.identity), hex(want.args_fp, 16), hex(want.result_fp, 16),
    bytesHex(digest)].join('.');
}
const bytesHex = (bytes: Uint8Array) => Array.from(bytes, n => n.toString(16).padStart(2, '0')).join('');
const snapshotMagic = 0x48534931; // HSI1
// The record holds its own key, so a record read under another key is refused. Its length is
// what the bound counts.
export function encodeSnapshot(key: string, {value, rows}: Snapshot): Uint8Array {
  const name = new TextEncoder().encode(key);
  let length = 16 + name.length + value.length;
  for (const row of rows) length += 12 + row.key.length + row.value.length;
  const bytes = new Uint8Array(length), view = new DataView(bytes.buffer);
  let at = 0;
  const u32 = (n: number) => { view.setUint32(at, n); at += 4; };
  const put = (part: Uint8Array) => { u32(part.length); bytes.set(part, at); at += part.length; };
  u32(snapshotMagic); put(name); put(value); u32(rows.length);
  for (const row of rows) { u32(row.slot); put(row.key); put(row.value); }
  return bytes;
}
export function decodeSnapshot(bytes: Uint8Array, key: string): Snapshot | null {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let at = 0;
  const u32 = () => { if (at + 4 > bytes.length) throw new CorruptState(); const n = view.getUint32(at); at += 4; return n; };
  const take = () => {
    const n = u32();
    if (at + n > bytes.length) throw new CorruptState();
    return bytes.slice(at, at += n);
  };
  try {
    if (u32() !== snapshotMagic || new TextDecoder().decode(take()) !== key) return null;
    const value = take(), rows: SnapshotRow[] = [];
    for (let count = u32(); count > 0; count--) rows.push({slot: u32(), key: take(), value: take()});
    return at === bytes.length ? {value, rows} : null;
  } catch (error) { if (error instanceof CorruptState) return null; throw error; }
}
// Sizes and store order of the snapshots a driver holds, oldest first by `seq`.
export interface ImageIndex { seq: number; entries: Record<string, [bytes: number, seq: number]> }
// Plans one snapshot write under the bound: returns whether to store it and the keys to delete.
export function admitImage(index: ImageIndex, key: string, bytes: number, bytesMax: number): {store: boolean; evict: string[]} {
  delete index.entries[key];
  if (bytes > bytesMax) return {store: false, evict: [key]};
  let total = bytes;
  for (const [size] of Object.values(index.entries)) total += size;
  const evict: string[] = [];
  for (const [name, [size]] of Object.entries(index.entries).sort((a, b) => a[1][1] - b[1][1])) {
    if (total <= bytesMax) break;
    total -= size;
    delete index.entries[name];
    evict.push(name);
  }
  index.entries[key] = [bytes, ++index.seq];
  return {store: true, evict};
}

export const matchesScope = (state: InstallationScope, scope: InstallationScope) =>
  state.installation === scope.installation && state.generation === scope.generation;

export function matchesRecords(state: Installation, edits: StreamEdits): boolean {
  for (const name in edits) {
    if (Object.hasOwn(edits, name) && (!Object.hasOwn(state.streams, name) ||
        !sameCaller(state.streams[name].caller, edits[name].caller))) return false;
  }
  return true;
}

export const fresh = (installation = randomGeneration()): Installation => ({
  version: RECOVERY_VERSION, installation, generation: randomGeneration(), caller: null, directory: [], streams: {}, queue: {},
});
export const emptyStream = (caller: Caller | null = null): StreamRecord => ({caller, next: 0n, retired: false, minter: null, sent: false});
export const maxU64 = 0xffffffffffffffffn;
export const hex = (value: bigint, width: number) => value.toString(16).padStart(width, '0');
export const streamHex = (id: StreamId) => hex(id.t, 16) + hex(id.n, 16);
export const streamLock = (state: Installation, stream: string) => `stream-${state.generation}-${stream}`;
export const queueLock = (state: InstallationScope, queue: bigint) => `queue-${state.generation}-${hex(queue, 32)}`;
export const queueKey = (queue: bigint, order: bigint) => `${hex(queue, 32)}-${hex(order, 16)}`;
export function applyQueue(queue: Record<string, Stored>, edits: QueueEdits): void {
  for (const [key, record] of Object.entries(edits)) {
    if (record === null) delete queue[key]; else queue[key] = record;
  }
}
export const u64 = (n: unknown): n is bigint => typeof n === 'bigint' && n >= 0n && n <= maxU64;

export function validCaller(c: Caller): boolean {
  return !!c && Number.isInteger(c.issuer) && c.issuer >= 0 && c.issuer <= 255
    && c.subject instanceof Uint8Array && c.subject.length <= 64;
}
export function validHttpRequest(request: HttpRequest): boolean {
  return !!request && typeof request.path === 'string'
    && /^\/\.hirsel\/op\/[a-z0-9][a-z0-9_.-]{0,63}(\?[^#\s]*)?$/.test(request.path)
    && (request.body === undefined || typeof request.body === 'string')
    && (request.contentType === undefined
      || (request.contentType === formContentType && request.body !== undefined));
}

export class CorruptState extends Error {}
export function randomGeneration(): bigint {
  const bytes = crypto.getRandomValues(new Uint32Array(4));
  return bytes.reduce((n, b) => (n << 32n) | BigInt(b), 0n);
}
function checkVersion(value: {version?: number} | null): void {
  if (typeof value?.version === 'number' && value.version !== RECOVERY_VERSION)
    throw new StorageVersion(value.version, RECOVERY_VERSION);
}

export function intact(s: Installation): boolean {
  checkVersion(s);
  if (s.version !== RECOVERY_VERSION || typeof s.installation !== 'bigint' ||
      typeof s.generation !== 'bigint' || !recordMap(s.queue) || !validBound(s.caller)) return false;
  const {directory, streams} = s;
  for (const name of directory) {
    if (!Object.hasOwn(streams, name)) return false;
    const {caller, next, pending} = streams[name];
    if (caller === null ? next !== 0n || !!pending : !validCaller(caller)) return false;
  }
  return true;
}

export function nextDeliveryUnit(queue: Installation['queue']): bigint {
  let next = 0n;
  for (const row of Object.values(queue)) if (row.delivery && row.delivery.unit >= next) next = row.delivery.unit + 1n;
  return next;
}

export function installationRows(state: Installation, next = (_lastGroup: number) => nextDeliveryUnit(state.queue)): InstallationRows {
  return {caller: state.caller, stream: name => state.streams[name], intent: key => state.queue[key], nextDeliveryUnit: next};
}

export function encodeState(value: object): string {
  return JSON.stringify(value, (_, value) => typeof value === 'bigint' ? {$bigint: value.toString()}
    : value instanceof Uint8Array ? {$bytes: [...value]} : value);
}
// Parse JSON on the native fast path, then visit only the containers that can hold tagged values.
function reviveState(value: unknown): unknown {
  if (value === null || typeof value !== 'object') return value;
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) {
      if (value[i] !== null && typeof value[i] === 'object') value[i] = reviveState(value[i]);
    }
    return value;
  }
  const object = value as Record<string, unknown>, keys = Object.keys(object);
  if (keys.length === 1) {
    if (keys[0] === '$bigint') {
      const text = object.$bigint;
      if (typeof text !== 'string' || !/^(0|[1-9][0-9]*)$/.test(text)) throw new CorruptState();
      return BigInt(text);
    }
    if (keys[0] === '$bytes') {
      const bytes = object.$bytes;
      if (!Array.isArray(bytes) || !bytes.every(byte)) throw new CorruptState();
      return Uint8Array.from(bytes);
    }
  }
  for (const key of keys) {
    const child = object[key];
    if (child !== null && typeof child === 'object') object[key] = reviveState(child);
  }
  return object;
}
export function parseRecoveryValue(text: string, installation = false): unknown {
  try {
    const value = JSON.parse(text);
    if (installation) checkVersion(value);
    return reviveState(value);
  } catch (error) { if (error instanceof CorruptState || error instanceof StorageVersion) throw error; throw new CorruptState('unreadable client state'); }
}

export function decodeState(text: string): Installation {
  const state = parseRecoveryValue(text, true) as Installation;
  if (!state || state.version !== RECOVERY_VERSION || !token(state.generation) || !token(state.installation)
    || !validDirectory(state.directory) || !recordMap(state.streams) || !validBound(state.caller)
    || !recordMap(state.queue)) throw new CorruptState();
  // Missing directory members are retained for generation fencing in Client.open().
  const names = new Set(state.directory);
  for (const [name, record] of Object.entries(state.streams)) {
    if (!names.has(name) || !validRecord(record, name)) throw new CorruptState();
  }
  for (const [key, record] of Object.entries(state.queue)) if (!validStored(record, key)) throw new CorruptState();
  return state;
}

export function decodeStored(text: string, key: string): Stored {
  const record = parseRecoveryValue(text) as Stored;
  if (!validStored(record, key)) throw new CorruptState();
  return record;
}

export function decodeRecord(text: string, name: string): StreamRecord {
  const record = parseRecoveryValue(text) as StreamRecord;
  if (!streamKey(name) || !validRecord(record, name)) throw new CorruptState();
  return record;
}

interface StatePatch {
  directory?: string[];
  bound?: {caller: Caller | null};
  streams: Record<string, StreamRecord | null>;
  queue?: Record<string, Stored | null>;
}
export const encodeEdits = (streams: StreamEdits, queue: QueueEdits): string => encodeState({streams, queue});

function sameFields<T extends object>(before: T, after: T, nested?: keyof T): boolean {
  if (before === after) return true;
  const keys = Object.keys(before) as Array<keyof T>;
  return keys.length === Object.keys(after).length
    && keys.every(key => Object.hasOwn(after, key) && (key === nested || before[key] === after[key]));
}

export function encodePatch(before: Installation, after: Installation): string {
  const patch: StatePatch = {streams: {}};
  if (before.directory.length !== after.directory.length ||
      before.directory.some((name, index) => name !== after.directory[index])) patch.directory = after.directory;
  for (const name of Object.keys(before.streams)) {
    if (!Object.hasOwn(after.streams, name)) patch.streams[name] = null;
  }
  for (const [name, record] of Object.entries(after.streams)) {
    const old = before.streams[name];
    if (!old || !sameFields(old, record, 'pending') ||
        (old.pending && record.pending ? !sameFields(old.pending, record.pending) : old.pending !== record.pending)) {
      patch.streams[name] = record;
    }
  }
  if (!sameCaller(before.caller, after.caller)) patch.bound = {caller: after.caller};
  const queue: Record<string, Stored | null> = {};
  for (const key of Object.keys(before.queue)) if (!Object.hasOwn(after.queue, key)) queue[key] = null;
  // A stored intent is replaced whole, so identity decides whether it changed.
  for (const [key, record] of Object.entries(after.queue)) if (before.queue[key] !== record) queue[key] = record;
  if (Object.keys(queue).length > 0) patch.queue = queue;
  return encodeState(patch);
}

export function applyPatch(state: Installation, text: string): void {
  const patch = parseRecoveryValue(text) as StatePatch;
  if (!patch || !recordMap(patch.streams)) throw new CorruptState();
  if (patch.directory !== undefined) {
    if (!validDirectory(patch.directory)) throw new CorruptState();
    state.directory = patch.directory;
  }
  const names = new Set(state.directory);
  for (const [name, record] of Object.entries(patch.streams)) {
    if (!streamKey(name)) throw new CorruptState();
    if (record === null) delete state.streams[name];
    else {
      if (!names.has(name) || !validRecord(record, name)) throw new CorruptState();
      state.streams[name] = record;
    }
  }
  if (patch.directory && Object.keys(state.streams).some(name => !names.has(name))) throw new CorruptState();
  if (patch.bound !== undefined) {
    if (!patch.bound || !validBound(patch.bound.caller)) throw new CorruptState();
    state.caller = patch.bound.caller;
  }
  if (patch.queue !== undefined) {
    if (!recordMap(patch.queue)) throw new CorruptState();
    for (const [key, record] of Object.entries(patch.queue)) {
      if (record === null) delete state.queue[key];
      else if (!validStored(record, key)) throw new CorruptState();
      else state.queue[key] = record;
    }
  }
}

const recordMap = (value: unknown) => !!value && typeof value === 'object' && !Array.isArray(value);
const validDirectory = (value: unknown): value is string[] =>
  Array.isArray(value) && value.every(streamKey) && new Set(value).size === value.length;

const byte = (n: unknown) => Number.isInteger(n) && (n as number) >= 0 && (n as number) <= 255;
const u32 = (n: unknown) => Number.isInteger(n) && (n as number) >= 0 && (n as number) <= 0xffffffff;
const token = (n: unknown) => typeof n === 'bigint' && n >= 0n && n < 1n << 128n;
const validBound = (caller: Caller | null) => caller === null || validCaller(caller);
const localRefusal = /^[A-Za-z]{1,32}$/;
function validStored(r: Stored, key: string): boolean {
  if (!r || !token(r.queue) || !u64(r.order) || key !== queueKey(r.queue, r.order) || !token(r.intent)
      || typeof r.key !== 'string' || !validBound(r.caller) || !want(r.want) || !(r.args instanceof Uint8Array)
      || !Number.isSafeInteger(r.at) || r.at < 0 || (r.deadlineMs !== undefined && !u32(r.deadlineMs))
      || (r.position !== undefined && !u64(r.position)) || (r.sent !== undefined && r.sent !== true)) return false;
  if (r.delivery !== undefined) {
    const d = r.delivery;
    if (!d || !u64(d.unit) || !u32(d.index) || !u64(d.epoch) || !streamKey(d.stream)
        || (d.version !== undefined && !u64(d.version)) || !validOutcome(d.outcome)) return false;
  }
  if (r.retained === undefined) return true;
  const {outcome, deliveryVersion} = r.retained;
  if (!outcome || (deliveryVersion !== undefined && !u64(deliveryVersion))) return false;
  return validOutcome(outcome);
}
function validOutcome(outcome: RetainedOutcome): boolean {
  switch (outcome?.tag) {
    case 'Returned': return outcome.value instanceof Uint8Array;
    case 'LocalRefusal': return typeof outcome.value === 'string' && localRefusal.test(outcome.value);
    case 'Failed': case 'Refused': return !!outcome.value && typeof outcome.value.tag === 'string';
    case 'LocallyUnknown': return true;
    default: return false;
  }
}
const streamKey = (name: unknown) => typeof name === 'string' && /^(?:pending-)?[a-f0-9]{32}$/.test(name);
function want(w: Want): boolean {
  return !!w && w.identity instanceof Uint8Array && u64(w.args_fp) && u64(w.result_fp)
    && (w.recovery?.tag === 'None' || (w.recovery?.tag === 'Some' &&
      (w.recovery.value?.tag === 'Recovered' || w.recovery.value?.tag === 'Unrecovered'
        || w.recovery.value?.tag === 'Participating')));
}
function pending(p: Pending, r: StreamRecord): boolean {
  return p.p === r.next && token(p.intent) && u64(p.order) && want(p.want)
    && p.args instanceof Uint8Array && u32(p.slot) && r.caller !== null
    && typeof p.inflight === 'boolean' && (!p.inflight || r.sent)
    && typeof p.untouched === 'boolean' && (p.remintsLeft === 0 || p.remintsLeft === 1)
    && (p.http === undefined || validHttpRequest(p.http))
    && (p.queue === undefined || (typeof p.queue === 'string' && /^[a-f0-9]{32}-[a-f0-9]{16}$/.test(p.queue)));
}
function validRecord(r: StreamRecord, name: string): boolean {
  if (!r || (r.caller !== null && !validCaller(r.caller)) || !u64(r.next) ||
      typeof r.retired !== 'boolean' || typeof r.sent !== 'boolean' ||
      (r.minter !== null && !token(r.minter))) return false;
  if (r.ordered) {
    const h = r.ordered;
    if (!r.id || r.pending || !token(h.token) || !u64(h.epoch) || typeof h.genesis !== 'boolean'
        || !h.history || !u64(h.history.hi) || !u64(h.history.lo) || !u32(h.branch)
        || (h.allocated !== undefined && !u64(h.allocated))
        || (h.settled !== undefined && (!u64(h.settled) || h.allocated === undefined || h.settled > h.allocated))) return false;
  }
  if (r.id === undefined) {
    return name.startsWith('pending-') && r.next === 0n && !r.pending && !r.sent && r.minter === null;
  }
  if (!r.id || !u64(r.id.t) || !u64(r.id.n) || streamHex(r.id) !== name || r.caller === null ||
      (!r.sent && r.minter === null) || (r.pending && !pending(r.pending, r))) return false;
  return true;
}

export const decimalU64 = (value: string | null): bigint | undefined => {
  if (!value || !/^(0|[1-9][0-9]{0,19})$/.test(value)) return undefined;
  const parsed = BigInt(value);
  return u64(parsed) ? parsed : undefined;
};

// Leases `stream` and moves `record` there in memory; the caller writes the installation once.
export async function claimStream(storage: Storage, state: Installation, previous: string | undefined,
  stream: string, record: StreamRecord, keepOld: boolean): Promise<Lease> {
  if (Object.hasOwn(state.streams, stream)) throw new Error('stream id collision');
  const lease = await storage.lock(streamLock(state, stream), false);
  if (!lease) throw new Error('stream lease unavailable');
  if (keepOld || previous === undefined) state.directory.push(stream);
  else {
    state.directory[state.directory.indexOf(previous)] = stream;
    delete state.streams[previous];
  }
  state.streams[stream] = record;
  return lease;
}
export async function replaceStream(storage: Storage, state: Installation, previous: string,
  stream: string, record: StreamRecord, keepOld: boolean): Promise<Lease> {
  const lease = await claimStream(storage, state, previous, stream, record, keepOld);
  try { await storage.write(state); }
  catch (error) {
    await lease.release();
    throw error;
  }
  return lease;
}

export async function leaseIdleStream(storage: Storage, state: Installation, caller: Caller | null,
  held: {has(name: string): boolean}): Promise<[string, Lease]> {
  for (const name of state.directory) {
    const record = state.streams[name];
    if (record.ordered || held.has(name) || record.retired || record.pending || !sameCaller(record.caller, caller)) continue;
    const lease = await storage.lock(streamLock(state, name), false);
    if (!lease) continue;
    recover(state, name, false, () => {});
    return [name, lease];
  }
  let name: string;
  do { name = 'pending-' + hex(randomGeneration(), 32); } while (Object.hasOwn(state.streams, name));
  return [name, await claimStream(storage, state, undefined, name, emptyStream(caller), true)];
}

export const sameCaller = (a: Caller | null, b: Caller | null) =>
  a === b || (a !== null && b !== null && a.issuer === b.issuer && equal(a.subject, b.subject));
// Leases the first free stream of the last bound Caller, and every other free stream of that
// Caller that still holds a call, so each recovered call resumes on its own lane; else a new
// empty stream. Empty when none can be leased.
export async function leaseStreams(storage: Storage, state: Installation): Promise<Array<[string, Lease]>> {
  const leased: Array<[string, Lease]> = [];
  try {
    for (const n of state.directory) {
      const record = state.streams[n];
      const own = record.caller === null || sameCaller(record.caller, state.caller);
      if (record.ordered || record.retired || !own || (leased.length > 0 && !record.pending)) continue;
      const lease = await storage.lock(streamLock(state, n), false);
      if (!lease) continue;
      leased.push([n, lease]);
    }
    if (leased.length === 0) {
      let stream: string;
      do { stream = 'pending-' + hex(randomGeneration(), 32); } while (Object.hasOwn(state.streams, stream));
      const lease = await storage.lock(streamLock(state, stream), false);
      if (!lease) return leased;
      leased.push([stream, lease]);
      state.directory.push(stream);
      state.streams[stream] = emptyStream(state.caller);
      await storage.write(state);
    }
    return leased;
  } catch (error) {
    for (const [, lease] of leased) await lease.release();
    throw error;
  }
}
// Rewrites a stream this process has just leased. A granted body runs once per delivery and
// nothing is stored for it, so an attempt that may have been delivered is reported LocallyUnknown
// (`onLost`) and never re-sent; any other such attempt is resent
// under its key but is no longer untouched. A stream minted by another installation is imported.
export function recover(state: Installation, stream: string, granted: boolean, onLost: (intent: bigint) => void): boolean {
  const before = state.streams[stream], pending = before.pending;
  const imported = before.id !== undefined && before.minter !== state.installation;
  if (!pending?.inflight && !imported) return false;
  const record = {...before};
  if (pending?.inflight && granted) {
    delete record.pending;
    onLost(pending.intent);
  } else if (pending) record.pending = {...pending, inflight: false, untouched: false};
  if (imported) {
    record.minter = null;
    record.sent = true;
  }
  state.streams[stream] = record;
  return true;
}
