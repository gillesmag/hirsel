import type {HttpReply} from './delivery.js';
import type {Clock} from './browser.js';
import type {Deadlines} from './deadlines.js';
import {ClientError, type EntryKind, type Options} from './client-api.js';
import {empty} from './fifo.js';
import type {FindWant} from './bindings.js';
import {CorruptState, fresh, intact, leaseStreams, maxU64, recover, sameCaller, type Caller, type HttpRequest, type Installation, type Lease, type Pending, type Storage, type StreamId, type StreamRecord} from './persistence.js';
import {defaultFrameMax, callHeader, callItemBytes, callsMax, localItemBytes, type SendWindow} from './credit.js';
import type {CallItem, CallStart, Done, LocalDone, LocalItem, Want, WindowWant} from './protocol/frame.js';
import type {Outcome} from './outcome.js';
import {intentBytes} from './publication-driver.js';
import type {PendingCall} from './publication.js';
import type {PendingIntent, RecoveryIdentity, Scope} from './protocol/step.js';
import {laneAttempt, type Phase} from './state.js';

// A caller waiting on one call. `deadlineAt` (client clock) bounds this call alone.
export interface Waiter {
  resolve: (outcome: Outcome<Uint8Array>) => void; reject: (error: unknown) => void;
  intent: bigint; order: bigint; deadlineAt?: number; validate?: (bytes: Uint8Array) => unknown;
}
export interface Binding { readonly slot: number; readonly kind: EntryKind }
export type Leased = readonly [stream: string, lease: Lease, binding?: Binding];
export interface QueuedCall extends Waiter {
  want: Want; args: Uint8Array; binding?: Binding; http?: HttpRequest;
  // A stored intent: its queue item, optional string key for legacy streams, and whether a returned Result carries `Error`.
  slotIndex?: number; alarmAt?: number; alarmIndex?: number;
  queue?: string; queueItem?: import('./queues.js').Item; pendingRow?: PendingIntent; failed?: (bytes: Uint8Array) => boolean;
}
function domainError(value: unknown): boolean {
  return value !== null && typeof value === 'object' && 'tag' in value && value.tag === 'Error';
}
const noError = () => false;
const yesError = () => true;

// The validation pass and the completion read the same decoded value. The
// bytes remain owned by this call through validation and publication.
export class TypedCall<R> implements QueuedCall {
  readonly want: Want;
  readonly args: Uint8Array;
  readonly order: bigint;
  readonly pendingRow: PendingIntent;
  readonly answer: PendingCall<Outcome<R>>;
  slotIndex?: number = undefined;
  alarmAt?: number = undefined;
  alarmIndex?: number = undefined;
  deadlineAt?: number = undefined;
  queue?: string = undefined;
  queueItem?: import('./queues.js').Item = undefined;
  private accept!: (outcome: Outcome<R>) => void;
  reject!: (error: unknown) => void;
  private bytes?: Uint8Array = undefined;
  private decodedValue?: R = undefined;

  constructor(readonly intent: bigint, row: PendingIntent, readonly binding: Binding | undefined,
    readonly http: HttpRequest | undefined, private readonly decode: (bytes: Uint8Array) => R) {
    this.want = row.entry;
    this.args = row.arguments;
    this.order = row.order;
    this.pendingRow = row;
    const answer = new Promise<Outcome<R>>((ok, fail) => { this.accept = ok; this.reject = fail; }) as PendingCall<Outcome<R>> & {intent: bigint; domainError: () => boolean};
    answer.intent = intent;
    answer.domainError = noError;
    this.answer = answer;
  }
  private read(bytes: Uint8Array): R {
    if (this.bytes !== bytes) {
      const value = this.decode(bytes);
      this.decodedValue = value;
      this.bytes = bytes;
      if (domainError(value)) (this.answer as {domainError: () => boolean}).domainError = yesError;
    }
    return this.decodedValue!;
  }
  validate(bytes: Uint8Array): void { if (!this.http) this.read(bytes); }
  failed(bytes: Uint8Array): boolean { return domainError(this.read(bytes)); }
  resolve(outcome: Outcome<Uint8Array>): void {
    try {
      if (outcome.tag === 'Returned') {
        const value = this.read(outcome.value);
        this.bytes = undefined;
        this.decodedValue = undefined;
        this.accept({tag: 'Returned', value});
      } else {
        this.accept(outcome);
      }
    } catch (error) { this.reject(error); }
  }
}

// One leased store stream. A stream passes a position only after its reply is stored (STORE-SPEC
// §1.8 S7), so a lane carries one call at a time and calls multiplex over the session as lanes.
export interface Lane {
  readonly id: number; stream: string; record: StreamRecord; lease: Lease;
  call?: Waiter; binding?: Binding; abort?: AbortController; retry?: unknown; remintOnWelcome?: boolean;
  connectDenied?: boolean;
}
export interface Completion { lane: Lane; outcome: Outcome<Uint8Array>; advance: boolean; retire?: boolean; http?: HttpReply; deliveryVersion?: bigint }

export function rejectLaneCall(lane: Lane, error: Error): void {
  const call = lane.call;
  lane.call = undefined;
  call?.reject(error);
}

export function indexBindings(findWant: FindWant, kinds: readonly EntryKind[]) {
  const bindings = kinds.map((kind, slot): Binding => ({slot, kind}));
  return (want: Want): Binding | undefined => bindings[findWant(want) ?? -1];
}

export type FindBinding = ReturnType<typeof indexBindings>;

// The stored installation, or a fresh one in place of a missing or corrupt one.
export async function readInstallation(storage: Storage): Promise<{state: Installation; reset: boolean}> {
  let state: Installation | null;
  try { state = await storage.read(); }
  catch (error) {
    if (!(error instanceof CorruptState)) throw error;
    state = null;
  }
  return state && intact(state) ? {state, reset: false} : {state: fresh(state?.installation), reset: true};
}
export async function loadLanes(options: Options, bindingFor: FindBinding, leased: Array<[string, Lease]>,
  state: Installation, reset: boolean) {
  leased.push(...await leaseStreams(options.storage, state));
  if (leased.length === 0) throw new ClientError('StreamLeaseUnavailable');
  const lost: (bigint | undefined)[] = [];
  const {changed, lanes} = recoverLanes(state, leased, bindingFor, intent => lost.push(intent));
  if (changed) await options.storage.write(state);
  if (reset) lost.push(undefined);
  return {lanes, lost};
}

export function recoverLanes(state: Installation, leased: readonly Leased[], bindingFor: FindBinding,
  onLost: (intent: bigint) => void): {changed: boolean; lanes: Leased[]} {
  let changed = false;
  const lanes = leased.map(([stream, lease]) => {
    const pending = state.streams[stream].pending;
    const binding = pending && !pending.http ? bindingFor(pending.want) : undefined;
    changed = recover(state, stream, binding?.kind === 'granted', onLost) || changed;
    return [stream, lease, state.streams[stream].pending ? binding : undefined] as const;
  });
  return {changed, lanes};
}

// A call sent once as a LocalItem: an unrecovered entry, participating or not (RUNNER-SPEC H5, H6).
export const unrecovered = (w: Want) => w.recovery.tag === 'Some' && w.recovery.value.tag !== 'Recovered';
export const callSize = (call: QueuedCall, frameMax: number) => unrecovered(call.want) ? localItemBytes(call.args, frameMax) : callItemBytes(call.args, frameMax);

export function callDemandInto(out: WindowWant, pending: PendingLanes, lanes: ReadonlyMap<number, Lane>, local: ReadonlyMap<bigint, QueuedCall>, queue: {readonly size: number; [Symbol.iterator](): IterableIterator<QueuedCall>}): WindowWant {
  if (pending.wireCalls === 0 && pending.unsent === 0 && local.size === 0 && queue.size === 0) {
    out.calls = 0; out.byte_count = 0n; out.head_bytes = 0;
    return out;
  }
  let calls = pending.wireCalls, bytes = pending.wireBytes, head = 0;
  if (pending.unsent) for (const lane of lanes.values()) {
    const row = lane.record.pending;
    if (row && !row.http && !row.inflight) { head = callItemBytes(row.args, pending.frameMax); break; }
  }
  if (local.size) for (const call of local.values()) { calls++; bytes += localItemBytes(call.args, pending.frameMax); }
  if (queue.size) for (const call of queue) {
    if (calls >= callsMax) break;
    if (call.http) continue;
    calls++;
    const size = callSize(call, pending.frameMax);
    bytes += size;
    if (head === 0) head = size;
  }
  out.calls = Math.min(calls, callsMax);
  out.byte_count = BigInt(bytes);
  out.head_bytes = head;
  return out;
}

export function callDemand(pending: PendingLanes, lanes: Iterable<Lane>, local: Iterable<QueuedCall>, queue: Iterable<QueuedCall>): WindowWant {
  let calls = pending.wireCalls, bytes = pending.wireBytes, head = 0;
  if (pending.unsent) for (const lane of lanes) {
    const row = lane.record.pending;
    if (row && !row.http && !row.inflight) { head = callItemBytes(row.args, pending.frameMax); break; }
  }
  for (const call of local) { calls++; bytes += localItemBytes(call.args, pending.frameMax); }
  for (const call of queue) {
    if (calls >= callsMax) break;
    if (call.http) continue;
    calls++;
    const size = callSize(call, pending.frameMax);
    bytes += size;
    if (head === 0) head = size;
  }
  return {calls: Math.min(calls, callsMax), byte_count: BigInt(bytes), head_bytes: head};
}

// Owned by the serial session pump. The selected rows stay live through the
// storage receipt, then clear before the next pump or idle period.
export class CallSelection {
  readonly ready: Lane[] = [];
  readonly stored: QueuedCall[] = [];
  readonly local: QueuedCall[] = [];
  readonly free: (Lane | undefined)[] = [];

  select(recovery: Iterable<Lane>, waiting: readonly QueuedCall[], window: SendWindow,
    phase: Extract<Phase, {tag: 'Ready'}>): void {
    const room = window.available();
    let count = 0, bytes = 0;
    for (const lane of recovery) {
      const row = lane.record.pending;
      if (!row || lane.connectDenied || laneAttempt(phase, lane.id).attempt.tag !== 'Idle') continue;
      if (!row.http) {
        const size = callItemBytes(row.args, window.frameMax);
        if (count === callsMax || BigInt(count + 1) > room.calls || BigInt(bytes + size) > room.bytes ||
            row.args.length > window.argumentMax || size > window.itemMax || (count > 0 && bytes + size + callHeader > window.frameMax)) break;
        count++;
        bytes += size;
      }
      this.ready.push(lane);
    }
    for (const call of waiting) {
      if (call.http) { this.stored.push(call); continue; }
      const size = callSize(call, window.frameMax);
      if (count === callsMax || BigInt(count + 1) > room.calls || BigInt(bytes + size) > room.bytes ||
          size > window.itemMax || (count > 0 && bytes + size + callHeader > window.frameMax)) break;
      count++;
      bytes += size;
      (unrecovered(call.want) ? this.local : this.stored).push(call);
    }
  }

  needsDirectory(installation: bigint, now: bigint, age: bigint): boolean {
    for (const lane of this.free) if (!lane?.record.id || needsRemint(lane.record, installation, now, age)) return true;
    for (const lane of this.ready) if (needsRemint(lane.record, installation, now, age)) return true;
    return false;
  }

  clear(): void { empty(this.ready); empty(this.stored); empty(this.local); empty(this.free); }
}

export function needsRemint({id, sent, minter}: StreamRecord, installation: bigint, now: bigint, age: bigint): boolean {
  return !!id && !sent && minter === installation && now - id.t > age;
}

export function callStarts(calls: CallItem[], local: LocalItem[]): CallStart[] {
  const starts: CallStart[] = [];
  for (const item of calls) starts.push({tag: 'StreamStart', values: [item.arg.length, item]});
  for (const item of local) starts.push({tag: 'LocalStart', values: [item.arg.length, item]});
  return starts;
}

export const deadlineRefused: Outcome<Uint8Array> = {tag: 'Refused', value: {tag: 'Deadline'}};
export const expired = (call: Waiter | undefined, now: number): boolean =>
  call?.deadlineAt !== undefined && now >= call.deadlineAt;

export function watchWaiter(clock: Clock, deadlines: Deadlines, call: QueuedCall, signal: AbortSignal | undefined,
  deadlineMs: number | undefined, drop: (why: {error?: unknown}) => void): void {
  const {resolve, reject} = call;
  const cancel = () => drop({error: signal!.reason});
  const done = () => {
    deadlines.remove(call);
    signal?.removeEventListener('abort', cancel);
  };
  call.resolve = outcome => { done(); resolve.call(call, outcome); };
  call.reject = error => { done(); reject(error); };
  signal?.addEventListener('abort', cancel, {once: true});
  if (deadlineMs !== undefined) {
    call.deadlineAt = clock.now() + deadlineMs;
    deadlines.set(call, call.deadlineAt);
  }
}

function httpKey(want: Want, request: HttpRequest): string {
  return JSON.stringify([want.args_fp.toString(), want.result_fp.toString(), Array.from(want.identity),
    want.recovery.tag === 'Some' ? want.recovery.value.tag : null, request.path, request.body, request.contentType]);
}

export class PendingLanes {
  frameMax = defaultFrameMax;

  reprice(frameMax: number, lanes: Iterable<Lane>): void {
    if (frameMax === this.frameMax) return;
    this.frameMax = frameMax;
    this.wireBytes = 0;
    for (const {record: {pending}} of lanes)
      if (pending && !pending.http) this.wireBytes += callItemBytes(pending.args, frameMax);
  }

  wireCalls = 0;
  wireBytes = 0;
  unsent = 0;
  // A lane leaves this set on send and re-enters on retry or a new connection.
  readonly candidates = new Set<Lane>();

  private readonly pending = new Map<string, Set<Lane>>();

  add(lane: Lane, record = lane.record): void {
    const pending = record.pending;
    if (!pending) return;
    this.candidates.add(lane);
    if (!pending.http) {
      this.wireCalls++;
      this.wireBytes += callItemBytes(pending.args, this.frameMax);
      if (!pending.inflight) this.unsent++;
      return;
    }
    const key = httpKey(pending.want, pending.http);
    let lanes = this.pending.get(key);
    if (!lanes) this.pending.set(key, lanes = new Set());
    lanes.add(lane);
  }
  remove(lane: Lane): void {
    const pending = lane.record.pending;
    if (!pending) return;
    this.candidates.delete(lane);
    if (!pending.http) {
      this.wireCalls--;
      this.wireBytes -= callItemBytes(pending.args, this.frameMax);
      if (!pending.inflight) this.unsent--;
      return;
    }
    const key = httpKey(pending.want, pending.http), lanes = this.pending.get(key)!;
    lanes.delete(lane);
    if (lanes.size === 0) this.pending.delete(key);
  }
  replace(lane: Lane, record: StreamRecord): void {
    if (lane.record.pending !== record.pending) {
      this.remove(lane);
      this.add(lane, record);
    }
    lane.record = record;
  }
  find(want: Want, request: HttpRequest): Lane | undefined {
    return this.pending.get(httpKey(want, request))?.values().next().value;
  }
}

export function owedRecoveries(lanes: Iterable<Lane>, scope: Scope | undefined): RecoveryIdentity[] {
  const owed: RecoveryIdentity[] = [];
  if (!scope) return owed;
  for (const {record: {id, pending, retired}} of lanes) {
    if (id && pending && !retired) {
      owed.push({scope, intent: intentBytes(pending.intent), position: {stream: id, p: pending.p}});
    }
  }
  return owed;
}

// A minted stream's storage name is its two u64 fields in hex. Parse it at
// lease acquisition; incoming Done rows already carry the two integers.
export class LeasedStreams {
  private readonly lanes = new Map<string | bigint, Lane>();
  private key(name: string): string | bigint { return name.startsWith('pending-') ? name : BigInt('0x' + name); }
  has(name: string): boolean { return this.lanes.has(this.key(name)); }
  set(name: string, lane: Lane): void { this.lanes.set(this.key(name), lane); }
  delete(name: string): void { this.lanes.delete(this.key(name)); }
  get(id: StreamId): Lane | undefined { return this.lanes.get((id.t << 64n) | id.n); }
}

// The lane whose in-flight WebSocket send this row answers.
export function owner(lanes: LeasedStreams, row: Done): Lane | undefined {
  const lane = lanes.get(row.stream);
  const pending = lane?.record.pending;
  if (pending?.inflight && !pending.http && pending.p === row.p) return lane;
}
// A new call at the stream's next position. It is untouched while only this installation has held its key.
export const pendingFor = (record: StreamRecord, call: QueuedCall, installation: bigint): Pending => {
  const queue = call.queueItem?.key ?? call.queue;
  return {
    p: record.next, intent: call.intent, order: call.order, want: call.want, args: call.args, slot: call.binding?.slot ?? 0, inflight: false,
    untouched: record.minter === installation, remintsLeft: 1, ...(call.http && {http: call.http}), ...(queue && {queue}),
  };
};
export function settledRecord({lane, advance, retire}: Completion): StreamRecord {
  const {id, caller, pending, next, retired, minter, sent} = lane.record, p = pending!.p;
  return {...(id && {id}), caller, minter, sent, next: advance && p !== maxU64 ? p + 1n : next,
    retired: retired || !!retire || (advance && p === maxU64)};
}

export function inspectOutcomes(lanes: LeasedStreams, local: ReadonlyMap<bigint, QueuedCall>,
  done: readonly Done[], replies: readonly LocalDone[]): ReadonlyMap<bigint, number> | undefined {
  const order = new Map<bigint, number>();
  try {
    for (const [index, row] of done.entries()) {
      const lane = owner(lanes, row);
      if (!lane) continue;
      if (row.outcome.tag === 'InDoubt') return;
      order.set(lane.call?.intent ?? lane.record.pending!.intent, index);
      if (row.outcome.tag === 'Returned') lane.call?.validate?.(row.outcome.value);
    }
    for (const [index, {id, outcome}] of replies.entries()) {
      const call = local.get(id);
      if (!call) continue;
      order.set(call.intent, done.length + index);
      if (outcome.tag === 'Returned') call.validate?.(outcome.value);
    }
    return order;
  } catch { return; }
}

export function collectAnswers(lanes: LeasedStreams, rows: readonly Done[], deliveryVersion: bigint,
  seen: Set<Lane>, complete: Completion[], validate: boolean): void {
  for (const row of rows) {
    const lane = owner(lanes, row);
    if (!lane) continue;
    const {outcome} = row;
    if (validate && outcome.tag === 'Returned') lane.call?.validate?.(outcome.value);
    if (!seen.has(lane) && (outcome.tag === 'Returned' || outcome.tag === 'Failed')) {
      seen.add(lane);
      complete.push({lane, outcome, deliveryVersion, advance: lane.binding?.kind === 'transact'});
    }
  }
}

// The Place's keyed time: its last sample, advanced by the local clock since.
export class KeyedTime {
  at = 0n;
  retention = 0n;
  private atClock = 0;
  constructor(private readonly clock: Clock) {}
  sample(at: bigint, retention = this.retention): void {
    this.at = at;
    this.atClock = this.clock.now();
    this.retention = retention;
  }
  now(): bigint {
    const at = this.at + BigInt(Math.max(0, Math.floor(this.clock.now() - this.atClock)));
    return at > maxU64 ? maxU64 : at;
  }
}
export function mintStream(t: bigint): StreamId {
  return {t, n: crypto.getRandomValues(new BigUint64Array(1))[0]};
}
