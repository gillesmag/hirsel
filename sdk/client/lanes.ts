import type {HttpReply} from './delivery.js';
import type {Clock} from './browser.js';
import {ClientError, type CallTiming, type EntryKind, type Options} from './client-api.js';
import {sameWant} from './bindings.js';
export {copyWant, sameWant} from './bindings.js';
import {CorruptState, fresh, intact, leaseStreams, maxU64, recover, replaceRecords, sameCaller, type Caller, type HttpRequest, type Installation, type Lease, type Pending, type StreamRecord} from './persistence.js';
import {callHeader, callItemBytes, callsMax, localItemBytes, type SendWindow} from './credit.js';
import type {CallItem, Done, Frame, LocalDone, LocalItem, Want, WindowWant} from './protocol/frame.js';
import type {Outcome} from './outcome.js';

// A caller waiting on one call. `deadlineAt` (client clock) bounds this call alone.
export interface Waiter {
  resolve: (outcome: Outcome<Uint8Array>) => void; reject: (error: unknown) => void;
  intent: bigint; order: bigint; deadlineAt?: number; validate?: (bytes: Uint8Array) => unknown;
}
export interface Binding { readonly slot: number; readonly kind: EntryKind }
export type Leased = readonly [stream: string, lease: Lease, binding?: Binding];
export interface QueuedCall extends Waiter {
  want: Want; args: Uint8Array; binding?: Binding; http?: HttpRequest;
  timing?: ReturnType<typeof timeCall>;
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

export function resolveBinding(wants: readonly Want[], kinds: readonly EntryKind[], want: Want): Binding | undefined {
  const slot = wants.findIndex(w => sameWant(w, want));
  const kind = kinds[slot];
  if (kind !== undefined) return {slot, kind};
}

export async function loadLanes(options: Options, wants: Want[], kinds: readonly EntryKind[], leased: Array<[string, Lease]>) {
  let state: Installation | null, reset = false;
  try { state = await options.storage.read(replaceRecords); }
  catch (error) {
    if (!(error instanceof CorruptState)) throw error;
    state = null;
  }
  if (!state || !intact(state)) {
    state = fresh(state?.installation);
    reset = true;
  }
  leased.push(...await leaseStreams(options.storage, state));
  if (leased.length === 0) throw new ClientError('StreamLeaseUnavailable');
  const {changed, lanes} = recoverLanes(state, leased, wants, kinds, () => options.onRecovered?.({tag: 'LocallyUnknown'}));
  if (changed) await options.storage.write(state, replaceRecords);
  if (reset) options.onRecovered?.({tag: 'LocallyUnknown'});
  return {state, lanes};
}

function recoverLanes(state: Installation, leased: readonly Leased[], wants: readonly Want[],
  kinds: readonly EntryKind[], onLost: () => void): {changed: boolean; lanes: Leased[]} {
  let changed = false;
  const lanes = leased.map(([stream, lease]) => {
    const pending = state.streams[stream].pending;
    const binding = pending && !pending.http ? resolveBinding(wants, kinds, pending.want) : undefined;
    changed = recover(state, stream, binding?.kind === 'granted', onLost) || changed;
    return [stream, lease, state.streams[stream].pending ? binding : undefined] as const;
  });
  return {changed, lanes};
}

export function timeCall(clock: Clock, observe: NonNullable<Options['onCallTiming']>) {
  const enqueuedAt = clock.now();
  let admittedAt: number | undefined, settled = false;
  return {
    admit() { admittedAt = clock.now(); },
    settle() {
      if (settled) return;
      settled = true;
      const timing: CallTiming = {enqueuedAt, ...(admittedAt !== undefined && {admittedAt}), outcomeAt: clock.now()};
      void Promise.resolve().then(() => observe(timing)).catch(() => {});
    },
  };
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

export function takeCalls(calls: Iterable<QueuedCall>, window: SendWindow) {
  const room = window.available();
  const stored: QueuedCall[] = [], local: QueuedCall[] = [];
  let count = 0, bytes = 0;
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

export function buildCallFrame(window: SendWindow, calls: CallItem[], local: LocalItem[]): Frame | undefined {
  const count = calls.length + local.length;
  if (count === 0) return;
  const bytes = calls.reduce((sum, item) => sum + callItemBytes(item.arg), 0)
    + local.reduce((sum, item) => sum + localItemBytes(item.arg), 0);
  window.spend(count, bytes);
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

export function waitingHttp(lanes: Iterable<Lane>, want: Want, request: HttpRequest): Lane | undefined {
  for (const lane of lanes) {
    const {pending} = lane.record;
    if (pending?.http && sameWant(pending.want, want) &&
        pending.http.path === request.path && pending.http.body === request.body) return lane;
  }
}

// The lane whose in-flight WebSocket send this row answers.
export const owner = (lanes: Iterable<Lane>, row: Done): Lane | undefined => [...lanes].find(({record: {pending, id}}) =>
  pending?.inflight && !pending.http && row.stream.t === id?.t && row.stream.n === id.n && row.p === pending.p);
// A new call at the stream's next position. It is untouched while only this installation has held its key.
export const pendingFor = (record: StreamRecord, call: QueuedCall, installation: bigint): Pending => ({
  p: record.next, intent: call.intent, order: call.order, want: call.want, args: call.args, slot: call.binding?.slot ?? 0, inflight: false,
  untouched: record.minter === installation, remintsLeft: 1, ...(call.http && {http: call.http}),
});
export function settle(state: Installation, {lane, advance, retire}: Completion): void {
  const {pending, ...record} = state.streams[lane.stream];
  const {p} = pending!;
  if (advance && p !== maxU64) record.next = p + 1n;
  if (retire || (advance && p === maxU64)) record.retired = true;
  state.streams[lane.stream] = record;
}

export function inspectOutcomes(lanes: Iterable<Lane>, local: ReadonlyMap<bigint, QueuedCall>,
  done: readonly Done[], replies: readonly LocalDone[]): ReadonlyMap<bigint, number> | undefined {
  const all = [...lanes], order = new Map<bigint, number>();
  try {
    for (const [index, row] of done.entries()) {
      const lane = owner(all, row);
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

export function storedAnswers(lanes: Iterable<Lane>, rows: readonly Done[], deliveryVersion: bigint, seen = new Set<Lane>()): Completion[] {
    const available = [...lanes];
    const complete: Completion[] = [];
    for (const row of rows) {
      const lane = owner(available, row);
      if (!lane || seen.has(lane)) continue;
      const {outcome} = row;
      if (outcome.tag === 'Returned' || outcome.tag === 'Failed') {
        seen.add(lane);
        complete.push({lane, outcome, deliveryVersion, advance: lane.binding?.kind === 'transact'});
      }
    }
    return complete;
  }
