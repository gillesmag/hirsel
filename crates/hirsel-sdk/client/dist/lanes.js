/**
 * @import {HttpReply} from './delivery.js'
 */
/**
 * @import {Clock} from './browser.js'
 */
/**
 * @import {EntryKind, Options} from './client-api.js'
 */
import { ClientError } from './client-api.js';
/**
 * @import {FindWant} from './bindings.js'
 */
/**
 * @import {Caller, HttpRequest, Installation, Lease, Pending, Storage, StreamId, StreamRecord} from './persistence.js'
 */
import { CorruptState, fresh, intact, leaseStreams, maxU64, recover, streamHex } from './persistence.js';
/**
 * @import {SendWindow} from './credit.js'
 */
import { callBytes, callHeader, callItemBytes, callsMax, localItemBytes } from './credit.js';
/**
 * @import {CallItem, Done, Frame, LocalDone, LocalItem, Want, WindowWant} from './protocol/frame.js'
 */
/**
 * @import {Outcome} from './outcome.js'
 */
/**
 * @import {PendingCall} from './publication.js'
 */
import { intentBytes } from './publication-driver.js';
/**
 * @import {RecoveryIdentity, Scope} from './protocol/step.js'
 */
/**
 * @import {Phase} from './state.js'
 */
/**
 * @typedef {{ resolve: (outcome: Outcome<Uint8Array>) => void; reject: (error: unknown) => void; intent: bigint; order: bigint; deadlineAt?: number; validate?: (bytes: Uint8Array) => unknown }} Waiter
 */
/**
 * @typedef {{ readonly slot: number; readonly kind: EntryKind }} Binding
 */
/**
 * @typedef {readonly [stream: string, lease: Lease, binding?: Binding]} Leased
 */
/**
 * @typedef {Waiter & { want: Want; args: Uint8Array; binding?: Binding; http?: HttpRequest; queue?: string; failed?: (bytes: Uint8Array) => boolean }} QueuedCall
 */
/**
 * @typedef {{ readonly id: number; stream: string; record: StreamRecord; lease: Lease; call?: Waiter; binding?: Binding; abort?: AbortController; retry?: unknown; remintOnWelcome?: boolean; connectDenied?: boolean }} Lane
 */
/**
 * @typedef {{ lane: Lane; outcome: Outcome<Uint8Array>; advance: boolean; retire?: boolean; http?: HttpReply; deliveryVersion?: bigint }} Completion
 */
/**
 * @param {Lane} lane
 * @param {Error} error
 * @returns {void}
 */
export function rejectLaneCall(lane, error) {
    const call = lane.call;
    lane.call = undefined;
    call?.reject(error);
}
/**
 * @param {FindWant} findWant
 * @param {readonly EntryKind[]} kinds
 */
export function indexBindings(findWant, kinds) {
    const bindings = kinds.map((/**
     * @returns {Binding}
     */
    (kind, slot) => ({ slot, kind })));
    return (/**
     * @param {Want} want
     * @returns {Binding | undefined}
     */
    (want) => bindings[findWant(want) ?? -1]);
}
/**
 * @typedef {ReturnType<typeof indexBindings>} FindBinding
 */
// The stored installation, or a fresh one in place of a missing or corrupt one.
/**
 * @param {Storage} storage
 * @returns {Promise<{state: Installation; reset: boolean}>}
 */
export async function readInstallation(storage) {
    /**
     * @type {Installation | null}
     */
    let state;
    try {
        state = await storage.read();
    }
    catch (error) {
        if (!(error instanceof CorruptState))
            throw error;
        state = null;
    }
    return state && intact(state) ? { state, reset: false } : { state: fresh(state?.installation), reset: true };
}
/**
 * @param {Options} options
 * @param {FindBinding} bindingFor
 * @param {Array<[string, Lease]>} leased
 * @param {Installation} state
 * @param {boolean} reset
 */
export async function loadLanes(options, bindingFor, leased, state, reset) {
    leased.push(...await leaseStreams(options.storage, state));
    if (leased.length === 0)
        throw new ClientError('StreamLeaseUnavailable');
    /**
     * @type {(bigint | undefined)[]}
     */
    const lost = [];
    const { changed, lanes } = recoverLanes(state, leased, bindingFor, intent => lost.push(intent));
    if (changed)
        await options.storage.write(state);
    if (reset)
        lost.push(undefined);
    return { lanes, lost };
}
/**
 * @param {Installation} state
 * @param {readonly Leased[]} leased
 * @param {FindBinding} bindingFor
 * @param {(intent: bigint) => void} onLost
 * @returns {{changed: boolean; lanes: Leased[]}}
 */
export function recoverLanes(state, leased, bindingFor, onLost) {
    let changed = false;
    const lanes = leased.map(([stream, lease]) => {
        const pending = state.streams[stream].pending;
        const binding = pending && !pending.http ? bindingFor(pending.want) : undefined;
        changed = recover(state, stream, binding?.kind === 'granted', onLost) || changed;
        return (/**
         * @type {const}
         */
        ([stream, lease, state.streams[stream].pending ? binding : undefined]));
    });
    return { changed, lanes };
}
// A call sent once as a LocalItem: an unrecovered entry, participating or not (RUNNER-SPEC H5, H6).
export const unrecovered = (/**
 * @param {Want} w
 */
(w) => w.recovery.tag === 'Some' && w.recovery.value.tag !== 'Recovered');
export const callSize = (/**
 * @param {QueuedCall} call
 */
(call) => unrecovered(call.want) ? localItemBytes(call.args) : callItemBytes(call.args));
/**
 * @param {Iterable<Lane>} lanes
 * @param {Iterable<QueuedCall>} local
 * @param {Iterable<QueuedCall>} queue
 * @returns {WindowWant}
 */
export function callDemand(lanes, local, queue) {
    let calls = 0, bytes = 0, head = 0;
    for (const lane of lanes) {
        const pending = lane.record.pending;
        if (!pending || pending.http)
            continue;
        calls++;
        const size = callItemBytes(pending.args);
        bytes += size;
        if (head === 0 && !pending.inflight)
            head = size;
    }
    for (const call of local) {
        calls++;
        bytes += localItemBytes(call.args);
    }
    for (const call of queue) {
        if (calls >= callsMax)
            break;
        if (call.http)
            continue;
        calls++;
        const size = callSize(call);
        bytes += size;
        if (head === 0)
            head = size;
    }
    return { calls: Math.min(calls, callsMax), byte_count: BigInt(bytes), head_bytes: head };
}
/**
 * @param {Iterable<QueuedCall>} calls
 * @param {SendWindow} window
 * @param {number} count
 * @param {number} bytes
 */
export function takeCalls(calls, window, count, bytes) {
    const room = window.available();
    /**
     * @type {QueuedCall[]}
     */
    const stored = [];
    /**
     * @type {QueuedCall[]}
     */
    const local = [];
    for (const call of calls) {
        if (call.http) {
            stored.push(call);
            continue;
        }
        const size = callSize(call);
        if (count === callsMax || BigInt(count + 1) > room.calls || BigInt(bytes + size) > room.bytes ||
            bytes + size + callHeader > window.frameMax)
            break;
        count++;
        bytes += size;
        (unrecovered(call.want) ? local : stored).push(call);
    }
    return { stored, local };
}
/**
 * @param {Iterable<Lane>} lanes
 * @param {SendWindow} window
 * @param {Extract<Phase, {tag: 'Ready'}>} phase
 */
export function takeRecovery(lanes, window, phase) {
    /**
     * @type {Lane[]}
     */
    const ready = [];
    const room = window.available();
    let count = 0, bytes = 0;
    for (const lane of lanes) {
        const pending = lane.record.pending;
        if (!pending || lane.connectDenied || (phase.attempts.get(lane.id)?.attempt.tag ?? 'Idle') !== 'Idle')
            continue;
        if (!pending.http) {
            const cost = callItemBytes(pending.args);
            if (count === callsMax || BigInt(count + 1) > room.calls || BigInt(bytes + cost) > room.bytes ||
                bytes + cost + callHeader > window.frameMax)
                break;
            count++;
            bytes += cost;
        }
        ready.push(lane);
    }
    return { ready, count, bytes };
}
/**
 * @param {StreamRecord} arg0
 * @param {bigint} installation
 * @param {bigint} now
 * @param {bigint} age
 * @returns {boolean}
 */
export function needsRemint({ id, sent, minter }, installation, now, age) {
    return !!id && !sent && minter === installation && now - id.t > age;
}
/**
 * @param {SendWindow} window
 * @param {CallItem[]} calls
 * @param {LocalItem[]} local
 * @returns {Frame | undefined}
 */
export function buildCallFrame(window, calls, local) {
    const count = calls.length + local.length;
    if (count === 0)
        return;
    window.spend(count, callBytes(calls, local));
    return { tag: 'Call', values: [calls, local] };
}
/**
 * @type {Outcome<Uint8Array>}
 */
export const deadlineRefused = { tag: 'Refused', value: { tag: 'Deadline' } };
export const expired = (/**
 * @param {Waiter | undefined} call
 * @param {number} now
 * @returns {boolean}
 */
(call, now) => call?.deadlineAt !== undefined && now >= call.deadlineAt);
/**
 * @param {Clock} clock
 * @param {number} deadline
 * @param {() => void} expire
 * @returns {() => void}
 */
export function armDeadline(clock, deadline, expire) {
    /**
     * @type {unknown}
     */
    let timer;
    const check = () => {
        const remaining = deadline - clock.now();
        if (remaining <= 0)
            expire();
        else
            timer = clock.set(check, Math.min(remaining, 2147483647));
    };
    check();
    return () => { if (timer !== undefined)
        clock.clear(timer); };
}
/**
 * @param {Clock} clock
 * @param {Omit<QueuedCall, 'resolve' | 'reject'>} args
 * @param {AbortSignal | undefined} signal
 * @param {number | undefined} deadlineMs
 * @param {(call: Waiter, why: {error?: unknown}) => void} drop
 * @returns {[QueuedCall, PendingCall<Outcome<Uint8Array>>]}
 */
export function queueWaiter(clock, args, signal, deadlineMs, drop) {
    /**
     * @type {QueuedCall}
     */
    let call = (/**
     * @type {QueuedCall}
     */
    ((/**
     * @type {unknown}
     */
    (undefined))));
    const answer = (/**
     * @type {Promise<Outcome<Uint8Array<ArrayBufferLike>>>}
     */
    (new Promise((resolve, reject) => {
        /**
         * @type {(() => void) | undefined}
         */
        let cancelDeadline;
        const cancel = () => drop(call, { error: (/**
             * @type {AbortSignal}
             */
            (signal)).reason });
        const done = () => {
            cancelDeadline?.();
            signal?.removeEventListener('abort', cancel);
        };
        call = { ...args, resolve: outcome => { done(); resolve(outcome); }, reject: error => { done(); reject(error); } };
        signal?.addEventListener('abort', cancel, { once: true });
        if (deadlineMs !== undefined) {
            call.deadlineAt = clock.now() + deadlineMs;
            cancelDeadline = armDeadline(clock, call.deadlineAt, () => drop(call, {}));
        }
    })));
    return [call, Object.assign(answer, { intent: args.intent })];
}
/**
 * @param {Want} want
 * @param {HttpRequest} request
 * @returns {string}
 */
function httpKey(want, request) {
    return JSON.stringify([want.args_fp.toString(), want.result_fp.toString(), Array.from(want.identity),
        want.recovery.tag === 'Some' ? want.recovery.value.tag : null, request.path, request.body, request.contentType]);
}
export class HttpWaiters {
    pending = (/**
     * @type {Map<string, Set<Lane>>}
     */
    (new Map()));
    /**
     * @param {Lane} lane
     * @returns {void}
     */
    add(lane, record = lane.record) {
        const pending = record.pending;
        if (!pending?.http)
            return;
        const key = httpKey(pending.want, pending.http);
        let lanes = this.pending.get(key);
        if (!lanes)
            this.pending.set(key, lanes = new Set());
        lanes.add(lane);
    }
    /**
     * @param {Lane} lane
     * @returns {void}
     */
    remove(lane) {
        const pending = lane.record.pending;
        if (!pending?.http)
            return;
        const key = httpKey(pending.want, pending.http), lanes = (/**
         * @type {Set<Lane>}
         */
        (this.pending.get(key)));
        lanes.delete(lane);
        if (lanes.size === 0)
            this.pending.delete(key);
    }
    /**
     * @param {Lane} lane
     * @param {StreamRecord} record
     * @returns {void}
     */
    replace(lane, record) {
        if (lane.record.pending?.http !== record.pending?.http) {
            this.remove(lane);
            this.add(lane, record);
        }
        lane.record = record;
    }
    /**
     * @param {Want} want
     * @param {HttpRequest} request
     * @returns {Lane | undefined}
     */
    find(want, request) {
        return this.pending.get(httpKey(want, request))?.values().next().value;
    }
}
/**
 * @param {Iterable<Lane>} lanes
 * @param {Scope | undefined} scope
 * @returns {RecoveryIdentity[]}
 */
export function owedRecoveries(lanes, scope) {
    /**
     * @type {RecoveryIdentity[]}
     */
    const owed = [];
    if (!scope)
        return owed;
    for (const { record: { id, pending, retired } } of lanes) {
        if (id && pending && !retired) {
            owed.push({ scope, intent: intentBytes(pending.intent), position: { stream: id, p: pending.p } });
        }
    }
    return owed;
}
// The lane whose in-flight WebSocket send this row answers.
/**
 * @param {ReadonlyMap<string, Lane>} lanes
 * @param {Done} row
 * @returns {Lane | undefined}
 */
export function owner(lanes, row) {
    const lane = lanes.get(streamHex(row.stream));
    const pending = lane?.record.pending;
    if (pending?.inflight && !pending.http && pending.p === row.p)
        return lane;
}
// A new call at the stream's next position. It is untouched while only this installation has held its key.
export const pendingFor = (/**
 * @param {StreamRecord} record
 * @param {QueuedCall} call
 * @param {bigint} installation
 * @returns {Pending}
 */
(record, call, installation) => ({
    p: record.next, intent: call.intent, order: call.order, want: call.want, args: call.args, slot: call.binding?.slot ?? 0, inflight: false,
    untouched: record.minter === installation, remintsLeft: 1, ...(call.http && { http: call.http }), ...(call.queue && { queue: call.queue }),
}));
/**
 * @param {Completion} arg0
 * @returns {StreamRecord}
 */
export function settledRecord({ lane, advance, retire }) {
    const { pending, ...record } = lane.record;
    const { p } = (/**
     * @type {Pending}
     */
    (pending));
    if (advance && p !== maxU64)
        record.next = p + 1n;
    if (retire || (advance && p === maxU64))
        record.retired = true;
    return record;
}
/**
 * @param {ReadonlyMap<string, Lane>} lanes
 * @param {ReadonlyMap<bigint, QueuedCall>} local
 * @param {readonly Done[]} done
 * @param {readonly LocalDone[]} replies
 * @returns {ReadonlyMap<bigint, number> | undefined}
 */
export function inspectOutcomes(lanes, local, done, replies) {
    const order = (/**
     * @type {Map<bigint, number>}
     */
    (new Map()));
    try {
        for (const [index, row] of done.entries()) {
            const lane = owner(lanes, row);
            if (!lane)
                continue;
            if (row.outcome.tag === 'InDoubt')
                return;
            order.set(lane.call?.intent ?? (/**
             * @type {Pending}
             */
            (lane.record.pending)).intent, index);
            if (row.outcome.tag === 'Returned')
                lane.call?.validate?.(row.outcome.value);
        }
        for (const [index, { id, outcome }] of replies.entries()) {
            const call = local.get(id);
            if (!call)
                continue;
            order.set(call.intent, done.length + index);
            if (outcome.tag === 'Returned')
                call.validate?.(outcome.value);
        }
        return order;
    }
    catch {
        return;
    }
}
/**
 * @param {ReadonlyMap<string, Lane>} lanes
 * @param {readonly Done[]} rows
 * @param {bigint} deliveryVersion
 * @returns {Completion[]}
 */
export function storedAnswers(lanes, rows, deliveryVersion, seen = (/**
 * @type {Set<Lane>}
 */
(new Set()))) {
    /**
     * @type {Completion[]}
     */
    const complete = [];
    for (const row of rows) {
        const lane = owner(lanes, row);
        if (!lane || seen.has(lane))
            continue;
        const { outcome } = row;
        if (outcome.tag === 'Returned' || outcome.tag === 'Failed') {
            seen.add(lane);
            complete.push({ lane, outcome, deliveryVersion, advance: lane.binding?.kind === 'transact' });
        }
    }
    return complete;
}
// The Place's keyed time: its last sample, advanced by the local clock since.
export class KeyedTime {
    clock;
    at = 0n;
    retention = 0n;
    atClock = 0;
    /**
     * @param {Clock} clock
     */
    constructor(clock) {
        this.clock = clock;
    }
    /**
     * @param {bigint} at
     * @returns {void}
     */
    sample(at, retention = this.retention) {
        this.at = at;
        this.atClock = this.clock.now();
        this.retention = retention;
    }
    /**
     * @returns {bigint}
     */
    now() {
        const at = this.at + BigInt(Math.max(0, Math.floor(this.clock.now() - this.atClock)));
        return at > maxU64 ? maxU64 : at;
    }
}
/**
 * @param {bigint} t
 * @returns {StreamId}
 */
export function mintStream(t) {
    return { t, n: crypto.getRandomValues(new BigUint64Array(1))[0] };
}
