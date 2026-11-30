import { eventCallback } from './event.js';
import { frameFits } from './kernel.js';
import { current } from './state.js';
const maxU64 = 0xffffffffffffffffn;
export function intentBytes(intent) {
    const bytes = new Uint8Array(16), view = new DataView(bytes.buffer);
    view.setBigUint64(0, intent >> 64n);
    view.setBigUint64(8, intent & maxU64);
    return bytes;
}
export function codecFate({ intent, deliveryVersion, outcome }) {
    return { intent: intentBytes(intent), outcome: outcome.tag === 'LocallyUnknown' ? { tag: 'LocallyUnknown' }
            : deliveryVersion !== undefined ? { tag: 'Runner', values: [outcome, deliveryVersion] }
                : { tag: 'LocalRefusal', value: outcome.tag } };
}
export class PublicationDriver {
    subscriptions;
    session;
    observers = new Set();
    deliveries;
    version;
    terminal = false;
    constructor(subscriptions, session) {
        this.subscriptions = subscriptions;
        this.session = session;
    }
    observe(listener) {
        this.observers.add(listener);
        return () => this.observers.delete(listener);
    }
    emit(unit, frame, groups = [], owed) {
        const fates = unit.tag === 'Room' ? [] : unit.fates.map(codecFate);
        const version = (at) => at === undefined ? { tag: 'None' } : { tag: 'Some', value: at };
        let encoded;
        switch (unit.tag) {
            case 'Batch':
                encoded = { tag: 'Batch', value: { version: version(unit.version), groups, fates } };
                break;
            case 'Gap':
                encoded = { tag: 'Gap', value: { after: version(unit.after), handles: [...unit.handles], fates } };
                break;
            case 'Room':
                encoded = { tag: 'Room', value: [...unit.parts] };
                break;
            case 'Ended': {
                const reason = unit.handle !== undefined && typeof unit.reason !== 'string'
                    ? { tag: 'Subscription', values: [unit.handle, unit.reason] }
                    : unit.reason === 'Fenced' || unit.reason === 'StorageUnavailable'
                        ? { tag: unit.reason } : { tag: 'Closed' };
                encoded = { tag: 'Ended', value: { reason, fates } };
                break;
            }
        }
        this.session.reduce({ tag: 'Offer', unit: encoded, frame, owed });
        this.publishPage(unit);
    }
    publishPage(unit) {
        const budget = this.session.state().open.hard;
        const pulled = this.session.reduce({ tag: 'Host', value: { tag: 'Pull', value: budget } }).pull;
        if (pulled.tag !== 'Some' || pulled.value.tag !== 'Page')
            return;
        const { id, unit: page } = pulled.value.value;
        try {
            const visible = page.tag === 'Ended' && page.value.reason.tag === 'Capacity'
                ? { tag: 'Ended', reason: 'Capacity', fates: [], capacity: page.value.reason.value } : unit;
            for (const listen of [...this.observers])
                eventCallback(() => listen(visible), this.session.diagnostic);
        }
        finally {
            this.session.reduce({ tag: 'Host', value: { tag: 'Release', value: id } });
        }
    }
    end(phase) {
        if (!this.terminal && (phase.tag === 'Closed' || phase.tag === 'Fenced' || phase.tag === 'StorageUnavailable')) {
            this.terminal = true;
            this.emit({ tag: 'Ended', reason: phase.tag, fates: [] });
        }
    }
    invalidate() {
        const after = this.version;
        const { handles, events } = this.subscriptions.clear();
        this.version = undefined;
        if (handles.length)
            this.emit({ tag: 'Gap', after, handles, events, fates: [] });
    }
    async capacity(frame, epoch) {
        this.terminal = true;
        this.invalidate();
        this.emit({ tag: 'Ended', reason: 'Capacity', fates: [] }, frame, [], this.session.owed());
        await this.session.incompatible(1009, epoch);
    }
    async rawCapacity(bytes, epoch) {
        if (!current(this.session.phase(), { epoch }))
            return;
        this.terminal = true;
        this.invalidate();
        this.session.reduce({ tag: 'Overflow', required: { bytes, work: 0n }, owed: this.session.owed() });
        this.publishPage({ tag: 'Ended', reason: 'Capacity', fates: [] });
        await this.session.incompatible(1009, epoch);
    }
    async receiveAdjacent(frames, epoch) {
        if (!current(this.session.phase(), { epoch }) || frames.length === 0)
            return;
        const phase = this.session.phase();
        if (phase.tag !== 'Ready') {
            for (const frame of frames)
                await this.session.run({ tag: 'Frame', frame, epoch });
            return;
        }
        // One driver write can settle several units. Each owns its frame's version
        // before the write and is published in receive order after it completes.
        const byFrame = [], seen = new Set();
        let prior = phase.version;
        for (const frame of frames) {
            const [version, , rows] = frame.values;
            if (!frameFits(this.session.state(), frame)) {
                await this.receiveAdjacent(frames.slice(0, byFrame.length), epoch);
                await this.capacity(frame, epoch);
                return;
            }
            if (version < prior || !this.session.inspectOutcomes(rows, [])) {
                // These were separate frames. The valid predecessors still have to publish.
                await this.receiveAdjacent(frames.slice(0, byFrame.length), epoch);
                await this.session.incompatible(1008, epoch);
                return;
            }
            prior = version;
            byFrame.push(this.session.storedAnswers(rows, version, seen));
        }
        this.deliveries = [];
        await this.session.complete(byFrame.flat());
        const deliveries = this.takeDeliveries();
        if (!current(this.session.phase(), { epoch }))
            return;
        let cursor = 0;
        for (const [index, frame] of frames.entries()) {
            const version = frame.values[0];
            await this.session.run({ tag: 'PublishedVersion', epoch, version });
            this.version = version;
            const own = deliveries.slice(cursor, cursor += byFrame[index].length);
            this.publishBatch(version, [], [], own, frame);
        }
        this.subscriptions.flushRooms();
        this.session.pump();
    }
    async receive(frame, epoch) {
        if (!frameFits(this.session.state(), frame)) {
            await this.capacity(frame, epoch);
            return;
        }
        if (frame.tag === 'Batch') {
            const [version, , outcomes, local] = frame.values;
            let staged;
            try {
                staged = this.subscriptions.stage(frame);
            }
            catch {
                await this.session.incompatible(1007, epoch);
                return;
            }
            const order = this.session.inspectOutcomes(outcomes, local);
            if (!staged || !order) {
                await this.session.incompatible(1008, epoch);
                return;
            }
            this.deliveries = [];
            await this.session.outcomes(outcomes, version);
            this.localOutcomes(local, version);
            const delivered = this.takeDeliveries(order);
            if (!current(this.session.phase(), { epoch })) {
                this.publishBatch(version, [], [], delivered);
                return;
            }
            await this.session.run({ tag: 'PublishedVersion', epoch, version });
            this.version = version;
            const { content, seatLosses } = this.subscriptions.commit(staged);
            for (const notify of seatLosses)
                eventCallback(notify, this.session.diagnostic);
            this.publishBatch(version, content, staged.events, delivered, frame, staged.groups);
        }
        else if (frame.tag === 'Reset') {
            const [version, outcomes, local] = frame.values;
            const order = this.session.inspectOutcomes(outcomes, local);
            if (!order) {
                await this.session.incompatible(1008, epoch);
                return;
            }
            this.deliveries = [];
            await this.session.outcomes(outcomes, version);
            this.localOutcomes(local, version);
            const delivered = this.takeDeliveries(order);
            const after = this.version;
            this.session.reduce({ tag: 'RetireInstances' });
            const { handles, events } = this.subscriptions.clear();
            this.version = undefined;
            this.emit({ tag: 'Gap', after, handles, events, fates: delivered.map(row => row.fate) }, frame);
            this.deliver(delivered);
            if (current(this.session.phase(), { epoch })) {
                await this.session.run({ tag: 'PublishedVersion', epoch, version });
                await this.session.resubscribe();
            }
        }
        else if (frame.tag === 'Live') {
            const incoming = this.subscriptions.receiveLive(frame.value);
            if ('code' in incoming)
                await this.session.incompatible(incoming.code, epoch);
            else
                this.emit({ tag: 'Room', parts: incoming.parts }, frame);
        }
        else if (frame.tag === 'Ended') {
            const [id, reason] = frame.values;
            const sub = this.subscriptions.find(id);
            if (sub) {
                this.subscriptions.remove(sub);
                this.emit({ tag: 'Ended', handle: sub.handle, reason, fates: [] }, frame);
            }
        }
    }
    record(delivery) {
        if (this.deliveries)
            this.deliveries.push(delivery);
        else
            this.publishBatch(undefined, [], [], [delivery]);
    }
    reject(call, error) {
        this.record({ fate: { intent: call.intent, outcome: { tag: 'LocallyUnknown' } }, detached: true });
        call.reject(error);
    }
    localOutcomes(rows, version) {
        for (const { id, outcome } of rows) {
            if (outcome.tag === 'Abandoned')
                this.session.finishLocal(id, { tag: 'LocallyUnknown' });
            else
                this.session.finishLocal(id, outcome, version);
        }
    }
    takeDeliveries(order) {
        const rows = this.deliveries ?? [];
        this.deliveries = undefined;
        if (order)
            rows.sort(({ fate: a }, { fate: b }) => (order.get(a.intent) ?? Number.MAX_SAFE_INTEGER) - (order.get(b.intent) ?? Number.MAX_SAFE_INTEGER));
        return rows;
    }
    publishBatch(version, content, events, deliveries, frame, groups) {
        this.emit({ tag: 'Batch', ...(version !== undefined && { version }), content, events, fates: deliveries.map(row => row.fate) }, frame, groups);
        this.deliver(deliveries);
    }
    deliver(deliveries) {
        for (const { fate, call, detached } of deliveries) {
            if (call)
                call.resolve(fate.outcome);
            else if (!detached)
                this.session.recovered(fate.outcome);
        }
    }
}
