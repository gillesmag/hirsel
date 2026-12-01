import type {Clock} from './browser.js';
import {ClientError} from './client-api.js';
import type {KernelEvent, Transition} from './kernel.js';
import {deadlineRefused, type Binding, type Lane, type QueuedCall, type Waiter} from './lanes.js';
import type {Outcome} from './outcome.js';
import {queueKey, queueLock, randomGeneration, sameCaller, type Caller, type Installation, type InstallationScope,
  type Lease, type QueueEdits, type RetainedOutcome, type Storage, type Stored, type StreamEdits} from './persistence.js';
import type {Want} from './protocol/frame.js';
import type {FateOutcome, IntentPhase, PendingIntent} from './protocol/step.js';
import type {Fate} from './publication.js';
import {intentBytes} from './publication-driver.js';

// One stored intent this client holds, waiting, dispatched or retained.
export interface Item {
  record: Stored; readonly key: string; readonly queue: Queue; readonly call: QueuedCall;
  // The submission write has committed. Nothing is dispatched before it.
  durable: boolean; withdrawn?: true;
  // The lane whose stream position the intent is bound to, or the LocalItem id of its one send.
  lane?: Lane; local?: bigint;
}
// A queue this client owns or has adopted (CLIENT-SPEC §6 "Queues"). `items` are its unsettled
// intents in order. `lane` is the stream it keeps while it holds one.
export interface Queue { readonly token: bigint; lease?: Lease; readonly items: Item[]; lane?: Lane }
export interface Settlement { readonly edits: QueueEdits; applied(): void }
export interface Adopted { readonly edits: QueueEdits; readonly restore: PendingIntent[]; readonly fates: Fate[] }

interface Host {
  readonly storage: Storage; readonly scope: InstallationScope; readonly clock: Clock; readonly ageMs: number;
  caller(): Caller | null;
  bindingFor(want: Want): Binding | undefined;
  returnedError?: (want: Want, bytes: Uint8Array) => boolean;
  // Runs under the installation lock.
  locked<T>(fn: () => Promise<T>): Promise<T>;
  // One atomic write. False when the installation was fenced.
  patch(streams: StreamEdits, queue: QueueEdits): Promise<boolean>;
  reduce(event: KernelEvent): Transition;
  record(delivery: {fate: Fate; call?: Waiter}): void;
  // A waiting intent left the queue with no Fate.
  withdrawn(): void;
  enqueue(fn: () => Promise<void>): Promise<void>;
  // The own deadline of a dispatched, unsettled intent passed.
  expired(item: Item): Promise<void>;
  pump(): void;
  leaseLost(): Promise<void>;
}

const silent = () => {};
const nothing: Settlement = {edits: {}, applied: silent};
const unknown: {tag: 'LocallyUnknown'} = {tag: 'LocallyUnknown'};
const refusal = (value: string): RetainedOutcome => ({tag: 'LocalRefusal', value});
const timerMax = 2147483647;

function fateOutcome(retained: NonNullable<Stored['retained']>): FateOutcome {
  const {outcome, deliveryVersion} = retained;
  return outcome.tag === 'LocallyUnknown' ? {tag: 'LocallyUnknown'}
    : outcome.tag === 'LocalRefusal' ? {tag: 'LocalRefusal', value: outcome.value}
    : deliveryVersion !== undefined ? {tag: 'Runner', values: [outcome, deliveryVersion]}
    : {tag: 'LocalRefusal', value: outcome.tag};
}
// A local refusal reads as the wire refusal nearest to it, and `localRefusal` names it.
function fateOf(record: Stored): Fate {
  const {outcome, deliveryVersion} = record.retained!;
  if (outcome.tag !== 'LocalRefusal') return {intent: record.intent, outcome, ...(deliveryVersion !== undefined && {deliveryVersion})};
  const visible: Outcome<Uint8Array> = outcome.value === 'Deadline' || outcome.value === 'QueueAge' ? deadlineRefused
    : {tag: 'Refused', value: {tag: outcome.value === 'NoEntry' ? 'NoEntry' : 'Overloaded'}};
  return {intent: record.intent, outcome: visible, localRefusal: outcome.value};
}

export class Queues {
  private readonly own = new Map<string, Queue>();
  private readonly held = new Set<Queue>();
  private readonly byKey = new Map<string, Item>();
  private readonly byIntent = new Map<bigint, Item>();
  private timer?: unknown;
  private stopped = false;

  constructor(private readonly host: Host) {}

  // The token of the queue the host names `key`, minted at its first intent.
  token(key: string): bigint {
    let queue = this.own.get(key);
    if (!queue) {
      this.own.set(key, queue = {token: randomGeneration(), items: []});
      this.held.add(queue);
    }
    return queue.token;
  }

  // Stores an intent the kernel accepted. `stored` settles when its record is durable.
  submit(call: QueuedCall, key: string, order: bigint, deadlineMs: number | undefined, signal: AbortSignal | undefined): Promise<void> {
    const queue = this.own.get(key)!;
    const record: Stored = {queue: queue.token, key, order, intent: call.intent, caller: this.host.caller(), want: call.want,
      args: call.args, at: Math.max(0, Math.floor(this.host.clock.now())), ...(deadlineMs !== undefined && {deadlineMs})};
    const item: Item = {record, key: queueKey(queue.token, order), queue, call, durable: false};
    call.queue = item.key;
    queue.items.push(item);
    this.byKey.set(item.key, item);
    this.byIntent.set(record.intent, item);
    if (signal) {
      const abort = () => { void this.host.enqueue(() => this.withdraw(item, signal.reason)).catch(silent); };
      signal.addEventListener('abort', abort, {once: true});
      const {resolve, reject} = call;
      call.resolve = outcome => { signal.removeEventListener('abort', abort); resolve(outcome); };
      call.reject = error => { signal.removeEventListener('abort', abort); reject(error); };
    }
    const stored = this.host.enqueue(async () => {
      if (item.withdrawn) return;
      const committed = await this.host.locked(async () => {
        queue.lease ??= await this.lease(queue);
        return this.host.patch({}, {[item.key]: item.record});
      });
      if (!committed) throw new ClientError('Fenced');
      item.durable = true;
      this.arm();
      this.host.pump();
    });
    stored.catch(error => { if (!item.durable) this.detach(item, error); });
    return stored;
  }

  private async lease(queue: Queue): Promise<Lease> {
    const lease = await this.host.storage.lock(queueLock(this.host.scope, queue.token), false);
    if (!lease) throw new ClientError('StorageUnavailable');
    this.watch(queue, lease);
    return lease;
  }
  private watch(queue: Queue, lease: Lease): void {
    void lease.lost.then(() => { if (this.held.has(queue)) void this.host.enqueue(() => this.host.leaseLost()).catch(silent); });
  }

  // Takes the lease of every queue of the last bound Caller whose owner holds none. `leased`
  // names the streams this client holds: a queue bound to a stream held elsewhere has an owner.
  async adopt(state: Installation, leased: ReadonlySet<string>): Promise<Adopted> {
    const groups = new Map<bigint, Stored[]>(), bound = new Map<string, string>();
    for (const [name, {pending, retired}] of Object.entries(state.streams)) {
      if (pending?.queue && !retired) bound.set(pending.queue, name);
    }
    for (const record of Object.values(state.queue)) {
      if (record.caller !== null && !sameCaller(record.caller, state.caller)) continue;
      const group = groups.get(record.queue);
      if (group) group.push(record); else groups.set(record.queue, [record]);
    }
    const edits: Record<string, Stored> = {}, restore: PendingIntent[] = [], fates: Fate[] = [];
    for (const [token, records] of groups) {
      if ([...this.held].some(queue => queue.token === token)) continue;
      if (records.some(record => { const stream = bound.get(queueKey(token, record.order)); return stream !== undefined && !leased.has(stream); })) continue;
      const lease = await this.host.storage.lock(queueLock(state, token), false);
      if (!lease) continue;
      const queue: Queue = {token, lease, items: []};
      this.held.add(queue);
      this.watch(queue, lease);
      records.sort((a, b) => a.order < b.order ? -1 : 1);
      for (let record of records) {
        const key = queueKey(token, record.order);
        if (record.caller === null && state.caller !== null) record = edits[key] = {...record, caller: state.caller};
        // The one send of an unrecovered entry left, and its reply never arrived.
        if (record.sent && !record.retained) {
          record = edits[key] = {...record, retained: {outcome: unknown}};
          fates.push(fateOf(record));
        }
        const binding = this.host.bindingFor(record.want);
        const call: QueuedCall = {want: record.want, args: record.args, intent: record.intent, order: record.order,
          binding, queue: key, resolve: silent, reject: silent};
        const item: Item = {record, key, queue, call, durable: true};
        this.byKey.set(key, item);
        this.byIntent.set(record.intent, item);
        if (!record.retained) queue.items.push(item);
        restore.push(this.pendingIntent(item, state.streams[bound.get(key) ?? '']?.pending?.p));
      }
    }
    this.arm();
    return {edits, restore, fates};
  }
  private pendingIntent({record}: Item, p?: bigint): PendingIntent {
    const phase: IntentPhase = record.retained ? {tag: 'Retained', value: fateOutcome(record.retained)}
      : p !== undefined ? {tag: 'Persisted', value: p} : {tag: 'Queued'};
    return {intent: intentBytes(record.intent), queue: intentBytes(record.queue), order: record.order, entry: record.want,
      arguments: record.args, phase};
  }
  // Attaches a recovered lane to the intent its position is bound to.
  attach(lane: Lane): boolean {
    const item = this.byKey.get(lane.record.pending?.queue ?? '');
    if (!item || item.record.retained) return false;
    item.lane = item.queue.lane = lane;
    lane.call = item.call;
    return true;
  }

  // The head of each queue that can be dispatched now.
  heads(): QueuedCall[] {
    const heads: QueuedCall[] = [];
    for (const {items: [head]} of this.held) {
      if (head?.durable && !head.lane && head.local === undefined) heads.push(head.call);
    }
    return heads;
  }
  item(call: QueuedCall | Waiter | undefined): Item | undefined {
    const item = this.byKey.get((call as QueuedCall | undefined)?.queue ?? '');
    return item?.call === call ? item : undefined;
  }
  // The stream a queue keeps while it holds an intent, and the lanes so kept.
  laneOf(call: QueuedCall): Lane | undefined { return this.byKey.get(call.queue ?? '')?.queue.lane; }
  reserved(): Set<Lane> {
    const lanes = new Set<Lane>();
    for (const {lane} of this.held) if (lane) lanes.add(lane);
    return lanes;
  }
  bound(call: QueuedCall, lane: Lane): void {
    const item = this.item(call);
    if (item) item.lane = item.queue.lane = lane;
  }
  dropped(lane: Lane): void {
    for (const queue of this.held) if (queue.lane === lane) queue.lane = undefined;
  }

  // Why a waiting intent ends now: its own deadline, or the age bound (CLIENT-SPEC §6).
  private expiry({record}: Item, now: number): 'Deadline' | 'QueueAge' | undefined {
    if (record.deadlineMs !== undefined && now >= record.at + record.deadlineMs) return 'Deadline';
    if (now >= record.at + this.host.ageMs) return 'QueueAge';
  }
  private waiting(item: Item): boolean {
    return item.durable && !item.lane && item.local === undefined && !item.record.retained;
  }
  // Ends every waiting intent whose deadline or age has passed, in one write.
  async sweep(): Promise<void> {
    const now = this.host.clock.now(), ended: Array<[Item, RetainedOutcome]> = [], late: Item[] = [];
    for (const queue of this.held) for (const item of queue.items) {
      const why = this.expiry(item, now);
      if (why && this.waiting(item)) ended.push([item, refusal(why)]);
      else if (why === 'Deadline' && !item.record.retained && item.durable) late.push(item);
    }
    await this.finish(ended);
    for (const item of late) await this.host.expired(item);
    this.arm();
  }
  private arm(): void {
    if (this.timer !== undefined) this.host.clock.clear(this.timer);
    this.timer = undefined;
    let next = Infinity;
    for (const queue of this.held) for (const item of queue.items) {
      const {record, call} = item, waiting = this.waiting(item);
      if (record.deadlineMs !== undefined && (waiting || call.resolve !== silent)) next = Math.min(next, record.at + record.deadlineMs);
      if (waiting) next = Math.min(next, record.at + this.host.ageMs);
    }
    if (next === Infinity || this.stopped) return;
    const wait = Math.min(timerMax, Math.max(0, next - this.host.clock.now()));
    this.timer = this.host.clock.set(() => { void this.host.enqueue(() => this.sweep()).catch(silent); }, wait);
  }

  private detach(item: Item, error: unknown, outcome?: Outcome<Uint8Array>): void {
    const {call} = item;
    if (outcome) call.resolve(outcome); else call.reject(error);
    call.resolve = call.reject = silent;
  }
  // The session ended. Every intent stays stored. A caller whose intent holds a stream position
  // gets that lane's outcome from the session, one whose single send left may have run, and one
  // that still waits is refused with `error`.
  detachAll(error: unknown): void {
    for (const item of this.byIntent.values()) {
      // An intent whose submission write is still running is refused by that write.
      if (item.record.retained || item.lane || !item.durable) continue;
      if (item.local !== undefined || item.record.sent) this.detach(item, undefined, unknown);
      else this.detach(item, error);
    }
  }
  // A caller whose deadline passes after the send stops waiting. The queue still waits.
  unwait(item: Item): void { this.detach(item, undefined, unknown); }
  // The clock time at which a stored intent's own deadline ends, when the host gave one.
  deadlineAt(call: Waiter | undefined): number | undefined {
    const record = this.item(call)?.record;
    return record?.deadlineMs === undefined ? undefined : record.at + record.deadlineMs;
  }

  // A signal aborted: before dispatch the intent is withdrawn and nothing is retained.
  private async withdraw(item: Item, reason: unknown): Promise<void> {
    if (this.byIntent.get(item.record.intent) !== item || item.record.retained) return;
    if (!item.durable) item.withdrawn = true;
    else if (!this.waiting(item)) { this.detach(item, reason); return; }
    else if (!await this.host.locked(() => this.host.patch({}, {[item.key]: null}))) return;
    this.forget(item);
    this.host.reduce({tag: 'Forget', intents: [item.record.intent]});
    this.host.withdrawn();
    this.detach(item, reason);
    this.host.pump();
  }
  private forget(item: Item): void {
    const {queue} = item, at = queue.items.indexOf(item);
    if (at >= 0) queue.items.splice(at, 1);
    item.lane = undefined;
    if (!item.record.retained) {
      this.byKey.delete(item.key);
      this.byIntent.delete(item.record.intent);
    }
    if (queue.items.length > 0) return;
    queue.lane = undefined;
    // A queue with no record left returns its lease, and its key names a new queue next time.
    for (const other of this.byIntent.values()) if (other.queue === queue) return;
    this.held.delete(queue);
    for (const [key, own] of this.own) if (own === queue) this.own.delete(key);
    void queue.lease?.release();
  }

  // The record edit that settles one intent with its Fate: a returned `Ok` deletes it, and
  // every other outcome retains it with that outcome. `applied` runs after the write.
  settle(key: string | undefined, outcome: Outcome<Uint8Array> | RetainedOutcome, deliveryVersion?: bigint): Settlement {
    const item = this.byKey.get(key ?? '');
    if (!item || item.record.retained || outcome.tag === 'Abandoned' || outcome.tag === 'InDoubt') return nothing;
    const success = outcome.tag === 'Returned' && !this.returnedError(item, outcome.value);
    const record = success ? null : {...item.record, retained: {outcome, ...(deliveryVersion !== undefined && {deliveryVersion})}};
    return {edits: {[item.key]: record}, applied: () => {
      if (record) {
        item.record = record;
        this.host.reduce({tag: 'IntentPhases', updates: [{intent: record.intent, phase: {tag: 'Retained', value: fateOutcome(record.retained)}}]});
      }
      item.local = undefined;
      this.forget(item);
      this.arm();
    }};
  }
  private returnedError({call, record}: Item, bytes: Uint8Array): boolean {
    return call.failed ? call.failed(bytes) : this.host.returnedError?.(record.want, bytes) ?? false;
  }
  // Settles intents that hold no stream position, in one write, and publishes their Fates.
  async finish(ended: ReadonlyArray<readonly [Item, Outcome<Uint8Array> | RetainedOutcome, bigint?]>): Promise<void> {
    const settled = ended.map(([item, outcome, version]) => ({item, outcome, version, settlement: this.settle(item.key, outcome, version)}))
      .filter(({settlement}) => settlement !== nothing);
    if (settled.length === 0) return;
    const edits: QueueEdits = Object.assign({}, ...settled.map(({settlement}) => settlement.edits));
    if (!await this.host.locked(() => this.host.patch({}, edits))) { this.stopped = true; return; }
    for (const {item, outcome, version, settlement} of settled) {
      settlement.applied();
      const fate: Fate = item.record.retained ? fateOf(item.record)
        : {intent: item.record.intent, outcome: outcome as Outcome<Uint8Array>, ...(version !== undefined && {deliveryVersion: version})};
      this.host.record({call: item.call, fate});
    }
    this.host.pump();
  }
  // Ends one intent that holds no stream position, with a local refusal or the Place's answer.
  refuse(call: QueuedCall, why: string | Outcome<Uint8Array> | RetainedOutcome, deliveryVersion?: bigint): Promise<void> {
    const item = this.item(call);
    if (item) item.local = undefined;
    return item ? this.finish([[item, typeof why === 'string' ? refusal(why) : why, deliveryVersion]]) : Promise.resolve();
  }

  // Marks the one send of each unrecovered head before its LocalItem leaves.
  async sending(calls: readonly QueuedCall[]): Promise<boolean> {
    const items = calls.map(call => this.item(call)).filter(item => item !== undefined);
    if (items.length === 0) return true;
    const edits = Object.fromEntries(items.map(item => [item.key, {...item.record, sent: true as const}]));
    if (!await this.host.patch({}, edits)) return false;
    for (const item of items) item.record = edits[item.key];
    return true;
  }
  // The reply to a LocalItem was lost with its connection.
  lost(call: QueuedCall): void {
    const item = this.item(call);
    if (!item) return;
    item.local = undefined;
    void this.host.enqueue(() => this.finish([[item, unknown]])).catch(silent);
  }

  // Unbound intents take the Caller of the first Welcome in the write that records it.
  bind(caller: Caller): Settlement {
    const edits: Record<string, Stored> = {};
    for (const item of this.byIntent.values()) if (item.record.caller === null) edits[item.key] = {...item.record, caller};
    return {edits, applied: () => { for (const [key, record] of Object.entries(edits)) this.byKey.get(key)!.record = record; }};
  }
  // One anonymous Caller replaced another: each waiting intent moves to the new Caller and
  // each dispatched, unsettled intent ends LocallyUnknown.
  move(caller: Caller): Settlement {
    const edits: Record<string, Stored> = {}, ended: Settlement[] = [];
    for (const item of this.byIntent.values()) {
      if (item.record.retained || this.waiting(item) || !item.durable) edits[item.key] = {...item.record, caller};
      else {
        const settlement = this.settle(item.key, unknown);
        edits[item.key] = {...settlement.edits[item.key]!, caller};
        ended.push(settlement);
      }
    }
    return {edits, applied: () => {
      for (const {applied} of ended) applied();
      for (const [key, record] of Object.entries(edits)) {
        const item = this.byKey.get(key)!;
        item.record = item.record.retained ? {...item.record, caller} : record;
      }
    }};
  }
  // The session's Caller changed: this client stops serving the queues it held. Their records
  // stay in storage untouched for a later session of that Caller.
  async release(error: unknown): Promise<void> {
    if (this.timer !== undefined) this.host.clock.clear(this.timer);
    this.timer = undefined;
    this.detachAll(error);
    for (const item of this.byIntent.values()) {
      if (!item.durable && !item.record.retained) this.detach(item, error);
      item.withdrawn = true;
    }
    const held = [...this.held];
    this.held.clear(); this.own.clear(); this.byKey.clear(); this.byIntent.clear();
    for (const {lease} of held) await lease?.release();
  }
  close(): Promise<void> { this.stopped = true; return this.release(new ClientError('Closed')); }

  // Deletes a retained intent in one write.
  async acknowledge(intent: bigint): Promise<void> {
    const item = this.byIntent.get(intent);
    if (!item?.record.retained) throw new ClientError('NotRetained');
    if (!await this.host.locked(() => this.host.patch({}, {[item.key]: null}))) throw new ClientError('Fenced');
    this.byKey.delete(item.key);
    this.byIntent.delete(intent);
    this.forget(item);
    this.host.reduce({tag: 'Host', value: {tag: 'Acknowledge', value: intentBytes(intent)}});
  }
}
