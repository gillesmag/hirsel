import type {HttpReply} from './delivery.js';
import type {Clock} from './browser.js';
import {ClientError, type EntryKind, type Options} from './client-api.js';
import type {FindWant} from './bindings.js';
import {CorruptState, fresh, intact, leaseStreams, maxU64, recover, sameCaller, streamHex, type Caller, type HttpRequest, type Installation, type Lease, type Pending, type Storage, type StreamId, type StreamRecord} from './persistence.js';
import {callBytes, callHeader, callItemBytes, callsMax, localItemBytes, type SendWindow} from './credit.js';
import type {CallItem, Done, Frame, LocalDone, LocalItem, Want, WindowWant} from './protocol/frame.js';
import type {Outcome} from './outcome.js';
import type {PendingCall} from './publication.js';
import {intentBytes} from './publication-driver.js';
import type {RecoveryIdentity, Scope} from './protocol/step.js';
import type {Phase} from './state.js';

// A caller waiting on one call. `deadlineAt` (client clock) bounds this call alone.
export interface Waiter {
  resolve: (outcome: Outcome<Uint8Array>) => void; reject: (error: unknown) => void;
  intent: bigint; order: bigint; deadlineAt?: number; validate?: (bytes: Uint8Array) => unknown;
}
export interface Binding { readonly slot: number; readonly kind: EntryKind }
export type Leased = readonly [stream: string, lease: Lease, binding?: Binding];
export interface QueuedCall extends Waiter {
  want: Want; args: Uint8Array; binding?: Binding; http?: HttpRequest;
  // A stored intent: the key of its queue record, and whether a returned Result carries `Error`.
  queue?: string; failed?: (bytes: Uint8Array) => boolean;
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
export const callSize = (call: QueuedCall) => unrecovered(call.want) ? localItemBytes(call.args) : callItemBytes(call.args);

export function callDemand(lanes: Iterable<Lane>, local: Iterable<QueuedCall>, queue: Iterable<QueuedCall>): WindowWant {
  let calls = 0, bytes = 0, head = 0;
  for (const lane of lanes) {
    const pending = lane.record.pending;
    if (!pending || pending.http) continue;
    calls++;
    const size = callItemBytes(pending.args);
    bytes += size;
    if (head === 0 && !pending.inflight) head = size;
  }
  for (const call of local) { calls++; bytes += localItemBytes(call.args); }
  for (const call of queue) {
    if (calls >= callsMax) break;
    if (call.http) continue;
    calls++;
    const size = callSize(call);
    bytes += size;
    if (head === 0) head = size;
  }
  return {calls: Math.min(calls, callsMax), byte_count: BigInt(bytes), head_bytes: head};
}

export function takeCalls(calls: Iterable<QueuedCall>, window: SendWindow, count: number, bytes: number) {
  const room = window.available();
  const stored: QueuedCall[] = [], local: QueuedCall[] = [];
  for (const call of calls) {
    if (call.http) { stored.push(call); continue; }
    const size = callSize(call);
    if (count === callsMax || BigInt(count + 1) > room.calls || BigInt(bytes + size) > room.bytes ||
        bytes + size + callHeader > window.frameMax) break;
    count++;
    bytes += size;
    (unrecovered(call.want) ? local : stored).push(call);
  }
  return {stored, local};
}

export function takeRecovery(lanes: Iterable<Lane>, window: SendWindow, phase: Extract<Phase, {tag: 'Ready'}>) {
  const ready: Lane[] = [], room = window.available();
  let count = 0, bytes = 0;
  for (const lane of lanes) {
    const pending = lane.record.pending;
    if (!pending || lane.connectDenied || (phase.attempts.get(lane.id)?.attempt.tag ?? 'Idle') !== 'Idle') continue;
    if (!pending.http) {
      const cost = callItemBytes(pending.args);
      if (count === callsMax || BigInt(count + 1) > room.calls || BigInt(bytes + cost) > room.bytes ||
          bytes + cost + callHeader > window.frameMax) break;
      count++;
      bytes += cost;
    }
    ready.push(lane);
  }
  return {ready, count, bytes};
}

export function needsRemint({id, sent, minter}: StreamRecord, installation: bigint, now: bigint, age: bigint): boolean {
  return !!id && !sent && minter === installation && now - id.t > age;
}

export function buildCallFrame(window: SendWindow, calls: CallItem[], local: LocalItem[]): Frame | undefined {
  const count = calls.length + local.length;
  if (count === 0) return;
  window.spend(count, callBytes(calls, local));
  return {tag: 'Call', values: [calls, local]};
}

export const deadlineRefused: Outcome<Uint8Array> = {tag: 'Refused', value: {tag: 'Deadline'}};
export const expired = (call: Waiter | undefined, now: number): boolean =>
  call?.deadlineAt !== undefined && now >= call.deadlineAt;

export function armDeadline(clock: Clock, deadline: number, expire: () => void): () => void {
  let timer: unknown;
  const check = () => {
    const remaining = deadline - clock.now();
    if (remaining <= 0) expire();
    else timer = clock.set(check, Math.min(remaining, 2147483647));
  };
  check();
  return () => { if (timer !== undefined) clock.clear(timer); };
}

export function queueWaiter(clock: Clock, args: Omit<QueuedCall, 'resolve' | 'reject'>,
  signal: AbortSignal | undefined, deadlineMs: number | undefined,
  drop: (call: Waiter, why: {error?: unknown}) => void): [QueuedCall, PendingCall<Outcome<Uint8Array>>] {
  let call!: QueuedCall;
  const answer = new Promise<Outcome<Uint8Array>>((resolve, reject) => {
    let cancelDeadline: (() => void) | undefined;
    const cancel = () => drop(call, {error: signal!.reason});
    const done = () => {
      cancelDeadline?.();
      signal?.removeEventListener('abort', cancel);
    };
    call = {...args, resolve: outcome => { done(); resolve(outcome); }, reject: error => { done(); reject(error); }};
    signal?.addEventListener('abort', cancel, {once: true});
    if (deadlineMs !== undefined) {
      call.deadlineAt = clock.now() + deadlineMs;
      cancelDeadline = armDeadline(clock, call.deadlineAt, () => drop(call, {}));
    }
  });
  return [call, Object.assign(answer, {intent: args.intent})];
}

function httpKey(want: Want, request: HttpRequest): string {
  return JSON.stringify([want.args_fp.toString(), want.result_fp.toString(), Array.from(want.identity),
    want.recovery.tag === 'Some' ? want.recovery.value.tag : null, request.path, request.body, request.contentType]);
}

export class HttpWaiters {
  private readonly pending = new Map<string, Set<Lane>>();

  add(lane: Lane, record = lane.record): void {
    const pending = record.pending;
    if (!pending?.http) return;
    const key = httpKey(pending.want, pending.http);
    let lanes = this.pending.get(key);
    if (!lanes) this.pending.set(key, lanes = new Set());
    lanes.add(lane);
  }
  remove(lane: Lane): void {
    const pending = lane.record.pending;
    if (!pending?.http) return;
    const key = httpKey(pending.want, pending.http), lanes = this.pending.get(key)!;
    lanes.delete(lane);
    if (lanes.size === 0) this.pending.delete(key);
  }
  replace(lane: Lane, record: StreamRecord): void {
    if (lane.record.pending?.http !== record.pending?.http) {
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

// The lane whose in-flight WebSocket send this row answers.
export function owner(lanes: ReadonlyMap<string, Lane>, row: Done): Lane | undefined {
  const lane = lanes.get(streamHex(row.stream));
  const pending = lane?.record.pending;
  if (pending?.inflight && !pending.http && pending.p === row.p) return lane;
}
// A new call at the stream's next position. It is untouched while only this installation has held its key.
export const pendingFor = (record: StreamRecord, call: QueuedCall, installation: bigint): Pending => ({
  p: record.next, intent: call.intent, order: call.order, want: call.want, args: call.args, slot: call.binding?.slot ?? 0, inflight: false,
  untouched: record.minter === installation, remintsLeft: 1, ...(call.http && {http: call.http}), ...(call.queue && {queue: call.queue}),
});
export function settledRecord({lane, advance, retire}: Completion): StreamRecord {
  const {pending, ...record} = lane.record;
  const {p} = pending!;
  if (advance && p !== maxU64) record.next = p + 1n;
  if (retire || (advance && p === maxU64)) record.retired = true;
  return record;
}

export function inspectOutcomes(lanes: ReadonlyMap<string, Lane>, local: ReadonlyMap<bigint, QueuedCall>,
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

export function storedAnswers(lanes: ReadonlyMap<string, Lane>, rows: readonly Done[], deliveryVersion: bigint, seen = new Set<Lane>()): Completion[] {
    const complete: Completion[] = [];
    for (const row of rows) {
      const lane = owner(lanes, row);
      if (!lane || seen.has(lane)) continue;
      const {outcome} = row;
      if (outcome.tag === 'Returned' || outcome.tag === 'Failed') {
        seen.add(lane);
        complete.push({lane, outcome, deliveryVersion, advance: lane.binding?.kind === 'transact'});
      }
    }
    return complete;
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
