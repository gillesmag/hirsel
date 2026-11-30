import { ClientError } from './client-api.js';
import { CorruptState, fresh, intact, leaseStreams, maxU64, recover, streamHex } from './persistence.js';
import { callBytes, callHeader, callItemBytes, callsMax, localItemBytes } from './credit.js';
import { intentBytes } from './publication-driver.js';
export function rejectLaneCall(lane, error) {
    const call = lane.call;
    lane.call = undefined;
    call?.reject(error);
}
export function indexBindings(findWant, kinds) {
    const bindings = kinds.map((kind, slot) => ({ slot, kind }));
    return (want) => bindings[findWant(want) ?? -1];
}
export async function loadLanes(options, bindingFor, leased) {
    let state, reset = false;
    try {
        state = await options.storage.read();
    }
    catch (error) {
        if (!(error instanceof CorruptState))
            throw error;
        state = null;
    }
    if (!state || !intact(state)) {
        state = fresh(state?.installation);
        reset = true;
    }
    leased.push(...await leaseStreams(options.storage, state));
    if (leased.length === 0)
        throw new ClientError('StreamLeaseUnavailable');
    const { changed, lanes } = recoverLanes(state, leased, bindingFor, () => options.onRecovered?.({ tag: 'LocallyUnknown' }));
    if (changed)
        await options.storage.write(state);
    if (reset)
        options.onRecovered?.({ tag: 'LocallyUnknown' });
    return { state, lanes };
}
function recoverLanes(state, leased, bindingFor, onLost) {
    let changed = false;
    const lanes = leased.map(([stream, lease]) => {
        const pending = state.streams[stream].pending;
        const binding = pending && !pending.http ? bindingFor(pending.want) : undefined;
        changed = recover(state, stream, binding?.kind === 'granted', onLost) || changed;
        return [stream, lease, state.streams[stream].pending ? binding : undefined];
    });
    return { changed, lanes };
}
export function timeCall(clock, observe) {
    const enqueuedAt = clock.now();
    let admittedAt, settled = false;
    return {
        admit() { admittedAt = clock.now(); },
        settle() {
            if (settled)
                return;
            settled = true;
            const timing = { enqueuedAt, ...(admittedAt !== undefined && { admittedAt }), outcomeAt: clock.now() };
            void Promise.resolve().then(() => observe(timing)).catch(() => { });
        },
    };
}
// A call sent once as a LocalItem: an unrecovered entry, participating or not (RUNNER-SPEC H5, H6).
export const unrecovered = (w) => w.recovery.tag === 'Some' && w.recovery.value.tag !== 'Recovered';
export const callSize = (call) => unrecovered(call.want) ? localItemBytes(call.args) : callItemBytes(call.args);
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
export function takeCalls(calls, window, count, bytes) {
    const room = window.available();
    const stored = [], local = [];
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
export function takeRecovery(lanes, window, phase) {
    const ready = [], room = window.available();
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
export function needsRemint({ id, sent, minter }, installation, now, age) {
    return !!id && !sent && minter === installation && now - id.t > age;
}
export function buildCallFrame(window, calls, local) {
    const count = calls.length + local.length;
    if (count === 0)
        return;
    window.spend(count, callBytes(calls, local));
    return { tag: 'Call', values: [calls, local] };
}
export const deadlineRefused = { tag: 'Refused', value: { tag: 'Deadline' } };
export const expired = (call, now) => call?.deadlineAt !== undefined && now >= call.deadlineAt;
export function armDeadline(clock, deadline, expire) {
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
export function queueWaiter(clock, args, signal, deadlineMs, drop) {
    let call;
    const answer = new Promise((resolve, reject) => {
        let cancelDeadline;
        const cancel = () => drop(call, { error: signal.reason });
        const done = () => {
            cancelDeadline?.();
            signal?.removeEventListener('abort', cancel);
            call.timing?.settle();
        };
        call = { ...args, resolve: outcome => { done(); resolve(outcome); }, reject: error => { done(); reject(error); } };
        signal?.addEventListener('abort', cancel, { once: true });
        if (deadlineMs !== undefined) {
            call.deadlineAt = clock.now() + deadlineMs;
            cancelDeadline = armDeadline(clock, call.deadlineAt, () => drop(call, {}));
        }
    });
    return [call, Object.assign(answer, { intent: args.intent })];
}
function httpKey(want, request) {
    return JSON.stringify([want.args_fp.toString(), want.result_fp.toString(), Array.from(want.identity),
        want.recovery.tag === 'Some' ? want.recovery.value.tag : null, request.path, request.body]);
}
export class HttpWaiters {
    pending = new Map();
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
    remove(lane) {
        const pending = lane.record.pending;
        if (!pending?.http)
            return;
        const key = httpKey(pending.want, pending.http), lanes = this.pending.get(key);
        lanes.delete(lane);
        if (lanes.size === 0)
            this.pending.delete(key);
    }
    replace(lane, record) {
        if (lane.record.pending?.http !== record.pending?.http) {
            this.remove(lane);
            this.add(lane, record);
        }
        lane.record = record;
    }
    find(want, request) {
        return this.pending.get(httpKey(want, request))?.values().next().value;
    }
}
export function owedRecoveries(lanes, scope) {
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
export function owner(lanes, row) {
    const lane = lanes.get(streamHex(row.stream));
    const pending = lane?.record.pending;
    if (pending?.inflight && !pending.http && pending.p === row.p)
        return lane;
}
// A new call at the stream's next position. It is untouched while only this installation has held its key.
export const pendingFor = (record, call, installation) => ({
    p: record.next, intent: call.intent, order: call.order, want: call.want, args: call.args, slot: call.binding?.slot ?? 0, inflight: false,
    untouched: record.minter === installation, remintsLeft: 1, ...(call.http && { http: call.http }),
});
export function settledRecord({ lane, advance, retire }) {
    const { pending, ...record } = lane.record;
    const { p } = pending;
    if (advance && p !== maxU64)
        record.next = p + 1n;
    if (retire || (advance && p === maxU64))
        record.retired = true;
    return record;
}
export function inspectOutcomes(lanes, local, done, replies) {
    const order = new Map();
    try {
        for (const [index, row] of done.entries()) {
            const lane = owner(lanes, row);
            if (!lane)
                continue;
            if (row.outcome.tag === 'InDoubt')
                return;
            order.set(lane.call?.intent ?? lane.record.pending.intent, index);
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
export function storedAnswers(lanes, rows, deliveryVersion, seen = new Set()) {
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
