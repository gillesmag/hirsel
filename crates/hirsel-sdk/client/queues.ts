import {empty, Fifo} from './fifo.js';
import {Deadlines} from './deadlines.js';
import {defaultClock, type Clock} from './browser.js';
import {ClientError} from './client-api.js';
import type {KernelEvent, Transition} from './kernel.js';
import {deadlineRefused, unrecovered, type Binding, type Lane, type QueuedCall, type Waiter} from './lanes.js';
import type {Outcome} from './outcome.js';
import {queueKey, queueLock, randomGeneration, sameCaller, type Caller, type Installation, type InstallationScope,
  type Lease, type MemorySlot, type QueueEdits, type RetainedOutcome, type Storage, type Stored, type StreamEdits} from './persistence.js';
import type {Want} from './protocol/frame.js';
import type {FateOutcome, IntentPhase, PendingIntent} from './protocol/step.js';
import type {Fate} from './publication.js';
import {intentBytes} from './publication-driver.js';

// One stored intent this client holds, waiting, dispatched or retained.
export interface Item {
  record: Stored; readonly key: string; readonly queue: Queue; readonly call: QueuedCall;
  // The submission write has committed. Nothing is dispatched before it.
  slotIndex?: number; inFlight?: bigint; durable: boolean; withdrawn?: true;
  // The lane whose stream position the intent is bound to, or the LocalItem id of its one send.
  lane?: Lane; local?: bigint;
  // Direct slot handle in un-overridden MemoryStorage.
  memorySlot?: MemorySlot;
}
class QueueItem implements Item {
  private keyCache?: string;
  slotIndex?: number;
  inFlight?: bigint;
  withdrawn?: true;
  lane?: Lane;
  local?: bigint;
  memorySlot?: MemorySlot;
  constructor(public record: Stored, readonly queue: Queue, readonly call: QueuedCall, public durable: boolean, key?: string) {
    if (key !== undefined) this.keyCache = key;
  }
  get key(): string { return this.keyCache ??= queueKey(this.record.queue, this.record.order); }
}
// A queue this client owns or has adopted (CLIENT-SPEC §6 "Queues"). `items` are its unsettled
// intents in order. `lane` is the stream it keeps while it holds one.
export interface Queue { readonly token: bigint; stream?: string; bytes?: Uint8Array; lease?: Lease; readonly items: Fifo<Item>; records: number; ownKey?: string; lane?: Lane; claim?: unknown }
export interface Settlement { readonly edits: QueueEdits; applied(): void }
export interface Adopted { readonly edits: QueueEdits; readonly restore: PendingIntent[]; readonly fates: Fate[] }

interface Host {
  readonly storage: Storage; readonly scope: InstallationScope; readonly clock: Clock; readonly ageMs: number;
  caller(): Caller | null;
  bindingFor(want: Want): Binding | undefined;
  returnedError?: (want: Want, bytes: Uint8Array) => boolean;
  // Runs under the installation lock.
  locked<T>(fn: () => T | Promise<T>): T | Promise<T>;
  // One atomic write. False when the installation was fenced.
  patch(streams: StreamEdits, queue: QueueEdits): true | Promise<boolean>;
  admitMemory(records: readonly Stored[], slots: (MemorySlot | undefined)[], count?: number): true | undefined;
  admitMemoryLocked(records: readonly Stored[], slots: (MemorySlot | undefined)[], count: number): true | undefined;
  admitMemoryOneLocked(record: Stored): MemorySlot | undefined;
  noteSent?(intent: bigint, position: bigint, row?: PendingIntent): void;
  reduce(event: KernelEvent): Transition;
  record(delivery: {fate: Fate; call?: Waiter}): void;
  recordOrdered(call: Waiter, intent: bigint, outcome: Outcome<Uint8Array>, deliveryVersion: bigint): void;
  // A waiting intent left the queue with no Fate.
  withdrawn(): void;
  enqueue(fn: () => void | Promise<void>): Promise<void>;
  enqueueVoid(fn: () => void | Promise<void>): void;
  // The own deadline of a dispatched, unsettled intent passed.
  expired(item: Item): Promise<void>;
  timeout(call: QueuedCall): Promise<void>;
  pump(): void;
  leaseLost(): Promise<void>;
}

const silent = () => {};
const unknown: {tag: 'LocallyUnknown'} = {tag: 'LocallyUnknown'};
const refusal = (value: string): RetainedOutcome => ({tag: 'LocalRefusal', value});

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
  private readonly heldList: Queue[] = [];
  private defaultQueue?: Queue;
  private readonly byKey = new Map<string, Item>();
  private readonly byIntent = new Map<bigint, Item>();
  private hasSingleIntent = false;
  private singleIntentKey = -1n;
  private singleIntentItem?: Item;
  private readonly scratchActive: Item[] = [];
  private readonly scratchRecords: Stored[] = [];
  private readonly scratchSlots: (MemorySlot | undefined)[] = [];
  private readonly storeQueues: (Queue | undefined)[] = [];
  private readonly storeItems: (Item[] | undefined)[] = [];
  private storeHead = 0;
  private storeTail = 0;
  private spareItems?: Item[];
  private submitQueue?: Queue;
  private submitItems?: Item[];
  private submitReceipt?: Promise<void>;
  private readonly isDefaultClock: boolean;
  readonly deadlines: Deadlines;

  constructor(private readonly host: Host) {
    this.isDefaultClock = host.clock === defaultClock;
    this.deadlines = new Deadlines(host.clock, () => { host.enqueueVoid(() => this.sweep()); });
  }

  private addHeld(queue: Queue): void {
    if (!this.held.has(queue)) {
      this.held.add(queue);
      this.heldList.push(queue);
    }
  }

  private removeHeld(queue: Queue): void {
    if (this.held.delete(queue)) {
      const idx = this.heldList.indexOf(queue);
      if (idx >= 0) {
        const last = this.heldList.pop()!;
        if (idx < this.heldList.length) this.heldList[idx] = last;
      }
    }
  }

  owned(): readonly Queue[] { return this.heldList; }

  // A numbered queue can pipeline its durable submissions. A once-only head
  // serializes the queue until its Fate is published.
  get width(): number {
    const list = this.heldList;
    const len = list.length;
    if (len === 1) {
      const {items} = list[0];
      const head = items.first;
      return head?.durable ? (unrecovered(head.record.want) ? 1 : items.size) : 0;
    }
    let active = 0;
    for (let i = 0; i < len; i++) {
      const {items} = list[i];
      const head = items.first;
      if (head?.durable) active += unrecovered(head.record.want) ? 1 : items.size;
    }
    return active;
  }

  // The token of the queue the host names `key`, minted at its first intent.
  tokenBytes(key: string): Uint8Array {
    if (key === '') {
      let queue = this.defaultQueue;
      if (!queue) {
        queue = {token: randomGeneration(), items: new Fifo<Item>(), records: 0, ownKey: ''};
        this.defaultQueue = queue;
        this.own.set('', queue);
        this.addHeld(queue);
      }
      return queue.bytes ??= intentBytes(queue.token);
    }
    let queue = this.own.get(key);
    if (!queue) {
      this.own.set(key, queue = {token: randomGeneration(), items: new Fifo<Item>(), records: 0, ownKey: key});
      this.addHeld(queue);
    }
    return queue.bytes ??= intentBytes(queue.token);
  }

  private readonly drainStore = (): void | Promise<void> => {
    const i = this.storeHead++;
    const queue = this.storeQueues[i]!, items = this.storeItems[i]!;
    this.storeQueues[i] = undefined;
    this.storeItems[i] = undefined;
    if (this.storeHead === this.storeTail) this.storeHead = this.storeTail = 0;
    return this.store(queue, items);
  };

  private addIntent(intent: bigint, item: Item): void {
    if (!this.hasSingleIntent && this.byIntent.size === 0) {
      this.hasSingleIntent = true;
      this.singleIntentKey = intent;
      this.singleIntentItem = item;
      return;
    }
    if (this.hasSingleIntent) {
      this.hasSingleIntent = false;
      this.byIntent.set(this.singleIntentKey, this.singleIntentItem!);
      this.singleIntentItem = undefined;
    }
    this.byIntent.set(intent, item);
  }
  private getIntent(intent: bigint): Item | undefined {
    return this.hasSingleIntent ? (this.singleIntentKey === intent ? this.singleIntentItem : undefined) : this.byIntent.get(intent);
  }
  private deleteIntent(intent: bigint): boolean {
    if (this.hasSingleIntent) {
      if (this.singleIntentKey !== intent) return false;
      this.hasSingleIntent = false;
      this.singleIntentItem = undefined;
      return true;
    }
    return this.byIntent.delete(intent);
  }
  private allIntents(): Iterable<Item> {
    return this.hasSingleIntent ? [this.singleIntentItem!] : this.byIntent.values();
  }

  // Stores an intent the kernel accepted. `stored` settles when its record is durable.
  submit(call: QueuedCall, key: string, order: bigint, deadlineMs: number | undefined, signal: AbortSignal | undefined): Promise<void> {
    const queue = key === '' ? this.defaultQueue! : this.own.get(key)!;
    const at = this.isDefaultClock ? Date.now() : Math.max(0, Math.floor(this.host.clock.now()));
    const record: Stored = deadlineMs === undefined
      ? {queue: queue.token, key, order, intent: call.intent, caller: this.host.caller(), want: call.want, args: call.args, at}
      : {queue: queue.token, key, order, intent: call.intent, caller: this.host.caller(), want: call.want, args: call.args, at, deadlineMs};
    const item = new QueueItem(record, queue, call, false);
    call.queueItem = item;
    queue.records++;
    queue.items.add(item);
    this.addIntent(record.intent, item);
    if (signal) {
      const abort = () => { this.host.enqueueVoid(() => this.withdraw(item, signal.reason)); };
      signal.addEventListener('abort', abort, {once: true});
      const {resolve, reject} = call;
      call.resolve = outcome => { signal.removeEventListener('abort', abort); resolve.call(call, outcome); };
      call.reject = error => { signal.removeEventListener('abort', abort); reject(error); };
    }
    if (this.submitQueue === queue) {
      this.submitItems!.push(item);
      return this.submitReceipt!;
    }
    const items = this.spareItems ?? [];
    this.spareItems = undefined;
    items[0] = item;
    const tail = this.storeTail++;
    this.storeQueues[tail] = queue;
    this.storeItems[tail] = items;
    const receipt = this.host.enqueue(this.drainStore);
    this.submitQueue = queue; this.submitItems = items; this.submitReceipt = receipt;
    return receipt;
  }

  // A queued host operation is an ordering boundary between submission writes.
  sealSubmissions(): void { this.submitQueue = undefined; this.submitItems = undefined; this.submitReceipt = undefined; }

  private finishStore(queue: Queue, items: Item[], ok: boolean): void {
    if (!ok) throw new ClientError('Fenced');
    for (let i = 0; i < items.length; i++) {
      const item = items[i];
      if (!item.withdrawn) {
        item.durable = true;
        this.schedule(item);
      }
    }
    const head = queue.items.first;
    if (head && this.waiting(head)) this.host.pump();
  }

  private failStore(items: Item[], error: unknown): never {
    for (let i = 0; i < items.length; i++) if (!items[i].durable) this.detach(items[i], error);
    throw error;
  }

  private writeItems(items: Item[]): true | Promise<boolean> {
    const active = this.scratchActive, records = this.scratchRecords, slots = this.scratchSlots;
    let count = 0;
    for (let i = 0; i < items.length; i++) {
      const item = items[i];
      if (!item.withdrawn) {
        active[count] = item;
        records[count] = item.record;
        slots[count] = undefined;
        count++;
      }
    }
    try {
      if (this.host.admitMemory(records, slots, count) === true) {
        for (let i = 0; i < count; i++) active[i].memorySlot = slots[i];
        return true;
      }
      const writes: Record<string, Stored> = Object.create(null);
      for (let i = 0; i < count; i++) writes[active[i].key] = records[i];
      return this.host.patch({}, writes);
    } finally {
      empty(active); empty(records); empty(slots);
    }
  }

  private store(queue: Queue, items: Item[]): void | Promise<void> {
    if (this.submitItems === items) this.sealSubmissions();
    if (items.length === 1) {
      const item = items[0];
      if (item.withdrawn) {
        empty(items);
        this.spareItems = items;
        return;
      }
      if (queue.lease) {
        let slot: MemorySlot | undefined;
        try {
          slot = this.host.admitMemoryOneLocked(item.record);
        } catch (error) {
          this.failStore(items, error);
        }
        if (slot !== undefined) {
          item.memorySlot = slot;
          item.durable = true;
          this.schedule(item);
          const head = queue.items.first;
          if (head && this.waiting(head)) this.host.pump();
          empty(items);
          this.spareItems = items;
          return;
        }
      }
    } else {
      let count = 0;
      const active = this.scratchActive, records = this.scratchRecords, slots = this.scratchSlots;
      for (let i = 0; i < items.length; i++) {
        const item = items[i];
        if (!item.withdrawn) {
          active[count] = item;
          records[count] = item.record;
          slots[count] = undefined;
          count++;
        }
      }
      if (count === 0) {
        empty(items);
        this.spareItems = items;
        return;
      }
      if (queue.lease) {
        let admitted = false;
        try {
          if (this.host.admitMemoryLocked(records, slots, count) === true) {
            for (let i = 0; i < count; i++) active[i].memorySlot = slots[i];
            admitted = true;
          }
        } catch (error) {
          empty(active); empty(records); empty(slots);
          this.failStore(items, error);
        } finally {
          empty(active); empty(records); empty(slots);
        }
        if (admitted) {
          this.finishStore(queue, items, true);
          empty(items);
          this.spareItems = items;
          return;
        }
      } else {
        empty(active); empty(records); empty(slots);
      }
    }
    try {
      const committed = this.host.locked(() => queue.lease ? this.writeItems(items) : this.lease(queue).then(lease => {
        queue.lease = lease;
        return this.writeItems(items);
      }));
      if (committed === true) { this.finishStore(queue, items, true); return; }
      if (committed === false) { this.finishStore(queue, items, false); return; }
      return committed.then(ok => this.finishStore(queue, items, ok), error => this.failStore(items, error));
    } catch (error) { this.failStore(items, error); }
  }

  private async lease(queue: Queue): Promise<Lease> {
    const lease = await this.host.storage.lock(queueLock(this.host.scope, queue.token), false);
    if (!lease) throw new ClientError('StorageUnavailable');
    this.watch(queue, lease);
    return lease;
  }
  private watch(queue: Queue, lease: Lease): void {
    void lease.lost.then(() => { if (this.held.has(queue) && queue.lease === lease) {
      queue.lease = undefined;
      this.host.enqueueVoid(() => this.host.leaseLost());
    } });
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
      const owed = records.find(record => record.delivery)?.delivery;
      const stream = owed?.stream ?? state.directory.find(name => state.streams[name]?.ordered?.token === token && !state.streams[name].retired);
      const queue: Queue = {token, stream, lease, items: new Fifo<Item>(), records: 0};
      this.addHeld(queue);
      this.watch(queue, lease);
      records.sort((a, b) => a.order < b.order ? -1 : 1);
      for (let record of records) {
        const key = queueKey(token, record.order);
        if (record.caller === null && state.caller !== null) record = edits[key] = {...record, caller: state.caller};
        const binding = this.host.bindingFor(record.want);
        const call: QueuedCall = {want: record.want, args: record.args, intent: record.intent, order: record.order,
          binding, queue: key, resolve: silent, reject: silent};
        const item = new QueueItem(record, queue, call, true, key);
        call.queueItem = item;
        queue.records++;
        this.byKey.set(key, item);
        this.addIntent(record.intent, item);
        if (record.delivery || !record.retained) { queue.items.add(item); this.schedule(item); }
        restore.push(this.pendingIntent(item, record.position ?? state.streams[bound.get(key) ?? '']?.pending?.p));
      }
    }
    return {edits, restore, fates};
  }
  private pendingIntent({record}: Item, p?: bigint): PendingIntent {
    const phase: IntentPhase = !record.delivery && record.retained ? {tag: 'Retained', value: fateOutcome(record.retained)}
      : p !== undefined ? {tag: 'Persisted', value: p} : {tag: 'Queued'};
    return {intent: intentBytes(record.intent), queue: intentBytes(record.queue), order: record.order, entry: record.want,
      arguments: record.args, phase};
  }
  dispatchedOne(item: Item): void {
    const noteSent = this.host.noteSent, {record} = item;
    if (noteSent) {
      if (record.position !== undefined) noteSent(record.intent, record.position, item.call.pendingRow);
      this.schedule(item);
      return;
    }
    this.dispatched([item], 1);
  }
  dispatched(items: readonly Item[], count = items.length): void {
    const noteSent = this.host.noteSent;
    if (noteSent) {
      for (let i = 0; i < count; i++) {
        const item = items[i], {record} = item;
        if (record.position !== undefined) noteSent(record.intent, record.position, item.call.pendingRow);
        this.schedule(item);
      }
      return;
    }
    const updates: Array<{intent: bigint; phase: IntentPhase}> = [];
    for (let i = 0; i < count; i++) {
      const {record} = items[i];
      if (record.position !== undefined) updates.push({intent: record.intent, phase: {tag: 'Sent', value: record.position}});
    }
    this.host.reduce({tag: 'IntentPhases', updates});
    for (let i = 0; i < count; i++) this.schedule(items[i]);
  }
  // Attaches a recovered lane to the intent its position is bound to.
  attach(lane: Lane): boolean {
    const item = this.byKey.get(lane.record.pending?.queue ?? '');
    if (!item || item.record.retained) return false;
    item.lane = item.queue.lane = lane;
    lane.call = item.call;
    this.schedule(item);
    return true;
  }

  // The head of each queue that can be dispatched now.
  waitingCalls(calls?: Fifo<QueuedCall>): QueuedCall[] {
    const heads: QueuedCall[] = [];
    for (const {items} of this.held) {
      const head = items.first;
      if (head?.durable && !head.lane && head.local === undefined) heads.push(head.call);
    }
    calls?.appendTo(heads);
    return heads;
  }
  item(call: QueuedCall | Waiter | undefined): Item | undefined {
    const item = (call as QueuedCall | undefined)?.queueItem;
    return item?.call === call ? item : undefined;
  }
  selectLanes(calls: readonly QueuedCall[], lanes: ReadonlyMap<number, Lane>, selected: (Lane | undefined)[]): void {
    selected.length = calls.length;
    let pool: IterableIterator<Lane> | undefined, reserved: Set<Lane> | undefined;
    for (let i = 0; i < calls.length; i++) {
      const own = this.item(calls[i])?.queue.lane;
      if (own && !own.record.pending) { selected[i] = own; continue; }
      selected[i] = undefined;
      if (!pool) {
        pool = lanes.values();
        reserved = new Set();
        for (const queue of this.held) if (queue.lane) reserved.add(queue.lane);
      }
      for (let row = pool.next(); !row.done; row = pool.next()) {
        const lane = row.value;
        if (!lane.record.pending && !lane.call && !reserved!.has(lane)) { selected[i] = lane; break; }
      }
    }
  }
  bound(call: QueuedCall, lane: Lane): void {
    const item = this.item(call);
    if (item) {
      item.lane = item.queue.lane = lane;
      this.byKey.set(item.key, item);
      this.schedule(item);
    }
  }
  sent(item: Item, id: bigint): void {
    item.local = id;
    this.schedule(item);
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
    return item.durable && !item.lane && item.local === undefined && item.record.position === undefined && !item.record.sent && !item.record.retained;
  }
  private schedule(item: Item): void {
    const {call, record} = item;
    const waiting = this.waiting(item);
    const own = record.deadlineMs !== undefined && (waiting || call.resolve !== silent)
      ? record.at + record.deadlineMs : Infinity;
    this.deadlines.set(call, Math.min(own, waiting ? record.at + this.host.ageMs : Infinity));
  }
  // Ends every waiting intent whose deadline or age has passed, in one write.
  async sweep(): Promise<void> {
    const now = this.host.clock.now();
    const due = this.deadlines.take(now);
    due.sort((a, b) => a.order < b.order ? -1 : a.order > b.order ? 1 : 0);
    const ended: Array<[Item, RetainedOutcome]> = [], late: Item[] = [];
    for (const call of due) {
      const item = this.item(call);
      if (!item) { await this.host.timeout(call); continue; }
      const why = this.expiry(item, now);
      if (why && this.waiting(item)) ended.push([item, refusal(why)]);
      else if (why === 'Deadline' && !item.record.retained && item.durable) late.push(item);
    }
    if (ended.length) await this.finish(ended);
    for (const item of late) await this.host.expired(item);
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
    for (const item of this.allIntents()) {
      // An intent whose submission write is still running is refused by that write.
      if (item.record.retained || item.lane || !item.durable) continue;
      if (item.local !== undefined || item.record.sent || item.record.position !== undefined) this.detach(item, undefined, unknown);
      else this.detach(item, error);
    }
  }
  rejectDispatched(error: Error): void {
    for (const item of this.allIntents()) {
      if (!item.record.retained && (item.record.position !== undefined || item.record.sent)) this.detach(item, error);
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
    if (this.getIntent(item.record.intent) !== item || item.record.retained) return;
    if (!item.durable) item.withdrawn = true;
    else if (!this.waiting(item)) { this.detach(item, reason); return; }
    else if (!await this.host.locked(() => this.host.patch({}, {[item.key]: null}))) return;
    this.forget(item);
    this.host.reduce({tag: 'Forget', intents: [item.record.intent]});
    this.host.withdrawn();
    this.detach(item, reason);
    this.host.pump();
  }
  private forget(item: Item, remove = !item.record.retained): void {
    const {queue} = item;
    queue.items.delete(item);
    this.deadlines.remove(item.call);
    item.lane = undefined;
    if (remove) {
      if (this.byKey.size) this.byKey.delete(item.key);
      if (this.deleteIntent(item.record.intent)) queue.records--;
    }
    if (queue.items.first) return;
    queue.lane = undefined;
    if (queue.records !== 0 || (queue.stream && queue.ownKey !== undefined)) return;
    this.removeHeld(queue);
    if (queue.ownKey !== undefined) {
      this.own.delete(queue.ownKey);
      if (queue === this.defaultQueue) this.defaultQueue = undefined;
    }
    void queue.lease?.release();
  }

  // Stage all outcomes in the same patch. Only commit the in-memory items after storage succeeds.
  settle(edits: Record<string, Stored | null>, key: string | undefined, outcome: Outcome<Uint8Array> | RetainedOutcome,
    deliveryVersion?: bigint): Item | undefined {
    const item = key === undefined ? undefined : this.byKey.get(key);
    return this.settleItem(edits, item, outcome, deliveryVersion);
  }
  settleItem(edits: Record<string, Stored | null>, item: Item | undefined, outcome: Outcome<Uint8Array> | RetainedOutcome,
    deliveryVersion?: bigint): Item | undefined {
    const retained = item ? this.retainedFailure(item, outcome, deliveryVersion) : undefined;
    if (!item || retained === undefined) return;
    edits[item.key] = retained === null ? null : {...item.record, retained};
    return item;
  }
  retainedFailure(item: Item, outcome: Outcome<Uint8Array> | RetainedOutcome,
    deliveryVersion?: bigint): {readonly outcome: RetainedOutcome; readonly deliveryVersion?: bigint} | null | undefined {
    if (item.record.retained || outcome.tag === 'Abandoned' || outcome.tag === 'InDoubt') return undefined;
    const success = outcome.tag === 'Returned' && !this.returnedError(item, outcome.value);
    return success ? null : {outcome, ...(deliveryVersion !== undefined && {deliveryVersion})};
  }
  present(items: readonly Item[], count = items.length): void {
    let updates: Array<{intent: bigint; phase: IntentPhase}> | undefined;
    for (let i = 0; i < count; i++) {
      const {record} = items[i];
      if (record.retained) {
        (updates ??= []).push({intent: record.intent, phase: {tag: 'Retained', value: fateOutcome(record.retained)}});
      }
    }
    if (updates) this.host.reduce({tag: 'IntentPhases', updates});
  }
  applySettlement(item: Item, edits: QueueEdits): void {
    const record = edits[item.key];
    if (record) {
      item.record = record;
      this.host.reduce({tag: 'IntentPhases', updates: [{intent: record.intent, phase: {tag: 'Retained', value: fateOutcome(record.retained!)}}]});
    }
    item.local = undefined;
    this.forget(item);
  }
  applyMemorySettlement(item: Item, retained: Stored['retained']): void {
    if (retained) {
      this.host.reduce({tag: 'IntentPhases', updates: [{intent: item.record.intent, phase: {tag: 'Retained', value: fateOutcome(retained)}}]});
    }
    item.local = undefined;
    this.forget(item);
  }
  private returnedError({call, record}: Item, bytes: Uint8Array): boolean {
    return call.failed ? call.failed(bytes) : this.host.returnedError?.(record.want, bytes) ?? false;
  }
  publish(item: Item, outcome: Outcome<Uint8Array>, deliveryVersion: bigint): void {
    this.host.recordOrdered(item.call, item.record.intent, outcome, deliveryVersion);
  }
  // Settles intents that hold no stream position, in one write, and publishes their Fates.
  async finish(ended: ReadonlyArray<readonly [Item, Outcome<Uint8Array> | RetainedOutcome, bigint?]>): Promise<void> {
    const edits: Record<string, Stored | null> = Object.create(null);
    const settled = ended.filter(([item, outcome, version]) => this.settleItem(edits, item, outcome, version));
    if (settled.length === 0 || !await this.host.locked(() => this.host.patch({}, edits))) return;
    for (const [item, outcome, version] of settled) {
      this.applySettlement(item, edits);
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
    this.host.enqueueVoid(() => this.finish([[item, unknown]]));
  }

  // Unbound intents take the Caller of the first Welcome in the write that records it.
  bind(caller: Caller): Settlement {
    const edits: Record<string, Stored> = {};
    const updated: Array<[Item, Stored]> = [];
    for (const item of this.allIntents()) if (item.record.caller === null) {
      const record = edits[item.key] = {...item.record, caller};
      updated.push([item, record]);
    }
    return {edits, applied: () => { for (const [item, record] of updated) item.record = record; }};
  }
  // One anonymous Caller replaced another: each waiting intent moves to the new Caller and
  // each dispatched, unsettled intent ends LocallyUnknown.
  move(caller: Caller): Settlement {
    const edits: Record<string, Stored> = {}, ended: Item[] = [], updated: Array<[Item, Stored]> = [];
    for (const item of this.allIntents()) {
      if (item.record.retained || this.waiting(item) || !item.durable) {
        const record = edits[item.key] = {...item.record, caller};
        updated.push([item, record]);
      } else {
        this.settleItem(edits, item, unknown);
        const record = edits[item.key] = {...edits[item.key], caller};
        updated.push([item, record]);
        ended.push(item);
      }
    }
    return {edits, applied: () => {
      for (const queue of this.held) queue.stream = undefined;
      for (const item of ended) {
        const ordered = item.record.position !== undefined || item.record.sent;
        this.applySettlement(item, edits);
        if (ordered) this.host.record({fate: {intent: item.record.intent, outcome: unknown}, call: item.call});
      }
      for (const [item, record] of updated) {
        item.record = item.record.retained ? {...item.record, caller} : record;
      }
    }};
  }
  // The session's Caller changed: this client stops serving the queues it held. Their records
  // stay in storage untouched for a later session of that Caller.
  async release(error: unknown): Promise<void> {
    this.deadlines.clear();
    this.detachAll(error);
    for (const item of this.allIntents()) {
      if (!item.durable && !item.record.retained) this.detach(item, error);
      item.withdrawn = true;
    }
    const held = [...this.held];
    this.held.clear(); this.heldList.length = 0; this.defaultQueue = undefined; this.own.clear(); this.byKey.clear();
    this.byIntent.clear(); this.hasSingleIntent = false; this.singleIntentItem = undefined;
    for (const {lease} of held) await lease?.release();
  }
  close(): Promise<void> { return this.release(new ClientError('Closed')); }

  // Deletes a retained intent in one write.
  async acknowledge(intent: bigint): Promise<void> {
    const item = this.getIntent(intent);
    if (!item?.record.retained) throw new ClientError('NotRetained');
    if (!await this.host.locked(() => this.host.patch({}, {[item.key]: null}))) throw new ClientError('Fenced');
    this.forget(item, true);
    this.host.reduce({tag: 'Host', value: {tag: 'Acknowledge', value: intentBytes(intent)}});
  }
}
