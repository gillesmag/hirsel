import { ClientError } from './client-api.js';
import { sameWant } from './bindings.js';
export { copyWant, sameWant } from './bindings.js';
import { CorruptState, fresh, intact, leaseStreams, maxU64, recover, replaceRecords } from './persistence.js';
import { callHeader, callItemBytes, callsMax, localItemBytes } from './credit.js';
export function rejectLaneCall(lane, error) {
    const call = lane.call;
    lane.call = undefined;
    call?.reject(error);
}
export function resolveBinding(wants, kinds, want) {
    const slot = wants.findIndex(w => sameWant(w, want));
    const kind = kinds[slot];
    if (kind !== undefined)
        return { slot, kind };
}
export async function loadLanes(options, wants, kinds, leased) {
    let state, reset = false;
    try {
        state = await options.storage.read(replaceRecords);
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
    const { changed, lanes } = recoverLanes(state, leased, wants, kinds, () => options.onRecovered?.({ tag: 'LocallyUnknown' }));
    if (changed)
        await options.storage.write(state, replaceRecords);
    if (reset)
        options.onRecovered?.({ tag: 'LocallyUnknown' });
    return { state, lanes };
}
function recoverLanes(state, leased, wants, kinds, onLost) {
    let changed = false;
    const lanes = leased.map(([stream, lease]) => {
        const pending = state.streams[stream].pending;
        const binding = pending && !pending.http ? resolveBinding(wants, kinds, pending.want) : undefined;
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
export function takeCalls(calls, window) {
    const room = window.available();
    const stored = [], local = [];
    let count = 0, bytes = 0;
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
export function buildCallFrame(window, calls, local) {
    const count = calls.length + local.length;
    if (count === 0)
        return;
    const bytes = calls.reduce((sum, item) => sum + callItemBytes(item.arg), 0)
        + local.reduce((sum, item) => sum + localItemBytes(item.arg), 0);
    window.spend(count, bytes);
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
export function waitingHttp(lanes, want, request) {
    for (const lane of lanes) {
        const { pending } = lane.record;
        if (pending?.http && sameWant(pending.want, want) &&
            pending.http.path === request.path && pending.http.body === request.body)
            return lane;
    }
}
// The lane whose in-flight WebSocket send this row answers.
export const owner = (lanes, row) => [...lanes].find(({ record: { pending, id } }) => pending?.inflight && !pending.http && row.stream.t === id?.t && row.stream.n === id.n && row.p === pending.p);
// A new call at the stream's next position. It is untouched while only this installation has held its key.
export const pendingFor = (record, call, installation) => ({
    p: record.next, intent: call.intent, order: call.order, want: call.want, args: call.args, slot: call.binding?.slot ?? 0, inflight: false,
    untouched: record.minter === installation, remintsLeft: 1, ...(call.http && { http: call.http }),
});
export function settle(state, { lane, advance, retire }) {
    const { pending, ...record } = state.streams[lane.stream];
    const { p } = pending;
    if (advance && p !== maxU64)
        record.next = p + 1n;
    if (retire || (advance && p === maxU64))
        record.retired = true;
    state.streams[lane.stream] = record;
}
export function inspectOutcomes(lanes, local, done, replies) {
    const all = [...lanes], order = new Map();
    try {
        for (const [index, row] of done.entries()) {
            const lane = owner(all, row);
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
    const available = [...lanes];
    const complete = [];
    for (const row of rows) {
        const lane = owner(available, row);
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
