import { empty, Fifo } from './fifo.js';
import { Deadlines } from './deadlines.js';
/**
 * @import {Clock} from './browser.js'
 */
import { defaultClock } from './browser.js';
import { ClientError } from './client-api.js';
/**
 * @import {KernelEvent, Transition} from './kernel.js'
 */
/**
 * @import {Binding, Lane, QueuedCall, Waiter} from './lanes.js'
 */
import { deadlineRefused, unrecovered } from './lanes.js';
/**
 * @import {Outcome} from './outcome.js'
 */
/**
 * @import {Caller, Installation, InstallationScope, Lease, MemorySlot, QueueEdits, RetainedOutcome, Storage, Stored, StreamEdits} from './persistence.js'
 */
import { queueKey, queueLock, randomGeneration, sameCaller } from './persistence.js';
/**
 * @import {Want} from './protocol/frame.js'
 */
/**
 * @import {FateOutcome, IntentPhase, PendingIntent} from './protocol/step.js'
 */
/**
 * @import {Fate} from './publication.js'
 */
import { intentBytes } from './publication-driver.js';
/**
 * @typedef {{ record: Stored; readonly key: string; readonly queue: Queue; readonly call: QueuedCall; slotIndex?: number; inFlight?: bigint; durable: boolean; withdrawn?: true; lane?: Lane; local?: bigint; memorySlot?: MemorySlot }} Item
 */
/**
 * @implements {Item}
 */
class QueueItem {
    record;
    queue;
    call;
    durable;
    /**
     * @type {(string) | undefined}
     */
    keyCache;
    /**
     * @type {(number) | undefined}
     */
    slotIndex;
    /**
     * @type {(bigint) | undefined}
     */
    inFlight;
    /**
     * @type {(true) | undefined}
     */
    withdrawn;
    /**
     * @type {(Lane) | undefined}
     */
    lane;
    /**
     * @type {(bigint) | undefined}
     */
    local;
    /**
     * @type {(MemorySlot) | undefined}
     */
    memorySlot;
    /**
     * @param {Stored} record
     * @param {Queue} queue
     * @param {QueuedCall} call
     * @param {boolean} durable
     * @param {string} [key]
     */
    constructor(record, queue, call, durable, key) {
        this.record = record;
        this.queue = queue;
        this.call = call;
        this.durable = durable;
        if (key !== undefined)
            this.keyCache = key;
    }
    /**
     * @returns {string}
     */
    get key() { return this.keyCache ??= queueKey(this.record.queue, this.record.order); }
}
/**
 * @typedef {{ readonly token: bigint; stream?: string; bytes?: Uint8Array; lease?: Lease; readonly items: Fifo<Item>; records: number; ownKey?: string; lane?: Lane; claim?: unknown }} Queue
 */
/**
 * @typedef {{ readonly edits: QueueEdits; applied(): void }} Settlement
 */
/**
 * @typedef {{ readonly edits: QueueEdits; readonly restore: PendingIntent[]; readonly fates: Fate[] }} Adopted
 */
/**
 * @typedef {{ readonly storage: Storage; readonly scope: InstallationScope; readonly clock: Clock; readonly ageMs: number; caller(): Caller | null; bindingFor(want: Want): Binding | undefined; returnedError?: (want: Want, bytes: Uint8Array) => boolean; locked<T>(fn: () => T | Promise<T>): T | Promise<T>; patch(streams: StreamEdits, queue: QueueEdits): true | Promise<boolean>; admitMemory(records: readonly Stored[], slots: (MemorySlot | undefined)[], count?: number): true | undefined; admitMemoryLocked(records: readonly Stored[], slots: (MemorySlot | undefined)[], count: number): true | undefined; admitMemoryOneLocked(record: Stored): MemorySlot | undefined; noteSent?(intent: bigint, position: bigint, row?: PendingIntent): void; reduce(event: KernelEvent): Transition; record(delivery: {fate: Fate; call?: Waiter}): void; recordOrdered(call: Waiter, intent: bigint, outcome: Outcome<Uint8Array>, deliveryVersion: bigint): void; withdrawn(): void; enqueue(fn: () => void | Promise<void>): Promise<void>; enqueueVoid(fn: () => void | Promise<void>): void; expired(item: Item): Promise<void>; timeout(call: QueuedCall): Promise<void>; pump(): void; leaseLost(): Promise<void> }} Host
 */
const silent = () => { };
/**
 * @type {{tag: 'LocallyUnknown'}}
 */
const unknown = { tag: 'LocallyUnknown' };
const refusal = (/**
 * @param {string} value
 * @returns {RetainedOutcome}
 */
(value) => ({ tag: 'LocalRefusal', value }));
/**
 * @param {NonNullable<Stored['retained']>} retained
 * @returns {FateOutcome}
 */
function fateOutcome(retained) {
    const { outcome, deliveryVersion } = retained;
    return outcome.tag === 'LocallyUnknown' ? { tag: 'LocallyUnknown' }
        : outcome.tag === 'LocalRefusal' ? { tag: 'LocalRefusal', value: outcome.value }
            : deliveryVersion !== undefined ? { tag: 'Runner', values: [outcome, deliveryVersion] }
                : { tag: 'LocalRefusal', value: outcome.tag };
}
// A local refusal reads as the wire refusal nearest to it, and `localRefusal` names it.
/**
 * @param {Stored} record
 * @returns {Fate}
 */
function fateOf(record) {
    const { outcome, deliveryVersion } = (/**
     * @type {{ readonly outcome: RetainedOutcome; readonly deliveryVersion?: bigint; }}
     */
    (record.retained));
    if (outcome.tag !== 'LocalRefusal')
        return { intent: record.intent, outcome, ...(deliveryVersion !== undefined && { deliveryVersion }) };
    /**
     * @type {Outcome<Uint8Array>}
     */
    const visible = outcome.value === 'Deadline' || outcome.value === 'QueueAge' ? deadlineRefused
        : { tag: 'Refused', value: { tag: outcome.value === 'NoEntry' ? 'NoEntry' : 'Overloaded' } };
    return { intent: record.intent, outcome: visible, localRefusal: outcome.value };
}
export class Queues {
    host;
    own = (/**
     * @type {Map<string, Queue>}
     */
    (new Map()));
    held = (/**
     * @type {Set<Queue>}
     */
    (new Set()));
    /**
     * @type {Queue[]}
     */
    heldList = [];
    /**
     * @type {(Queue) | undefined}
     */
    defaultQueue;
    byKey = (/**
     * @type {Map<string, Item>}
     */
    (new Map()));
    byIntent = (/**
     * @type {Map<bigint, Item>}
     */
    (new Map()));
    hasSingleIntent = false;
    singleIntentKey = -1n;
    /**
     * @type {(Item) | undefined}
     */
    singleIntentItem;
    /**
     * @type {Item[]}
     */
    scratchActive = [];
    /**
     * @type {Stored[]}
     */
    scratchRecords = [];
    /**
     * @type {(MemorySlot | undefined)[]}
     */
    scratchSlots = [];
    /**
     * @type {(Queue | undefined)[]}
     */
    storeQueues = [];
    /**
     * @type {(Item[] | undefined)[]}
     */
    storeItems = [];
    storeHead = 0;
    storeTail = 0;
    /**
     * @type {(Item[]) | undefined}
     */
    spareItems;
    /**
     * @type {(Queue) | undefined}
     */
    submitQueue;
    /**
     * @type {(Item[]) | undefined}
     */
    submitItems;
    /**
     * @type {(Promise<void>) | undefined}
     */
    submitReceipt;
    /**
     * @type {boolean}
     */
    isDefaultClock;
    /**
     * @type {Deadlines}
     */
    deadlines;
    /**
     * @param {Host} host
     */
    constructor(host) {
        this.host = host;
        this.isDefaultClock = host.clock === defaultClock;
        this.deadlines = new Deadlines(host.clock, () => { host.enqueueVoid(() => this.sweep()); });
    }
    /**
     * @param {Queue} queue
     * @returns {void}
     */
    addHeld(queue) {
        if (!this.held.has(queue)) {
            this.held.add(queue);
            this.heldList.push(queue);
        }
    }
    /**
     * @param {Queue} queue
     * @returns {void}
     */
    removeHeld(queue) {
        if (this.held.delete(queue)) {
            const idx = this.heldList.indexOf(queue);
            if (idx >= 0) {
                const last = (/**
                 * @type {Queue}
                 */
                (this.heldList.pop()));
                if (idx < this.heldList.length)
                    this.heldList[idx] = last;
            }
        }
    }
    /**
     * @returns {readonly Queue[]}
     */
    owned() { return this.heldList; }
    // A numbered queue can pipeline its durable submissions. A once-only head
    // serializes the queue until its Fate is published.
    /**
     * @returns {number}
     */
    get width() {
        const list = this.heldList;
        const len = list.length;
        if (len === 1) {
            const { items } = list[0];
            const head = items.first;
            return head?.durable ? (unrecovered(head.record.want) ? 1 : items.size) : 0;
        }
        let active = 0;
        for (let i = 0; i < len; i++) {
            const { items } = list[i];
            const head = items.first;
            if (head?.durable)
                active += unrecovered(head.record.want) ? 1 : items.size;
        }
        return active;
    }
    // The token of the queue the host names `key`, minted at its first intent.
    /**
     * @param {string} key
     * @returns {Uint8Array}
     */
    tokenBytes(key) {
        if (key === '') {
            let queue = this.defaultQueue;
            if (!queue) {
                queue = { token: randomGeneration(), items: (/**
                     * @type {Fifo<Item>}
                     */
                    (new Fifo())), records: 0, ownKey: '' };
                this.defaultQueue = queue;
                this.own.set('', queue);
                this.addHeld(queue);
            }
            return queue.bytes ??= intentBytes(queue.token);
        }
        let queue = this.own.get(key);
        if (!queue) {
            this.own.set(key, queue = { token: randomGeneration(), items: (/**
                 * @type {Fifo<Item>}
                 */
                (new Fifo())), records: 0, ownKey: key });
            this.addHeld(queue);
        }
        return queue.bytes ??= intentBytes(queue.token);
    }
    drainStore = (/**
     * @returns {void | Promise<void>}
     */
    () => {
        const i = this.storeHead++;
        const queue = (/**
         * @type {Queue}
         */
        (this.storeQueues[i])), items = (/**
         * @type {Item[]}
         */
        (this.storeItems[i]));
        this.storeQueues[i] = undefined;
        this.storeItems[i] = undefined;
        if (this.storeHead === this.storeTail)
            this.storeHead = this.storeTail = 0;
        return this.store(queue, items);
    });
    /**
     * @param {bigint} intent
     * @param {Item} item
     * @returns {void}
     */
    addIntent(intent, item) {
        if (!this.hasSingleIntent && this.byIntent.size === 0) {
            this.hasSingleIntent = true;
            this.singleIntentKey = intent;
            this.singleIntentItem = item;
            return;
        }
        if (this.hasSingleIntent) {
            this.hasSingleIntent = false;
            this.byIntent.set(this.singleIntentKey, (/**
             * @type {Item}
             */
            (this.singleIntentItem)));
            this.singleIntentItem = undefined;
        }
        this.byIntent.set(intent, item);
    }
    /**
     * @param {bigint} intent
     * @returns {Item | undefined}
     */
    getIntent(intent) {
        return this.hasSingleIntent ? (this.singleIntentKey === intent ? this.singleIntentItem : undefined) : this.byIntent.get(intent);
    }
    /**
     * @param {bigint} intent
     * @returns {boolean}
     */
    deleteIntent(intent) {
        if (this.hasSingleIntent) {
            if (this.singleIntentKey !== intent)
                return false;
            this.hasSingleIntent = false;
            this.singleIntentItem = undefined;
            return true;
        }
        return this.byIntent.delete(intent);
    }
    /**
     * @returns {Iterable<Item>}
     */
    allIntents() {
        return this.hasSingleIntent ? [(/**
             * @type {Item}
             */
            (this.singleIntentItem))] : this.byIntent.values();
    }
    // Stores an intent the kernel accepted. `stored` settles when its record is durable.
    /**
     * @param {QueuedCall} call
     * @param {string} key
     * @param {bigint} order
     * @param {number | undefined} deadlineMs
     * @param {AbortSignal | undefined} signal
     * @returns {Promise<void>}
     */
    submit(call, key, order, deadlineMs, signal) {
        const queue = key === '' ? (/**
         * @type {Queue}
         */
        (this.defaultQueue)) : (/**
         * @type {Queue}
         */
        (this.own.get(key)));
        const at = this.isDefaultClock ? Date.now() : Math.max(0, Math.floor(this.host.clock.now()));
        /**
         * @type {Stored}
         */
        const record = deadlineMs === undefined
            ? { queue: queue.token, key, order, intent: call.intent, caller: this.host.caller(), want: call.want, args: call.args, at }
            : { queue: queue.token, key, order, intent: call.intent, caller: this.host.caller(), want: call.want, args: call.args, at, deadlineMs };
        const item = new QueueItem(record, queue, call, false);
        call.queueItem = item;
        queue.records++;
        queue.items.add(item);
        this.addIntent(record.intent, item);
        if (signal) {
            const abort = () => { this.host.enqueueVoid(() => this.withdraw(item, signal.reason)); };
            signal.addEventListener('abort', abort, { once: true });
            const { resolve, reject } = call;
            call.resolve = outcome => { signal.removeEventListener('abort', abort); resolve.call(call, outcome); };
            call.reject = error => { signal.removeEventListener('abort', abort); reject(error); };
        }
        if (this.submitQueue === queue) {
            (/**
             * @type {Item[]}
             */
            (this.submitItems)).push(item);
            return (/**
             * @type {Promise<void>}
             */
            (this.submitReceipt));
        }
        const items = this.spareItems ?? [];
        this.spareItems = undefined;
        items[0] = item;
        const tail = this.storeTail++;
        this.storeQueues[tail] = queue;
        this.storeItems[tail] = items;
        const receipt = this.host.enqueue(this.drainStore);
        this.submitQueue = queue;
        this.submitItems = items;
        this.submitReceipt = receipt;
        return receipt;
    }
    // A queued host operation is an ordering boundary between submission writes.
    /**
     * @returns {void}
     */
    sealSubmissions() { this.submitQueue = undefined; this.submitItems = undefined; this.submitReceipt = undefined; }
    /**
     * @param {Queue} queue
     * @param {Item[]} items
     * @param {boolean} ok
     * @returns {void}
     */
    finishStore(queue, items, ok) {
        if (!ok)
            throw new ClientError('Fenced');
        for (let i = 0; i < items.length; i++) {
            const item = items[i];
            if (!item.withdrawn) {
                item.durable = true;
                this.schedule(item);
            }
        }
        const head = queue.items.first;
        if (head && this.waiting(head))
            this.host.pump();
    }
    /**
     * @param {Item[]} items
     * @param {unknown} error
     * @returns {never}
     */
    failStore(items, error) {
        for (let i = 0; i < items.length; i++)
            if (!items[i].durable)
                this.detach(items[i], error);
        throw error;
    }
    /**
     * @param {Item[]} items
     * @returns {true | Promise<boolean>}
     */
    writeItems(items) {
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
                for (let i = 0; i < count; i++)
                    active[i].memorySlot = slots[i];
                return true;
            }
            /**
             * @type {Record<string, Stored>}
             */
            const writes = Object.create(null);
            for (let i = 0; i < count; i++)
                writes[active[i].key] = records[i];
            return this.host.patch({}, writes);
        }
        finally {
            empty(active);
            empty(records);
            empty(slots);
        }
    }
    /**
     * @param {Queue} queue
     * @param {Item[]} items
     * @returns {void | Promise<void>}
     */
    store(queue, items) {
        if (this.submitItems === items)
            this.sealSubmissions();
        if (items.length === 1) {
            const item = items[0];
            if (item.withdrawn) {
                empty(items);
                this.spareItems = items;
                return;
            }
            if (queue.lease) {
                /**
                 * @type {MemorySlot | undefined}
                 */
                let slot;
                try {
                    slot = this.host.admitMemoryOneLocked(item.record);
                }
                catch (error) {
                    this.failStore(items, error);
                }
                if (slot !== undefined) {
                    item.memorySlot = slot;
                    item.durable = true;
                    this.schedule(item);
                    const head = queue.items.first;
                    if (head && this.waiting(head))
                        this.host.pump();
                    empty(items);
                    this.spareItems = items;
                    return;
                }
            }
        }
        else {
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
                        for (let i = 0; i < count; i++)
                            active[i].memorySlot = slots[i];
                        admitted = true;
                    }
                }
                catch (error) {
                    empty(active);
                    empty(records);
                    empty(slots);
                    this.failStore(items, error);
                }
                finally {
                    empty(active);
                    empty(records);
                    empty(slots);
                }
                if (admitted) {
                    this.finishStore(queue, items, true);
                    empty(items);
                    this.spareItems = items;
                    return;
                }
            }
            else {
                empty(active);
                empty(records);
                empty(slots);
            }
        }
        try {
            const committed = this.host.locked(() => queue.lease ? this.writeItems(items) : this.lease(queue).then(lease => {
                queue.lease = lease;
                return this.writeItems(items);
            }));
            if (committed === true) {
                this.finishStore(queue, items, true);
                return;
            }
            if (committed === false) {
                this.finishStore(queue, items, false);
                return;
            }
            return committed.then(ok => this.finishStore(queue, items, ok), error => this.failStore(items, error));
        }
        catch (error) {
            this.failStore(items, error);
        }
    }
    /**
     * @param {Queue} queue
     * @returns {Promise<Lease>}
     */
    async lease(queue) {
        const lease = await this.host.storage.lock(queueLock(this.host.scope, queue.token), false);
        if (!lease)
            throw new ClientError('StorageUnavailable');
        this.watch(queue, lease);
        return lease;
    }
    /**
     * @param {Queue} queue
     * @param {Lease} lease
     * @returns {void}
     */
    watch(queue, lease) {
        void lease.lost.then(() => {
            if (this.held.has(queue) && queue.lease === lease) {
                queue.lease = undefined;
                this.host.enqueueVoid(() => this.host.leaseLost());
            }
        });
    }
    // Takes the lease of every queue of the last bound Caller whose owner holds none. `leased`
    // names the streams this client holds: a queue bound to a stream held elsewhere has an owner.
    /**
     * @param {Installation} state
     * @param {ReadonlySet<string>} leased
     * @returns {Promise<Adopted>}
     */
    async adopt(state, leased) {
        const groups = (/**
         * @type {Map<bigint, Stored[]>}
         */
        (new Map())), bound = (/**
         * @type {Map<string, string>}
         */
        (new Map()));
        for (const [name, { pending, retired }] of Object.entries(state.streams)) {
            if (pending?.queue && !retired)
                bound.set(pending.queue, name);
        }
        for (const record of Object.values(state.queue)) {
            if (record.caller !== null && !sameCaller(record.caller, state.caller))
                continue;
            const group = groups.get(record.queue);
            if (group)
                group.push(record);
            else
                groups.set(record.queue, [record]);
        }
        /**
         * @type {Record<string, Stored>}
         */
        const edits = {};
        /**
         * @type {PendingIntent[]}
         */
        const restore = [];
        /**
         * @type {Fate[]}
         */
        const fates = [];
        for (const [token, records] of groups) {
            if ([...this.held].some(queue => queue.token === token))
                continue;
            if (records.some(record => { const stream = bound.get(queueKey(token, record.order)); return stream !== undefined && !leased.has(stream); }))
                continue;
            const lease = await this.host.storage.lock(queueLock(state, token), false);
            if (!lease)
                continue;
            const owed = records.find(record => record.delivery)?.delivery;
            const stream = owed?.stream ?? state.directory.find(name => state.streams[name]?.ordered?.token === token && !state.streams[name].retired);
            /**
             * @type {Queue}
             */
            const queue = { token, stream, lease, items: (/**
                 * @type {Fifo<Item>}
                 */
                (new Fifo())), records: 0 };
            this.addHeld(queue);
            this.watch(queue, lease);
            records.sort((a, b) => a.order < b.order ? -1 : 1);
            for (let record of records) {
                const key = queueKey(token, record.order);
                if (record.caller === null && state.caller !== null)
                    record = edits[key] = { ...record, caller: state.caller };
                const binding = this.host.bindingFor(record.want);
                /**
                 * @type {QueuedCall}
                 */
                const call = { want: record.want, args: record.args, intent: record.intent, order: record.order,
                    binding, queue: key, resolve: silent, reject: silent };
                const item = new QueueItem(record, queue, call, true, key);
                call.queueItem = item;
                queue.records++;
                this.byKey.set(key, item);
                this.addIntent(record.intent, item);
                if (record.delivery || !record.retained) {
                    queue.items.add(item);
                    this.schedule(item);
                }
                restore.push(this.pendingIntent(item, record.position ?? state.streams[bound.get(key) ?? '']?.pending?.p));
            }
        }
        return { edits, restore, fates };
    }
    /**
     * @param {Item} arg0
     * @param {bigint} [p]
     * @returns {PendingIntent}
     */
    pendingIntent({ record }, p) {
        /**
         * @type {IntentPhase}
         */
        const phase = !record.delivery && record.retained ? { tag: 'Retained', value: fateOutcome(record.retained) }
            : p !== undefined ? { tag: 'Persisted', value: p } : { tag: 'Queued' };
        return { intent: intentBytes(record.intent), queue: intentBytes(record.queue), order: record.order, entry: record.want,
            arguments: record.args, phase };
    }
    /**
     * @param {Item} item
     * @returns {void}
     */
    dispatchedOne(item) {
        const noteSent = this.host.noteSent, { record } = item;
        if (noteSent) {
            if (record.position !== undefined)
                noteSent(record.intent, record.position, item.call.pendingRow);
            this.schedule(item);
            return;
        }
        this.dispatched([item], 1);
    }
    /**
     * @param {readonly Item[]} items
     * @returns {void}
     */
    dispatched(items, count = items.length) {
        const noteSent = this.host.noteSent;
        if (noteSent) {
            for (let i = 0; i < count; i++) {
                const item = items[i], { record } = item;
                if (record.position !== undefined)
                    noteSent(record.intent, record.position, item.call.pendingRow);
                this.schedule(item);
            }
            return;
        }
        /**
         * @type {Array<{intent: bigint; phase: IntentPhase}>}
         */
        const updates = [];
        for (let i = 0; i < count; i++) {
            const { record } = items[i];
            if (record.position !== undefined)
                updates.push({ intent: record.intent, phase: { tag: 'Sent', value: record.position } });
        }
        this.host.reduce({ tag: 'IntentPhases', updates });
        for (let i = 0; i < count; i++)
            this.schedule(items[i]);
    }
    // Attaches a recovered lane to the intent its position is bound to.
    /**
     * @param {Lane} lane
     * @returns {boolean}
     */
    attach(lane) {
        const item = this.byKey.get(lane.record.pending?.queue ?? '');
        if (!item || item.record.retained)
            return false;
        item.lane = item.queue.lane = lane;
        lane.call = item.call;
        this.schedule(item);
        return true;
    }
    // The head of each queue that can be dispatched now.
    /**
     * @param {Fifo<QueuedCall>} [calls]
     * @returns {QueuedCall[]}
     */
    waitingCalls(calls) {
        /**
         * @type {QueuedCall[]}
         */
        const heads = [];
        for (const { items } of this.held) {
            const head = items.first;
            if (head?.durable && !head.lane && head.local === undefined)
                heads.push(head.call);
        }
        calls?.appendTo(heads);
        return heads;
    }
    /**
     * @param {QueuedCall | Waiter | undefined} call
     * @returns {Item | undefined}
     */
    item(call) {
        const item = ((/**
         * @type {QueuedCall | undefined}
         */
        (call)))?.queueItem;
        return item?.call === call ? item : undefined;
    }
    /**
     * @param {readonly QueuedCall[]} calls
     * @param {ReadonlyMap<number, Lane>} lanes
     * @param {(Lane | undefined)[]} selected
     * @returns {void}
     */
    selectLanes(calls, lanes, selected) {
        selected.length = calls.length;
        /**
         * @type {IterableIterator<Lane> | undefined}
         */
        let pool;
        /**
         * @type {Set<Lane> | undefined}
         */
        let reserved;
        for (let i = 0; i < calls.length; i++) {
            const own = this.item(calls[i])?.queue.lane;
            if (own && !own.record.pending) {
                selected[i] = own;
                continue;
            }
            selected[i] = undefined;
            if (!pool) {
                pool = lanes.values();
                reserved = new Set();
                for (const queue of this.held)
                    if (queue.lane)
                        reserved.add(queue.lane);
            }
            for (let row = pool.next(); !row.done; row = pool.next()) {
                const lane = row.value;
                if (!lane.record.pending && !lane.call && !(/**
                 * @type {Set<Lane>}
                 */
                (reserved)).has(lane)) {
                    selected[i] = lane;
                    break;
                }
            }
        }
    }
    /**
     * @param {QueuedCall} call
     * @param {Lane} lane
     * @returns {void}
     */
    bound(call, lane) {
        const item = this.item(call);
        if (item) {
            item.lane = item.queue.lane = lane;
            this.byKey.set(item.key, item);
            this.schedule(item);
        }
    }
    /**
     * @param {Item} item
     * @param {bigint} id
     * @returns {void}
     */
    sent(item, id) {
        item.local = id;
        this.schedule(item);
    }
    /**
     * @param {Lane} lane
     * @returns {void}
     */
    dropped(lane) {
        for (const queue of this.held)
            if (queue.lane === lane)
                queue.lane = undefined;
    }
    // Why a waiting intent ends now: its own deadline, or the age bound (CLIENT-SPEC §6).
    /**
     * @param {Item} arg0
     * @param {number} now
     * @returns {'Deadline' | 'QueueAge' | undefined}
     */
    expiry({ record }, now) {
        if (record.deadlineMs !== undefined && now >= record.at + record.deadlineMs)
            return 'Deadline';
        if (now >= record.at + this.host.ageMs)
            return 'QueueAge';
    }
    /**
     * @param {Item} item
     * @returns {boolean}
     */
    waiting(item) {
        return item.durable && !item.lane && item.local === undefined && item.record.position === undefined && !item.record.sent && !item.record.retained;
    }
    /**
     * @param {Item} item
     * @returns {void}
     */
    schedule(item) {
        const { call, record } = item;
        const waiting = this.waiting(item);
        const own = record.deadlineMs !== undefined && (waiting || call.resolve !== silent)
            ? record.at + record.deadlineMs : Infinity;
        this.deadlines.set(call, Math.min(own, waiting ? record.at + this.host.ageMs : Infinity));
    }
    // Ends every waiting intent whose deadline or age has passed, in one write.
    /**
     * @returns {Promise<void>}
     */
    async sweep() {
        const now = this.host.clock.now();
        const due = this.deadlines.take(now);
        due.sort((a, b) => a.order < b.order ? -1 : a.order > b.order ? 1 : 0);
        /**
         * @type {Array<[Item, RetainedOutcome]>}
         */
        const ended = [];
        /**
         * @type {Item[]}
         */
        const late = [];
        for (const call of due) {
            const item = this.item(call);
            if (!item) {
                await this.host.timeout(call);
                continue;
            }
            const why = this.expiry(item, now);
            if (why && this.waiting(item))
                ended.push([item, refusal(why)]);
            else if (why === 'Deadline' && !item.record.retained && item.durable)
                late.push(item);
        }
        if (ended.length)
            await this.finish(ended);
        for (const item of late)
            await this.host.expired(item);
    }
    /**
     * @param {Item} item
     * @param {unknown} error
     * @param {Outcome<Uint8Array>} [outcome]
     * @returns {void}
     */
    detach(item, error, outcome) {
        const { call } = item;
        if (outcome)
            call.resolve(outcome);
        else
            call.reject(error);
        call.resolve = call.reject = silent;
    }
    // The session ended. Every intent stays stored. A caller whose intent holds a stream position
    // gets that lane's outcome from the session, one whose single send left may have run, and one
    // that still waits is refused with `error`.
    /**
     * @param {unknown} error
     * @returns {void}
     */
    detachAll(error) {
        for (const item of this.allIntents()) {
            // An intent whose submission write is still running is refused by that write.
            if (item.record.retained || item.lane || !item.durable)
                continue;
            if (item.local !== undefined || item.record.sent || item.record.position !== undefined)
                this.detach(item, undefined, unknown);
            else
                this.detach(item, error);
        }
    }
    /**
     * @param {Error} error
     * @returns {void}
     */
    rejectDispatched(error) {
        for (const item of this.allIntents()) {
            if (!item.record.retained && (item.record.position !== undefined || item.record.sent))
                this.detach(item, error);
        }
    }
    // A caller whose deadline passes after the send stops waiting. The queue still waits.
    /**
     * @param {Item} item
     * @returns {void}
     */
    unwait(item) { this.detach(item, undefined, unknown); }
    // The clock time at which a stored intent's own deadline ends, when the host gave one.
    /**
     * @param {Waiter | undefined} call
     * @returns {number | undefined}
     */
    deadlineAt(call) {
        const record = this.item(call)?.record;
        return record?.deadlineMs === undefined ? undefined : record.at + record.deadlineMs;
    }
    // A signal aborted: before dispatch the intent is withdrawn and nothing is retained.
    /**
     * @param {Item} item
     * @param {unknown} reason
     * @returns {Promise<void>}
     */
    async withdraw(item, reason) {
        if (this.getIntent(item.record.intent) !== item || item.record.retained)
            return;
        if (!item.durable)
            item.withdrawn = true;
        else if (!this.waiting(item)) {
            this.detach(item, reason);
            return;
        }
        else if (!await this.host.locked(() => this.host.patch({}, { [item.key]: null })))
            return;
        this.forget(item);
        this.host.reduce({ tag: 'Forget', intents: [item.record.intent] });
        this.host.withdrawn();
        this.detach(item, reason);
        this.host.pump();
    }
    /**
     * @param {Item} item
     * @returns {void}
     */
    forget(item, remove = !item.record.retained) {
        const { queue } = item;
        queue.items.delete(item);
        this.deadlines.remove(item.call);
        item.lane = undefined;
        if (remove) {
            if (this.byKey.size)
                this.byKey.delete(item.key);
            if (this.deleteIntent(item.record.intent))
                queue.records--;
        }
        if (queue.items.first)
            return;
        queue.lane = undefined;
        if (queue.records !== 0 || (queue.stream && queue.ownKey !== undefined))
            return;
        this.removeHeld(queue);
        if (queue.ownKey !== undefined) {
            this.own.delete(queue.ownKey);
            if (queue === this.defaultQueue)
                this.defaultQueue = undefined;
        }
        void queue.lease?.release();
    }
    // Stage all outcomes in the same patch. Only commit the in-memory items after storage succeeds.
    /**
     * @param {Record<string, Stored | null>} edits
     * @param {string | undefined} key
     * @param {Outcome<Uint8Array> | RetainedOutcome} outcome
     * @param {bigint} [deliveryVersion]
     * @returns {Item | undefined}
     */
    settle(edits, key, outcome, deliveryVersion) {
        const item = key === undefined ? undefined : this.byKey.get(key);
        return this.settleItem(edits, item, outcome, deliveryVersion);
    }
    /**
     * @param {Record<string, Stored | null>} edits
     * @param {Item | undefined} item
     * @param {Outcome<Uint8Array> | RetainedOutcome} outcome
     * @param {bigint} [deliveryVersion]
     * @returns {Item | undefined}
     */
    settleItem(edits, item, outcome, deliveryVersion) {
        const retained = item ? this.retainedFailure(item, outcome, deliveryVersion) : undefined;
        if (!item || retained === undefined)
            return;
        edits[item.key] = retained === null ? null : { ...item.record, retained };
        return item;
    }
    /**
     * @param {Item} item
     * @param {Outcome<Uint8Array> | RetainedOutcome} outcome
     * @param {bigint} [deliveryVersion]
     * @returns {{readonly outcome: RetainedOutcome; readonly deliveryVersion?: bigint} | null | undefined}
     */
    retainedFailure(item, outcome, deliveryVersion) {
        if (item.record.retained || outcome.tag === 'Abandoned' || outcome.tag === 'InDoubt')
            return undefined;
        const success = outcome.tag === 'Returned' && !this.returnedError(item, outcome.value);
        return success ? null : { outcome, ...(deliveryVersion !== undefined && { deliveryVersion }) };
    }
    /**
     * @param {readonly Item[]} items
     * @returns {void}
     */
    present(items, count = items.length) {
        /**
         * @type {Array<{intent: bigint; phase: IntentPhase}> | undefined}
         */
        let updates;
        for (let i = 0; i < count; i++) {
            const { record } = items[i];
            if (record.retained) {
                (updates ??= []).push({ intent: record.intent, phase: { tag: 'Retained', value: fateOutcome(record.retained) } });
            }
        }
        if (updates)
            this.host.reduce({ tag: 'IntentPhases', updates });
    }
    /**
     * @param {Item} item
     * @param {QueueEdits} edits
     * @returns {void}
     */
    applySettlement(item, edits) {
        const record = edits[item.key];
        if (record) {
            item.record = record;
            this.host.reduce({ tag: 'IntentPhases', updates: [{ intent: record.intent, phase: { tag: 'Retained', value: fateOutcome((/**
                             * @type {{ readonly outcome: RetainedOutcome; readonly deliveryVersion?: bigint; }}
                             */
                            (record.retained))) } }] });
        }
        item.local = undefined;
        this.forget(item);
    }
    /**
     * @param {Item} item
     * @param {Stored['retained']} retained
     * @returns {void}
     */
    applyMemorySettlement(item, retained) {
        if (retained) {
            this.host.reduce({ tag: 'IntentPhases', updates: [{ intent: item.record.intent, phase: { tag: 'Retained', value: fateOutcome(retained) } }] });
        }
        item.local = undefined;
        this.forget(item);
    }
    /**
     * @param {Item} arg0
     * @param {Uint8Array} bytes
     * @returns {boolean}
     */
    returnedError({ call, record }, bytes) {
        return call.failed ? call.failed(bytes) : this.host.returnedError?.(record.want, bytes) ?? false;
    }
    /**
     * @param {Item} item
     * @param {Outcome<Uint8Array>} outcome
     * @param {bigint} deliveryVersion
     * @returns {void}
     */
    publish(item, outcome, deliveryVersion) {
        this.host.recordOrdered(item.call, item.record.intent, outcome, deliveryVersion);
    }
    // Settles intents that hold no stream position, in one write, and publishes their Fates.
    /**
     * @param {ReadonlyArray<readonly [Item, Outcome<Uint8Array> | RetainedOutcome, bigint?]>} ended
     * @returns {Promise<void>}
     */
    async finish(ended) {
        /**
         * @type {Record<string, Stored | null>}
         */
        const edits = Object.create(null);
        const settled = ended.filter(([item, outcome, version]) => this.settleItem(edits, item, outcome, version));
        if (settled.length === 0 || !await this.host.locked(() => this.host.patch({}, edits)))
            return;
        for (const [item, outcome, version] of settled) {
            this.applySettlement(item, edits);
            /**
             * @type {Fate}
             */
            const fate = item.record.retained ? fateOf(item.record)
                : { intent: item.record.intent, outcome: (/**
                     * @type {Outcome<Uint8Array>}
                     */
                    (outcome)), ...(version !== undefined && { deliveryVersion: version }) };
            this.host.record({ call: item.call, fate });
        }
        this.host.pump();
    }
    // Ends one intent that holds no stream position, with a local refusal or the Place's answer.
    /**
     * @param {QueuedCall} call
     * @param {string | Outcome<Uint8Array> | RetainedOutcome} why
     * @param {bigint} [deliveryVersion]
     * @returns {Promise<void>}
     */
    refuse(call, why, deliveryVersion) {
        const item = this.item(call);
        if (item)
            item.local = undefined;
        return item ? this.finish([[item, typeof why === 'string' ? refusal(why) : why, deliveryVersion]]) : Promise.resolve();
    }
    // Marks the one send of each unrecovered head before its LocalItem leaves.
    /**
     * @param {readonly QueuedCall[]} calls
     * @returns {Promise<boolean>}
     */
    async sending(calls) {
        const items = calls.map(call => this.item(call)).filter(item => item !== undefined);
        if (items.length === 0)
            return true;
        const edits = Object.fromEntries(items.map(item => [item.key, { ...item.record, sent: (/**
                 * @type {const}
                 */
                (true)) }]));
        if (!await this.host.patch({}, edits))
            return false;
        for (const item of items)
            item.record = edits[item.key];
        return true;
    }
    // The reply to a LocalItem was lost with its connection.
    /**
     * @param {QueuedCall} call
     * @returns {void}
     */
    lost(call) {
        const item = this.item(call);
        if (!item)
            return;
        item.local = undefined;
        this.host.enqueueVoid(() => this.finish([[item, unknown]]));
    }
    // Unbound intents take the Caller of the first Welcome in the write that records it.
    /**
     * @param {Caller} caller
     * @returns {Settlement}
     */
    bind(caller) {
        /**
         * @type {Record<string, Stored>}
         */
        const edits = {};
        /**
         * @type {Array<[Item, Stored]>}
         */
        const updated = [];
        for (const item of this.allIntents())
            if (item.record.caller === null) {
                const record = edits[item.key] = { ...item.record, caller };
                updated.push([item, record]);
            }
        return { edits, applied: () => { for (const [item, record] of updated)
                item.record = record; } };
    }
    // One anonymous Caller replaced another: each waiting intent moves to the new Caller and
    // each dispatched, unsettled intent ends LocallyUnknown.
    /**
     * @param {Caller} caller
     * @returns {Settlement}
     */
    move(caller) {
        /**
         * @type {Record<string, Stored>}
         */
        const edits = {};
        /**
         * @type {Item[]}
         */
        const ended = [];
        /**
         * @type {Array<[Item, Stored]>}
         */
        const updated = [];
        for (const item of this.allIntents()) {
            if (item.record.retained || this.waiting(item) || !item.durable) {
                const record = edits[item.key] = { ...item.record, caller };
                updated.push([item, record]);
            }
            else {
                this.settleItem(edits, item, unknown);
                const record = edits[item.key] = { ...edits[item.key], caller };
                updated.push([item, record]);
                ended.push(item);
            }
        }
        return { edits, applied: () => {
                for (const queue of this.held)
                    queue.stream = undefined;
                for (const item of ended) {
                    const ordered = item.record.position !== undefined || item.record.sent;
                    this.applySettlement(item, edits);
                    if (ordered)
                        this.host.record({ fate: { intent: item.record.intent, outcome: unknown }, call: item.call });
                }
                for (const [item, record] of updated) {
                    item.record = item.record.retained ? { ...item.record, caller } : record;
                }
            } };
    }
    // The session's Caller changed: this client stops serving the queues it held. Their records
    // stay in storage untouched for a later session of that Caller.
    /**
     * @param {unknown} error
     * @returns {Promise<void>}
     */
    async release(error) {
        this.deadlines.clear();
        this.detachAll(error);
        for (const item of this.allIntents()) {
            if (!item.durable && !item.record.retained)
                this.detach(item, error);
            item.withdrawn = true;
        }
        const held = [...this.held];
        this.held.clear();
        this.heldList.length = 0;
        this.defaultQueue = undefined;
        this.own.clear();
        this.byKey.clear();
        this.byIntent.clear();
        this.hasSingleIntent = false;
        this.singleIntentItem = undefined;
        for (const { lease } of held)
            await lease?.release();
    }
    /**
     * @returns {Promise<void>}
     */
    close() { return this.release(new ClientError('Closed')); }
    // Deletes a retained intent in one write.
    /**
     * @param {bigint} intent
     * @returns {Promise<void>}
     */
    async acknowledge(intent) {
        const item = this.getIntent(intent);
        if (!item?.record.retained)
            throw new ClientError('NotRetained');
        if (!await this.host.locked(() => this.host.patch({}, { [item.key]: null })))
            throw new ClientError('Fenced');
        this.forget(item, true);
        this.host.reduce({ tag: 'Host', value: { tag: 'Acknowledge', value: intentBytes(intent) } });
    }
}
