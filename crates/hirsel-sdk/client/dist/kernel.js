import { Fifo, KeyTable } from './fifo.js';
/**
 * @import {FindWant} from './bindings.js'
 */
import { copyWant, indexWants } from './bindings.js';
/**
 * @import {StorePosition, StreamId, Want, WindowWant} from './protocol/frame.js'
 */
import { Frame } from './protocol/frame.js';
/**
 * @import {Option} from './protocol/codec.js'
 */
/**
 * @import {Budget, Capability, Completion, DriverRequest, EndReason, IntentPhase, Open, PendingIntent, Publication, PullResult, RecoveryIdentity, Scope, StepEffect, StepInput, StepOutput, StreamState} from './protocol/step.js'
 */
/**
 * @import {Action, Event, Phase, StepContext} from './state.js'
 */
import { initialPhase, transition } from './state.js';
export { Frame } from './protocol/frame.js';
export { Fate, HostCommand, Publication, PullResult, StepEffect, StepInput, StepOutput, clientContractDigest } from './protocol/step.js';
const none = (/**
 * @type {const}
 */
({ tag: 'None' }));
const some = (/**
 * @template T
 * @param {T} value
 * @returns {Option<T>}
 */
(value) => ({ tag: 'Some', value }));
/**
 * @type {IntentPhase}
 */
const queuedPhase = { tag: 'Queued' };
const deferredIntent = new Uint8Array(0);
const maxU64 = 0xffffffffffffffffn;
const add = (/**
 * @param {Budget} a
 * @param {Budget} b
 */
(a, b) => ({ bytes: a.bytes + b.bytes, work: a.work + b.work }));
const subtract = (/**
 * @param {Budget} a
 * @param {Budget} b
 */
(a, b) => ({ bytes: a.bytes - b.bytes, work: a.work - b.work }));
const fits = (/**
 * @param {Budget} required
 * @param {Budget} cap
 */
(required, cap) => required.bytes <= cap.bytes && required.work <= cap.work);
const valid = (/**
 * @param {Budget} budget
 */
(budget) => budget.bytes >= 0n && budget.bytes <= maxU64 && budget.work >= 0n && budget.work <= maxU64);
/**
 * @param {bigint} intent
 * @returns {Uint8Array}
 */
function encodeIntentId(intent) {
    const bytes = new Uint8Array(16), view = new DataView(bytes.buffer);
    view.setBigUint64(0, intent >> 64n);
    view.setBigUint64(8, intent & maxU64);
    return bytes;
}
/**
 * @typedef {{ slotIndex?: number; readonly unit: Publication; readonly cost: Budget; readonly fates?: readonly {intent: bigint}[] }} Head
 */
/**
 * @typedef {{ readonly request: DriverRequest; readonly epoch: number }} Operation
 */
/**
 * @typedef {bigint | string} IntentKey
 */
// Protocol identities can be restored in any order. Keep live rows dense when a
// middle intent settles and keep the external identity independent of its slot.
class PendingTable {
    slots = (/**
     * @type {KeyTable<number>}
     */
    (new KeyTable()));
    /**
     * @type {PendingIntent[]}
     */
    rows = [];
    /**
     * @type {IntentKey[]}
     */
    keys = [];
    hasSingle = false;
    /**
     * @type {(IntentKey) | undefined}
     */
    singleKey;
    /**
     * @type {(PendingIntent) | undefined}
     */
    singleRow;
    /**
     * @returns {number}
     */
    get size() { return this.hasSingle ? 1 : this.rows.length; }
    /**
     * @returns {Array<readonly [IntentKey, PendingIntent]>}
     */
    snapshotEntries() {
        if (this.hasSingle)
            return [[(/**
                     * @type {IntentKey}
                     */
                    (this.singleKey)), (/**
                     * @type {PendingIntent}
                     */
                    (this.singleRow))]];
        /**
         * @type {Array<readonly [IntentKey, PendingIntent]>}
         */
        const out = [];
        for (let i = 0; i < this.rows.length; i++)
            out.push([this.keys[i], this.rows[i]]);
        return out;
    }
    /**
     * @param {IntentKey} key
     * @returns {boolean}
     */
    has(key) {
        if (this.hasSingle)
            return this.singleKey === key;
        return this.rows.length !== 0 && this.slots.has(key);
    }
    /**
     * @param {IntentKey} key
     * @returns {PendingIntent | undefined}
     */
    get(key) {
        if (this.hasSingle)
            return this.singleKey === key ? this.singleRow : undefined;
        const slot = this.slots.get(key);
        return slot === undefined ? undefined : this.rows[slot];
    }
    /**
     * @param {IntentKey} key
     * @param {PendingIntent} row
     * @returns {void}
     */
    add(key, row) {
        if (!this.hasSingle && this.rows.length === 0) {
            this.hasSingle = true;
            this.singleKey = key;
            this.singleRow = row;
            return;
        }
        if (this.hasSingle) {
            this.hasSingle = false;
            this.slots.set((/**
             * @type {IntentKey}
             */
            (this.singleKey)), 0);
            this.rows.push((/**
             * @type {PendingIntent}
             */
            (this.singleRow)));
            this.keys.push((/**
             * @type {IntentKey}
             */
            (this.singleKey)));
            this.singleKey = undefined;
            this.singleRow = undefined;
        }
        this.slots.set(key, this.rows.length);
        this.rows.push(row);
        this.keys.push(key);
    }
    /**
     * @param {IntentKey} key
     * @returns {PendingIntent | undefined}
     */
    remove(key) {
        if (this.hasSingle) {
            if (this.singleKey !== key)
                return;
            const row = (/**
             * @type {PendingIntent}
             */
            (this.singleRow));
            this.hasSingle = false;
            this.singleKey = undefined;
            this.singleRow = undefined;
            return row;
        }
        const slot = this.slots.get(key);
        if (slot === undefined)
            return;
        const row = this.rows[slot], last = (/**
         * @type {PendingIntent}
         */
        (this.rows.pop()));
        const lastKey = (/**
         * @type {IntentKey}
         */
        (this.keys.pop()));
        this.slots.delete(key);
        if (slot < this.rows.length) {
            this.rows[slot] = last;
            this.keys[slot] = lastKey;
            this.slots.set(lastKey, slot);
        }
        return row;
    }
    /**
     * @param {IntentKey} key
     * @returns {PendingIntent | undefined}
     */
    removeIfNotRetained(key) {
        if (this.hasSingle) {
            if (this.singleKey !== key || (/**
             * @type {PendingIntent}
             */
            (this.singleRow)).phase.tag === 'Retained')
                return;
            const row = (/**
             * @type {PendingIntent}
             */
            (this.singleRow));
            this.hasSingle = false;
            this.singleKey = undefined;
            this.singleRow = undefined;
            return row;
        }
        const slot = this.slots.get(key);
        if (slot === undefined)
            return;
        const row = this.rows[slot];
        if (row.phase.tag === 'Retained')
            return;
        const last = (/**
         * @type {PendingIntent}
         */
        (this.rows.pop()));
        const lastKey = (/**
         * @type {IntentKey}
         */
        (this.keys.pop()));
        this.slots.delete(key);
        if (slot < this.rows.length) {
            this.rows[slot] = last;
            this.keys[slot] = lastKey;
            this.slots.set(lastKey, slot);
        }
        return row;
    }
    /**
     * @returns {void}
     */
    clear() {
        this.rows.length = this.keys.length = 0;
        this.hasSingle = false;
        this.singleKey = undefined;
        this.singleRow = undefined;
        this.slots.clear();
    }
}
/**
 * @typedef {{ readonly bindings: StepContext; readonly identity: Pick<Scope, 'place' | 'history'>; readonly capabilities: readonly Capability['tag'][]; phase: Phase; positionDomain?: Omit<StorePosition, 'version'>; bookmark?: StorePosition; readonly queue: Fifo<Head>; readonly held: Map<bigint, Budget>; charged: Budget; page: bigint; operation: bigint; readonly operations: Map<bigint, Operation>; attempt?: bigint; lease?: bigint; scope?: Scope; streams: readonly StreamState[]; open?: Open; ended: boolean; order: bigint; readonly wants: Want[]; readonly findWant: FindWant; demand: WindowWant; readonly handles: Map<number, {id?: number; slot: number; args: Uint8Array}>; nextWire: number; readonly pending: PendingTable; pendingBytes: bigint; stored: Budget; readonly bounds: Budget; latest?: StreamId }} KernelState
 */
/**
 * @type {Budget}
 */
export const defaultQueueBounds = { bytes: 8388608n, work: 1024n };
/**
 * @param {StepContext} bindings
 * @param {readonly Capability['tag'][]} capabilities
 * @param {Want[]} [wants]
 * @param {Pick<Scope, 'place' | 'history'>} [identity]
 * @param {Budget} [bounds]
 * @returns {KernelState}
 */
export function initialState(bindings, capabilities, wants = [], identity = { place: new Uint8Array(), history: new Uint8Array() }, bounds = defaultQueueBounds) {
    return { bindings, identity, capabilities, phase: initialPhase, queue: (/**
         * @type {Fifo<Head>}
         */
        (new Fifo())), held: new Map(), charged: { bytes: 0n, work: 0n },
        page: 0n, operation: 0n, operations: new Map(), ended: false,
        order: 0n, wants, findWant: indexWants(wants), demand: { calls: 0, byte_count: 0n, head_bytes: 0 },
        handles: new Map(), nextWire: 0, pending: new PendingTable(), pendingBytes: 0n, stored: { bytes: 0n, work: 0n }, bounds, streams: [] };
}
/**
 * @typedef {| StepInput
  | {tag: 'Phase'; event: Event}
  | {tag: 'Request'; request: DriverRequest}
  | {tag: 'Demand'; value: WindowWant}
  | {tag: 'RetireInstances'}
  | {tag: 'IntentPhases'; updates: readonly {intent: bigint; phase: IntentPhase}[]}
  | {tag: 'Restore'; intent: PendingIntent}
  // Intents that leave `pending` with no Fate: withdrawn before dispatch, or every intent when
  // the session's Caller changes.
  | {tag: 'Forget'; intents?: readonly bigint[]}
  | {tag: 'Offer'; unit: Publication; fates?: readonly {intent: bigint}[]; frame?: Frame; owed?: RecoveryIdentity[]}
  | {tag: 'Overflow'; required: Budget; owed?: RecoveryIdentity[]}} KernelEvent
 */
/**
 * @typedef {(Action & {readonly effect?: StepEffect}) | {tag: 'ReadWelcomeClock'; effect: StepEffect}} SessionAction
 */
/**
 * @typedef {StepOutput & { readonly state: KernelState; readonly actions: readonly SessionAction[]; readonly completed?: Completion }} Transition
 */
/**
 * @param {KernelState} state
 * @param {readonly SessionAction[]} [actions]
 * @param {StepEffect[]} [effects]
 * @param {Option<PullResult>} [pull]
 * @param {Option<EndReason>} [refusal]
 * @param {Completion} [completed]
 * @returns {Transition}
 */
function result(state, actions = [], effects = [], pull = none, refusal = none, completed) {
    return { state, actions, effects, pull, refusal, completed };
}
/**
 * @param {KernelState} state
 * @param {Event} event
 * @returns {Transition}
 */
function advance(state, event) {
    const { phase, actions } = transition(state.phase, event, state.bindings);
    if (phase.epoch !== state.phase.epoch) {
        state.operations.clear();
        state.attempt = undefined;
        state.positionDomain = undefined;
    }
    state.phase = phase;
    if (event.tag === 'PublishedVersion' && event.epoch === phase.epoch && phase.tag === 'Ready' && state.positionDomain)
        state.bookmark = { ...state.positionDomain, version: event.version };
    if (!actions.length)
        return result(state);
    /**
     * @type {StepEffect[]}
     */
    const effects = [];
    /**
     * @type {SessionAction[]}
     */
    const planned = [];
    for (const action of actions) {
        /**
         * @type {DriverRequest | undefined}
         */
        let request;
        switch (action.tag) {
            case 'OpenSocket':
                request = { tag: 'Connect' };
                break;
            case 'CloseSocket':
                request = { tag: 'Hangup' };
                break;
            case 'ClearSubscriptions':
                retireInstances(state);
                break;
            case 'RefreshCredential':
                request = { tag: 'Credential' };
                break;
            case 'BindWelcome': {
                const [, , , , , , , , , , store, branch] = action.frame.values;
                state.positionDomain = { store, branch };
                request = { tag: 'Storage', value: { tag: 'Acquire', value: { ...state.identity, principal: action.frame.values[0] } } };
                break;
            }
            case 'SendHello': {
                request = { tag: 'Send', value: { tag: 'Hello', values: [state.wants, state.demand,
                            state.bookmark ? some(state.bookmark) : none] } };
                break;
            }
        }
        if (action.tag === 'BecomeReady' && state.latest)
            request = { tag: 'Send', value: { tag: 'Latest', value: state.latest } };
        if (request) {
            const next = issue(state, request);
            effects.push(...next.effects);
            planned.push({ ...action, effect: next.effects[0] });
        }
        else {
            planned.push(action);
        }
    }
    return result(state, planned, effects);
}
/**
 * @param {KernelState} state
 * @param {DriverRequest} request
 * @returns {Transition}
 */
function issue(state, request) {
    if (state.operation === maxU64)
        throw new RangeError('Driver operation IDs exhausted');
    const operation = ++state.operation;
    state.operations.set(operation, { request, epoch: state.phase.epoch });
    if (request.tag === 'Connect')
        state.attempt = operation;
    if (request.tag === 'Hangup')
        state.attempt = undefined;
    return result(state, [], [{ operation, request }]);
}
/**
 * @param {KernelState} state
 * @param {bigint} operation
 * @param {Completion} completed
 * @returns {Transition}
 */
function finish(state, operation, completed) {
    const pending = state.operations.get(operation);
    if (!pending || pending.epoch !== state.phase.epoch)
        return result(state);
    const { request, epoch } = pending;
    if (request.tag === 'Credential' && completed.tag !== 'Credential' && completed.tag !== 'Failed')
        return result(state);
    if (request.tag === 'Clock' && completed.tag !== 'Time' && completed.tag !== 'Failed')
        return result(state);
    if (request.tag === 'Storage' && request.value.tag === 'Acquire' &&
        completed.tag !== 'Acquired' && completed.tag !== 'Fenced' && completed.tag !== 'Failed')
        return result(state);
    if (request.tag !== 'Clock' && request.tag !== 'Credential' &&
        !(request.tag === 'Storage' && request.value.tag === 'Acquire') &&
        completed.tag !== 'Done' && completed.tag !== 'Fenced' && completed.tag !== 'Failed')
        return result(state);
    state.operations.delete(operation);
    if (request.tag === 'Storage') {
        if (request.value.tag === 'Acquire' && completed.tag === 'Acquired') {
            state.lease = completed.values[0];
            state.scope = request.value.value;
            state.streams = completed.values[1].streams;
        }
        else if (completed.tag === 'Done') {
            const storage = request.value;
            if (storage.tag === 'Persist' && storage.value.lease === state.lease)
                state.streams = storage.value.streams;
            if (storage.tag === 'Settle' && storage.values[0].lease === state.lease)
                state.streams = storage.values[0].streams;
            if (storage.tag === 'Release' && storage.value === state.lease) {
                state.lease = undefined;
                state.streams = [];
            }
        }
    }
    if (request.tag === 'Storage' && request.value.tag === 'Acquire' && state.phase.tag === 'Binding') {
        if (completed.tag === 'Acquired') {
            const next = issue(state, { tag: 'Clock' });
            return result(next.state, [{ tag: 'ReadWelcomeClock', effect: next.effects[0] }], next.effects);
        }
        return advance(state, { tag: 'Stop', state: completed.tag === 'Fenced' ? 'Fenced' : 'StorageUnavailable',
            outcome: 'LocallyUnknown' });
    }
    if (request.tag === 'Clock' && state.phase.tag === 'Binding' && completed.tag === 'Time') {
        return advance(state, { tag: 'WelcomeBound', epoch, at: Number(completed.value) });
    }
    if (request.tag === 'Connect') {
        /**
         * @type {Event}
         */
        const event = completed.tag === 'Done' ? { tag: 'SocketOpen', epoch } : { tag: 'SocketLost', epoch, code: 1006 };
        return advance(state, event);
    }
    if (request.tag === 'Credential') {
        const bytes = completed.tag === 'Credential' && completed.value.tag === 'Some' ? completed.value.value : undefined;
        return advance(state, { tag: 'CredentialResult', epoch, bytes });
    }
    return result(state, [], [], none, none, completed);
}
/**
 * @param {Frame} frame
 * @returns {number}
 */
function frameCostBytes(frame) {
    if (frame.tag === 'Batch') {
        const [, , , groups, done, local, ordered, credit, round] = frame.values;
        if (groups.length === 0 && local.length === 0 && round.tag === 'None') {
            let bytes = credit.tag === 'Some' ? 76 : 48;
            for (let i = 0; i < done.length; i++) {
                const outcome = done[i].outcome;
                if (outcome.tag !== 'Returned') {
                    bytes = 0;
                    break;
                }
                bytes += 32 + outcome.value.byteLength;
            }
            if (bytes !== 0)
                for (let i = 0; i < ordered.length; i++) {
                    const result = ordered[i].result;
                    if (result.tag === 'Settled' || result.value.tag !== 'Returned') {
                        bytes = 0;
                        break;
                    }
                    bytes += 44 + result.value.value.byteLength;
                }
            if (bytes !== 0)
                return bytes;
        }
    }
    return Frame.encode(frame).byteLength;
}
/**
 * @param {Frame} frame
 * @returns {number}
 */
function frameCostWork(frame) {
    if (frame.tag === 'Batch') {
        const [, , , groups, done, local, ordered] = frame.values;
        let work = done.length + local.length + ordered.length;
        for (let i = 0; i < groups.length; i++) {
            const group = groups[i];
            work += 1 + group.values[2].length;
            if (group.tag === 'Delta')
                work += group.values[3].length;
        }
        return work;
    }
    if (frame.tag === 'Reset')
        return frame.values[3].length + frame.values[4].length + frame.values[5].length;
    if (frame.tag === 'Live') {
        let work = 0;
        for (let i = 0; i < frame.value.length; i++) {
            const part = frame.value[i];
            if (part.tag === 'Waiting') {
                work += 1;
                continue;
            }
            const update = part.tag === 'Complete' ? part.values[2] : part.values[1];
            work += 1 + update.joined.length + update.states.length + update.msgs.length + update.left.length;
        }
        return work;
    }
    return 0;
}
/**
 * @param {Frame} frame
 * @returns {Budget}
 */
export function frameCost(frame) {
    return { bytes: BigInt(frameCostBytes(frame)), work: BigInt(frameCostWork(frame)) };
}
/**
 * @param {KernelState} state
 * @param {Frame} frame
 * @returns {boolean}
 */
export function frameFits(state, frame) {
    if (!state.open || state.ended)
        return false;
    const { hard, reserve } = state.open;
    return BigInt(frameCostBytes(frame)) <= hard.bytes - reserve.bytes &&
        BigInt(frameCostWork(frame)) <= hard.work - reserve.work;
}
/**
 * @param {KernelState} state
 * @param {Frame} frame
 * @returns {number}
 */
export function frameFitCost(state, frame) {
    if (!state.open || state.ended)
        return -1;
    const { hard, reserve } = state.open;
    const bytes = frameCostBytes(frame);
    if (BigInt(bytes) > hard.bytes - reserve.bytes)
        return -1;
    if (BigInt(frameCostWork(frame)) > hard.work - reserve.work)
        return -1;
    return bytes;
}
/**
 * @param {KernelState} state
 * @returns {RecoveryIdentity[]}
 */
function owedRecoveries(state) {
    const scope = state.scope;
    return scope ? state.streams.flatMap(({ stream, pending }) => {
        if (pending.tag === 'None')
            return [];
        const { intent, phase } = pending.value;
        if (phase.tag !== 'Persisted' && phase.tag !== 'Sent')
            return [];
        return [{ scope, intent, position: { stream, p: phase.value } }];
    }) : [];
}
const hexBytes = (/**
 * @param {Uint8Array} bytes
 */
(bytes) => Array.from(bytes, byte => byte.toString(16).padStart(2, '0')).join(''));
/**
 * @param {Uint8Array} intent
 * @returns {bigint | string}
 */
function intentKey(intent) {
    if (intent.byteLength !== 16)
        return hexBytes(intent);
    const view = new DataView(intent.buffer, intent.byteOffset, 16);
    return (view.getBigUint64(0) << 64n) | view.getBigUint64(8);
}
const intentBytes = (/**
 * @param {PendingIntent} entry
 */
(entry) => BigInt((entry.intent.byteLength || 16) + entry.entry.identity.byteLength + entry.arguments.byteLength));
// A stored intent belongs to a queue; any other call names none.
const isStored = (/**
 * @param {PendingIntent} entry
 */
(entry) => entry.queue.byteLength !== 0);
/**
 * @param {KernelState} state
 * @param {boolean} includeArguments
 */
export function pendingIntents(state, includeArguments) {
    const intents = state.pending.snapshotEntries().sort(([, a], [, b]) => a.order < b.order ? -1 : a.order === b.order ? 1 : 0);
    return intents.map(([key, { arguments: bytes, ...record }]) => {
        const id = record.intent.byteLength === 16 ? record.intent.slice()
            : typeof key === 'bigint' ? encodeIntentId(key) : record.intent.slice();
        const safe = { intent: id, queue: record.queue.slice(), order: record.order,
            entry: copyWant(record.entry), phase: structuredClone(record.phase) };
        return includeArguments ? { ...safe, arguments: bytes.slice() } : safe;
    });
}
// Direct zero-AST call admission for non-tapped live clients. Preserves exact kernel checks and argument isolation.
/**
 * @param {KernelState} state
 * @param {bigint} key
 * @param {Want} entry
 * @param {boolean} copyEntry
 * @param {Uint8Array} args
 * @param {Uint8Array} queue
 * @returns {PendingIntent | 'Malformed' | 'Capacity'}
 */
export function admitCallDirect(state, key, entry, copyEntry, args, queue) {
    if (state.order === maxU64 || (queue.byteLength !== 0 && queue.byteLength !== 16) ||
        !state.open || state.ended || state.pending.has(key))
        return 'Malformed';
    const argLen = BigInt(args.byteLength);
    if (queue.byteLength !== 0) {
        const nextBytes = state.stored.bytes + argLen, nextWork = state.stored.work + 1n;
        if (nextBytes > state.bounds.bytes || nextWork > state.bounds.work)
            return 'Capacity';
        state.stored.bytes = nextBytes;
        state.stored.work = nextWork;
    }
    else {
        const { hard, reserve } = state.open;
        const bytes = state.pendingBytes + 16n + BigInt(entry.identity.byteLength) + argLen;
        const count = BigInt(state.pending.size + 1) - state.stored.work;
        if (bytes > hard.bytes - reserve.bytes || count > hard.work - reserve.work)
            return 'Capacity';
        state.pendingBytes = bytes;
    }
    const order = ++state.order;
    // Isolate caller-supplied argument bytes at admission so later caller mutation cannot affect stored/sent bytes.
    /**
     * @type {PendingIntent}
     */
    const row = { intent: deferredIntent, queue, entry: copyEntry ? copyWant(entry) : entry,
        arguments: new Uint8Array(args), order, phase: queuedPhase };
    state.pending.add(key, row);
    return row;
}
/**
 * @param {KernelState} state
 * @param {bigint} intent
 * @param {bigint} position
 * @param {PendingIntent} [row]
 * @returns {void}
 */
export function setSentPhase(state, intent, position, row) {
    const target = row ?? state.pending.get(intent);
    if (!target)
        return;
    if (target.phase.tag === 'Sent')
        target.phase.value = position;
    else
        target.phase = { tag: 'Sent', value: position };
}
// Fast-path Offer+Pull+Release for steady-state non-tapped reply batches when the queue is empty and within budget.
/**
 * @param {KernelState} state
 * @param {Frame | undefined} frame
 * @param {readonly {readonly fate: {readonly intent: bigint}}[]} deliveries
 * @param {boolean} withObservers
 * @param {number} [precomputedBytes]
 * @returns {true | Budget | undefined}
 */
export function publishBatchDirect(state, frame, deliveries, withObservers, precomputedBytes) {
    if (!state.open || state.ended || state.queue.size !== 0)
        return undefined;
    const zeroCharged = state.charged.bytes === 0n && state.charged.work === 0n;
    if (!withObservers && zeroCharged && precomputedBytes !== undefined) {
        if (state.page === maxU64)
            throw new RangeError('Page IDs exhausted');
        state.page++;
        for (let i = 0; i < deliveries.length; i++) {
            const intent = state.pending.removeIfNotRetained(deliveries[i].fate.intent);
            if (intent) {
                if (isStored(intent)) {
                    state.stored.bytes -= BigInt(intent.arguments.byteLength);
                    state.stored.work -= 1n;
                }
                else
                    state.pendingBytes -= intentBytes(intent);
            }
        }
        return true;
    }
    const costBytes = frame ? BigInt(precomputedBytes !== undefined ? precomputedBytes : frameCostBytes(frame)) : 0n;
    const costWork = frame ? BigInt(precomputedBytes !== undefined ? deliveries.length : frameCostWork(frame)) : BigInt(deliveries.length);
    const { hard, reserve } = state.open;
    const capBytes = hard.bytes - reserve.bytes, capWork = hard.work - reserve.work;
    if (costBytes > capBytes || costWork > capWork)
        return undefined;
    if (state.charged.bytes + costBytes > capBytes || state.charged.work + costWork > capWork)
        return undefined;
    if (state.page === maxU64)
        throw new RangeError('Page IDs exhausted');
    state.page++;
    for (let i = 0; i < deliveries.length; i++) {
        const intent = state.pending.removeIfNotRetained(deliveries[i].fate.intent);
        if (intent) {
            if (isStored(intent)) {
                state.stored.bytes -= BigInt(intent.arguments.byteLength);
                state.stored.work -= 1n;
            }
            else
                state.pendingBytes -= intentBytes(intent);
        }
    }
    if (!withObservers)
        return true;
    state.charged.bytes += costBytes;
    state.charged.work += costWork;
    return { bytes: costBytes, work: costWork };
}
/**
 * @param {KernelState} state
 * @param {Budget} cost
 * @returns {void}
 */
export function releaseBatchDirect(state, cost) {
    state.charged.bytes -= cost.bytes;
    state.charged.work -= cost.work;
}
// `bounded` is false for an intent restored from storage: it was accepted when it was submitted.
/**
 * @param {KernelState} state
 * @param {PendingIntent} intent
 * @param {boolean} bounded
 * @param {IntentKey} [key]
 * @returns {Transition}
 */
function enqueueIntent(state, intent, bounded, key = intentKey(intent.intent)) {
    if (!state.open || state.ended || state.pending.get(key))
        return result(state, [], [], none, some({ tag: 'Malformed' }));
    const order = intent.order > state.order ? intent.order : state.order;
    if (isStored(intent)) {
        const stored = add(state.stored, { bytes: BigInt(intent.arguments.byteLength), work: 1n });
        if (bounded && !fits(stored, state.bounds)) {
            return result(state, [], [], none, some({ tag: 'Capacity', value: { required: stored, hard: state.bounds, owed: [] } }));
        }
        state.stored.bytes = stored.bytes;
        state.stored.work = stored.work;
    }
    else {
        const { hard, reserve } = state.open;
        const bytes = state.pendingBytes + intentBytes(intent), count = BigInt(state.pending.size + 1) - state.stored.work;
        if (bounded && (bytes > hard.bytes - reserve.bytes || count > hard.work - reserve.work)) {
            /**
             * @type {EndReason}
             */
            const reason = { tag: 'Capacity', value: { required: { bytes, work: count }, hard, owed: [] } };
            return result(state, [], [], none, some(reason));
        }
        state.pendingBytes = bytes;
    }
    state.order = order;
    state.pending.add(key, intent);
    return result(state);
}
/**
 * @param {KernelState} state
 * @param {IntentKey} key
 * @returns {void}
 */
function forget(state, key) {
    const intent = state.pending.remove(key);
    if (!intent)
        return;
    if (isStored(intent)) {
        state.stored.bytes -= BigInt(intent.arguments.byteLength);
        state.stored.work -= 1n;
    }
    else
        state.pendingBytes -= intentBytes(intent);
}
/**
 * @param {KernelState} state
 * @param {Budget} required
 * @param {RecoveryIdentity[]} [owed]
 * @returns {Transition}
 */
function capacityEnd(state, required, owed) {
    if (!state.open || state.ended)
        return result(state);
    const { hard, reserve } = state.open;
    /**
     * @type {EndReason}
     */
    const reason = { tag: 'Capacity', value: { required, hard, owed: owed ?? owedRecoveries(state) } };
    /**
     * @type {Head}
     */
    const end = { unit: { tag: 'Ended', value: { reason, fates: [] } }, cost: reserve };
    state.ended = true;
    state.queue.add(end);
    state.charged = add(state.charged, reserve);
    return result(state, [], [], none, some(reason));
}
// `Room` and `Latest` units carry no Fate.
const fatesOf = (/**
 * @param {Publication} unit
 */
(unit) => unit.tag === 'Room' || unit.tag === 'Latest' ? [] : unit.value.fates);
/**
 * @param {KernelState} state
 * @param {Extract<KernelEvent, {tag: 'Offer'}>} arg1
 * @returns {Transition}
 */
function offer(state, { unit, fates, frame, owed }) {
    if (!state.open || state.ended)
        return result(state);
    const cost = frame ? frameCost(frame) : { bytes: 0n, work: BigInt(fatesOf(unit).length) };
    const { hard, reserve } = state.open;
    const capacity = subtract(hard, reserve);
    if (!fits(cost, capacity))
        return capacityEnd(state, cost, owed);
    const charged = add(state.charged, cost);
    if (!fits(charged, capacity))
        return result(state, [], [], some({ tag: 'NeedBudget', value: cost }));
    state.queue.add({ unit, fates, cost });
    state.charged = charged;
    if (unit.tag === 'Latest')
        state.latest = undefined;
    return result(state);
}
/**
 * @param {KernelState} state
 * @param {Budget} budget
 * @returns {Transition}
 */
function pull(state, budget) {
    const head = state.queue.first;
    if (!head)
        return result(state, [], [], some({ tag: 'Empty' }));
    if (!fits(head.cost, budget))
        return result(state, [], [], some({ tag: 'NeedBudget', value: head.cost }));
    if (state.page === maxU64)
        throw new RangeError('Page IDs exhausted');
    const id = ++state.page;
    state.queue.delete(head);
    state.held.set(id, head.cost);
    for (const fate of head.fates ?? fatesOf(head.unit)) {
        const key = typeof fate.intent === 'bigint' ? fate.intent : intentKey(fate.intent);
        if (state.pending.get(key)?.phase.tag !== 'Retained')
            forget(state, key);
    }
    return result(state, [], [], some({ tag: 'Page', value: { id, unit: head.unit } }));
}
/**
 * @param {KernelState} state
 * @returns {void}
 */
function retireInstances(state) {
    for (const handle of state.handles.values())
        handle.id = undefined;
}
/**
 * @param {KernelState} state
 * @param {number} handle
 * @param {Want} want
 * @param {Uint8Array} args
 * @returns {Transition}
 */
function subscribe(state, handle, want, args) {
    const slot = state.findWant(want), prior = state.handles.get(handle);
    if (slot === undefined || (prior && prior.slot !== slot))
        return result(state, [], [], none, some({ tag: 'Malformed' }));
    if (prior?.id !== undefined)
        return result(state);
    const record = prior ?? { slot, args: args.slice() };
    if (state.phase.tag !== 'Ready') {
        state.handles.set(handle, record);
        return result(state);
    }
    if (state.nextWire > 0xffffffff)
        return result(state, [], [], none, some({ tag: 'Malformed' }));
    const wire = state.nextWire++;
    state.handles.set(handle, { ...record, id: wire });
    return issue(state, { tag: 'Send', value: { tag: 'Subscribe', values: [wire, slot, record.args, none, none, none] } });
}
/**
 * @param {KernelState['capabilities']} capabilities
 * @param {Open} arg1
 * @returns {EndReason | undefined}
 */
export function openRefusal(capabilities, { required, hard, reserve }) {
    const missing = required.find(({ tag }) => !capabilities.includes(tag));
    if (missing)
        return { tag: 'CapabilityUnavailable', value: missing };
    if (!valid(hard) || !valid(reserve) || !fits(reserve, hard) ||
        reserve.work === 0n || hard.work === reserve.work || hard.bytes <= reserve.bytes) {
        return { tag: 'Malformed' };
    }
}
/** Advance the owned session in place. Effects and publications outlive the step. */
/**
 * @param {KernelState} state
 * @param {KernelEvent} input
 * @param {bigint} [callKey]
 * @returns {Transition}
 */
export function step(state, input, callKey) {
    switch (input.tag) {
        case 'Phase': return advance(state, input.event);
        case 'Request': return issue(state, input.request);
        case 'Demand':
            state.demand = input.value;
            return result(state);
        case 'RetireInstances':
            retireInstances(state);
            return result(state);
        case 'Offer': return offer(state, input);
        case 'Overflow': return capacityEnd(state, input.required, input.owed);
        case 'Restore': return enqueueIntent(state, input.intent, false);
        case 'Forget': {
            if (input.intents)
                for (const key of input.intents)
                    forget(state, key);
            else {
                state.pending.clear();
                state.pendingBytes = 0n;
                state.stored.bytes = 0n;
                state.stored.work = 0n;
            }
            return result(state);
        }
        case 'IntentPhases': {
            for (const { intent, phase } of input.updates) {
                const row = state.pending.get(intent);
                if (row)
                    row.phase = phase;
            }
            return result(state);
        }
        case 'Completed': return finish(state, ...input.values);
        case 'LeaseLost':
            return input.value === (state.lease ?? 0n) ? advance(state, { tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown' }) : result(state);
        case 'Lost': {
            const [attempt, code] = input.values;
            return state.attempt === attempt
                ? advance(state, { tag: 'SocketLost', epoch: state.phase.epoch, code })
                : result(state);
        }
        case 'Received': {
            const [attempt, frame] = input.values;
            return state.attempt === attempt ? advance(state, { tag: 'Frame', epoch: state.phase.epoch, frame }) : result(state);
        }
        case 'Host': {
            const command = input.value;
            switch (command.tag) {
                case 'Open': {
                    if (state.open)
                        return result(state);
                    const refusal = openRefusal(state.capabilities, command.value);
                    if (refusal)
                        return result(state, [], [], none, some(refusal));
                    state.open = command.value;
                    return advance(state, { tag: 'Start' });
                }
                case 'Call': {
                    const [intent, entry, args, , queue] = command.values;
                    // A transact entry's call carries the 128-bit token of its queue and is stored. Any other
                    // call carries none.
                    if (state.order === maxU64 || (queue.byteLength !== 0 && queue.byteLength !== 16))
                        return result(state, [], [], none, some({ tag: 'Malformed' }));
                    return enqueueIntent(state, { intent: callKey === undefined ? intent.slice() : intent, queue: callKey === undefined ? queue.slice() : queue, entry: copyWant(entry), arguments: new Uint8Array(args),
                        order: state.order + 1n, phase: { tag: 'Queued' } }, true, callKey);
                }
                case 'Acknowledge': {
                    const key = intentKey(command.value);
                    if (state.pending.get(key)?.phase.tag !== 'Retained')
                        return result(state, [], [], none, some({ tag: 'Malformed' }));
                    forget(state, key);
                    return result(state);
                }
                case 'Latest': {
                    // One ask is outstanding at a time, as the Runner allows one per session.
                    if (state.latest)
                        return result(state, [], [], none, some({ tag: 'Malformed' }));
                    state.latest = command.value;
                    return state.phase.tag === 'Ready' ? issue(state, { tag: 'Send', value: { tag: 'Latest', value: command.value } })
                        : result(state);
                }
                case 'Subscribe': return subscribe(state, ...command.values);
                case 'Unsubscribe': {
                    const prior = state.handles.get(command.value);
                    state.handles.delete(command.value);
                    return prior?.id === undefined || state.phase.tag !== 'Ready' ? result(state)
                        : issue(state, { tag: 'Send', value: { tag: 'Unsubscribe', value: prior.id } });
                }
                case 'Set':
                case 'Send': {
                    const id = state.handles.get(command.values[0])?.id;
                    if (id === undefined || state.phase.tag !== 'Ready')
                        return result(state);
                    return issue(state, { tag: 'Send', value: command.tag === 'Set'
                            ? { tag: 'Set', values: [id, command.values[1]] }
                            : { tag: 'Send', values: [id, command.values[1], command.values[2]] } });
                }
                case 'Detach':
                    return result(state);
                case 'Close': return advance(state, { tag: 'Stop', state: 'Closed', outcome: 'LocallyUnknown' });
                case 'Reconnect': return state.ended ? result(state) : advance(state, { tag: 'Reconnect' });
                case 'Pull': return pull(state, command.value);
                case 'Release': {
                    const cost = state.held.get(command.value);
                    if (!cost)
                        return result(state);
                    state.held.delete(command.value);
                    state.charged = subtract(state.charged, cost);
                    return result(state);
                }
            }
        }
    }
}
