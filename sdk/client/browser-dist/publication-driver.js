import { eventCallback } from './event.js';
/**
 * @import {BatchFrame, Sub} from './image.js'
 */
/**
 * @import {KernelEvent, KernelState, Transition} from './kernel.js'
 */
import { frameFits } from './kernel.js';
/**
 * @import {Completion, Lane, Waiter} from './lanes.js'
 */
/**
 * @import {Outcome} from './outcome.js'
 */
/**
 * @import {Option} from './protocol/codec.js'
 */
/**
 * @import {Done, Frame, LocalDone} from './protocol/frame.js'
 */
/**
 * @import {EndReason, Fate as CodecFate, Publication as CodecPublication, RecoveryIdentity} from './protocol/step.js'
 */
/**
 * @import {Fate, Publication} from './publication.js'
 */
/**
 * @import {Event, Phase} from './state.js'
 */
import { current } from './state.js';
/**
 * @import {Subscriptions} from './subscriptions.js'
 */
const maxU64 = 0xffffffffffffffffn;
/**
 * @typedef {Extract<Frame, {tag: 'Batch' | 'Reset' | 'Live' | 'Ended' | 'SendCredit' | 'LatestPosition'}>} Update
 */
/**
 * @param {bigint} intent
 * @returns {Uint8Array}
 */
export function intentBytes(intent) {
    const bytes = new Uint8Array(16), view = new DataView(bytes.buffer);
    view.setBigUint64(0, intent >> 64n);
    view.setBigUint64(8, intent & maxU64);
    return bytes;
}
/**
 * @param {Fate} arg0
 * @returns {CodecFate}
 */
export function codecFate({ intent, deliveryVersion, outcome, localRefusal }) {
    return { intent: intentBytes(intent), outcome: outcome.tag === 'LocallyUnknown' ? { tag: 'LocallyUnknown' }
            : deliveryVersion !== undefined ? { tag: 'Runner', values: [outcome, deliveryVersion] }
                : { tag: 'LocalRefusal', value: localRefusal ?? outcome.tag } };
}
/**
 * @typedef {{ readonly fate: Fate; readonly call?: Waiter }} Delivery
 */
/**
 * @typedef {{ phase(): Phase; state(): KernelState; owed(): RecoveryIdentity[]; run(event: Event): Promise<void>; reduce(event: KernelEvent): Transition; inspectOutcomes(done: readonly Done[], local: readonly LocalDone[]): ReadonlyMap<bigint, number> | undefined; storedAnswers(rows: readonly Done[], version: bigint, seen: Set<Lane>): Completion[]; complete(done: readonly Completion[]): Promise<void>; outcomes(rows: readonly Done[], version: bigint): Promise<void>; finishLocal(id: bigint, outcome: Outcome<Uint8Array>, version?: bigint): Promise<void>; incompatible(code: number, epoch: number): Promise<void>; resubscribe(): Promise<void>; pump(): void; published(subs: readonly Sub[]): void }} Session
 */
export class PublicationDriver {
    subscriptions;
    session;
    observers = (/**
     * @type {Set<(unit: Publication) => void>}
     */
    (new Set()));
    /**
     * @type {(Delivery[]) | undefined}
     */
    deliveries;
    /**
     * @type {(bigint) | undefined}
     */
    version;
    terminal = false;
    // Counts invalidations, so a frame staged before one publishes none of its content after it.
    cleared = 0;
    /**
     * @param {Subscriptions} subscriptions
     * @param {Session} session
     */
    constructor(subscriptions, session) {
        this.subscriptions = subscriptions;
        this.session = session;
    }
    /**
     * @param {(unit: Publication) => void} listener
     * @returns {() => void}
     */
    observe(listener) {
        this.observers.add(listener);
        return () => this.observers.delete(listener);
    }
    /**
     * @param {Publication} unit
     * @param {Frame} [frame]
     * @param {Extract<CodecPublication, {tag: 'Batch'}>['value']['groups']} [groups]
     * @param {RecoveryIdentity[]} [owed]
     * @returns {void}
     */
    emit(unit, frame, groups = [], owed) {
        const fates = unit.tag === 'Room' || unit.tag === 'Latest' ? [] : unit.fates.map(codecFate);
        const version = (/**
         * @param {bigint} [at]
         * @returns {Option<bigint>}
         */
        (at) => at === undefined ? { tag: 'None' } : { tag: 'Some', value: at });
        /**
         * @type {CodecPublication}
         */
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
            case 'Latest':
                encoded = { tag: 'Latest', values: [unit.stream, unit.latest
                            ? { tag: 'Some', value: [unit.latest.position, unit.latest.digest] } : { tag: 'None' }] };
                break;
            case 'Ended': {
                /**
                 * @type {EndReason}
                 */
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
    /**
     * @param {Publication} unit
     * @returns {void}
     */
    publishPage(unit) {
        const budget = (/**
         * @type {import("./kernel.js").Open}
         */
        (this.session.state().open)).hard;
        const pulled = this.session.reduce({ tag: 'Host', value: { tag: 'Pull', value: budget } }).pull;
        if (pulled.tag !== 'Some' || pulled.value.tag !== 'Page')
            return;
        const { id, unit: page } = pulled.value.value;
        try {
            /**
             * @type {Publication}
             */
            const visible = page.tag === 'Ended' && page.value.reason.tag === 'Capacity'
                ? { tag: 'Ended', reason: 'Capacity', fates: [], capacity: page.value.reason.value } : unit;
            for (const listen of [...this.observers])
                eventCallback(() => listen(visible));
        }
        finally {
            this.session.reduce({ tag: 'Host', value: { tag: 'Release', value: id } });
        }
    }
    /**
     * @param {Phase} phase
     * @returns {void}
     */
    end(phase) {
        if (!this.terminal && (phase.tag === 'Closed' || phase.tag === 'Fenced' || phase.tag === 'StorageUnavailable')) {
            this.terminal = true;
            this.emit({ tag: 'Ended', reason: phase.tag, fates: [] });
        }
    }
    /**
     * @returns {void}
     */
    invalidate() {
        this.cleared++;
        const after = this.version;
        const { handles, events } = this.subscriptions.clear();
        this.subscriptions.credit.reset();
        this.version = undefined;
        if (handles.length)
            this.emit({ tag: 'Gap', after, handles, events, fates: [] });
    }
    /**
     * @param {Update} frame
     * @param {number} epoch
     * @returns {Promise<void>}
     */
    async capacity(frame, epoch) {
        this.terminal = true;
        this.invalidate();
        this.emit({ tag: 'Ended', reason: 'Capacity', fates: [] }, frame, [], this.session.owed());
        await this.session.incompatible(1009, epoch);
    }
    /**
     * @param {bigint} bytes
     * @param {number} epoch
     * @returns {Promise<void>}
     */
    async rawCapacity(bytes, epoch) {
        if (!current(this.session.phase(), { epoch }))
            return;
        this.terminal = true;
        this.invalidate();
        this.session.reduce({ tag: 'Overflow', required: { bytes, work: 0n }, owed: this.session.owed() });
        this.publishPage({ tag: 'Ended', reason: 'Capacity', fates: [] });
        await this.session.incompatible(1009, epoch);
    }
    /**
     * @param {readonly BatchFrame[]} frames
     * @param {number} epoch
     * @returns {Promise<void>}
     */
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
        /**
         * @type {Completion[][]}
         */
        const byFrame = [];
        // One driver write can settle several units. Each owns its frame's version
        // before the write and is published in receive order after it completes.
        const seen = (/**
         * @type {Set<Lane>}
         */
        (new Set()));
        let prior = phase.version;
        for (const frame of frames) {
            const [version, , , , rows] = frame.values;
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
    /**
     * @param {Update} frame
     * @param {number} epoch
     * @returns {Promise<void>}
     */
    async receive(frame, epoch) {
        if (!frameFits(this.session.state(), frame)) {
            await this.capacity(frame, epoch);
            return;
        }
        if (frame.tag === 'Batch') {
            const [version, , , , outcomes, local] = frame.values;
            /**
             * @type {ReturnType<Subscriptions['stage']>}
             */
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
            const { cleared } = this;
            this.deliveries = [];
            await this.session.outcomes(outcomes, version);
            if (local.length !== 0)
                await this.localOutcomes(local, version);
            const delivered = this.takeDeliveries(order);
            if (!current(this.session.phase(), { epoch }) || cleared !== this.cleared) {
                this.publishBatch(version, [], [], delivered);
                return;
            }
            await this.session.run({ tag: 'PublishedVersion', epoch, version });
            this.version = version;
            const { content, seatLosses, subs } = this.subscriptions.commit(staged);
            for (const notify of seatLosses)
                eventCallback(notify);
            this.publishBatch(version, content, staged.events, delivered, frame, staged.groups);
            this.session.published(subs);
        }
        else if (frame.tag === 'Reset') {
            const [version, , , outcomes, local] = frame.values;
            const order = this.session.inspectOutcomes(outcomes, local);
            if (!order) {
                await this.session.incompatible(1008, epoch);
                return;
            }
            this.deliveries = [];
            await this.session.outcomes(outcomes, version);
            if (local.length !== 0)
                await this.localOutcomes(local, version);
            const delivered = this.takeDeliveries(order);
            const after = this.version;
            this.session.reduce({ tag: 'RetireInstances' });
            const { handles, events } = this.subscriptions.clear();
            this.version = undefined;
            if (current(this.session.phase(), { epoch })) {
                await this.session.run({ tag: 'PublishedVersion', epoch, version });
            }
            this.emit({ tag: 'Gap', after, handles, events, fates: delivered.map(row => row.fate) }, frame);
            this.deliver(delivered);
            if (current(this.session.phase(), { epoch })) {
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
        else if (frame.tag === 'SendCredit') {
            this.subscriptions.credit.raise(frame.value);
        }
        else if (frame.tag === 'LatestPosition') {
            // The answer names the stream of the one outstanding ask; its digest is a SHA-256.
            const [stream, answer] = frame.values, asked = this.session.state().latest;
            const latest = answer.tag === 'Some' ? { position: answer.value[0], digest: answer.value[1] } : undefined;
            if (!asked || asked.t !== stream.t || asked.n !== stream.n || (latest && latest.digest.byteLength !== 32)) {
                await this.session.incompatible(1008, epoch);
                return;
            }
            this.emit({ tag: 'Latest', stream, ...(latest && { latest }) }, frame);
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
    /**
     * @param {Delivery} delivery
     * @returns {void}
     */
    record(delivery) {
        if (this.deliveries)
            this.deliveries.push(delivery);
        else
            this.publishBatch(undefined, [], [], [delivery]);
    }
    /**
     * @param {Waiter} call
     * @param {unknown} error
     * @returns {void}
     */
    reject(call, error) {
        this.record({ fate: { intent: call.intent, outcome: { tag: 'LocallyUnknown' } } });
        call.reject(error);
    }
    /**
     * @param {readonly LocalDone[]} rows
     * @param {bigint} version
     * @returns {Promise<void>}
     */
    async localOutcomes(rows, version) {
        for (const { id, outcome } of rows) {
            if (outcome.tag === 'Abandoned')
                await this.session.finishLocal(id, { tag: 'LocallyUnknown' });
            else
                await this.session.finishLocal(id, outcome, version);
        }
    }
    /**
     * @param {ReadonlyMap<bigint, number>} [order]
     * @returns {Delivery[]}
     */
    takeDeliveries(order) {
        const rows = this.deliveries ?? [];
        this.deliveries = undefined;
        if (order)
            rows.sort(({ fate: a }, { fate: b }) => (order.get(a.intent) ?? Number.MAX_SAFE_INTEGER) - (order.get(b.intent) ?? Number.MAX_SAFE_INTEGER));
        return rows;
    }
    /**
     * @param {bigint | undefined} version
     * @param {Extract<Publication, {tag: 'Batch'}>['content']} content
     * @param {Extract<Publication, {tag: 'Batch'}>['events']} events
     * @param {readonly Delivery[]} deliveries
     * @param {Frame} [frame]
     * @param {Extract<CodecPublication, {tag: 'Batch'}>['value']['groups']} [groups]
     * @returns {void}
     */
    publishBatch(version, content, events, deliveries, frame, groups) {
        this.emit({ tag: 'Batch', ...(version !== undefined && { version }), content, events, fates: deliveries.map(row => row.fate) }, frame, groups);
        this.deliver(deliveries);
    }
    /**
     * @param {readonly Delivery[]} deliveries
     * @returns {void}
     */
    deliver(deliveries) {
        for (const { fate, call } of deliveries)
            call?.resolve(fate.outcome);
    }
}
