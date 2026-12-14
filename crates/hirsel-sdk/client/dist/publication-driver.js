/**
 * @import {Item} from './queues.js'
 */
/**
 * @import {QueueReply} from './protocol/frame.js'
 */
import { eventCallback } from './event.js';
import { empty } from './fifo.js';
/**
 * @import {BatchFrame, Proof, Sub} from './image.js'
 */
/**
 * @import {KernelEvent, KernelState, Transition} from './kernel.js'
 */
import { frameFitCost, frameFits, publishBatchDirect, releaseBatchDirect } from './kernel.js';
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
 * @import {CallCredit, Done, Frame, LocalDone, Round} from './protocol/frame.js'
 */
/**
 * @import {EndReason, Fate as CodecFate, Publication as CodecPublication, RecoveryIdentity} from './protocol/step.js'
 */
/**
 * @import {Fate, Publication} from './publication.js'
 */
import { fatePositions } from './publication.js';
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
 * @param {KernelState} state
 * @returns {CodecFate}
 */
function codecFate({ intent, deliveryVersion, outcome, localRefusal }, state) {
    const stored = state.pending.get(intent)?.intent;
    return { intent: stored && stored.byteLength === 16 ? stored : intentBytes(intent), outcome: outcome.tag === 'LocallyUnknown' ? { tag: 'LocallyUnknown' }
            : deliveryVersion !== undefined ? { tag: 'Runner', values: [outcome, deliveryVersion] }
                : { tag: 'LocalRefusal', value: localRefusal ?? outcome.tag } };
}
/**
 * @typedef {{ readonly fate: Fate; readonly call?: Waiter }} Delivery
 */
/**
 * @typedef {{ readonly plainReduce: boolean; phase(): Phase; state(): KernelState; owed(): RecoveryIdentity[]; run(event: Event): Promise<void>; reduce(event: KernelEvent): Transition; publishVersion(epoch: number, version: bigint): void; inspectOutcomes(done: readonly Done[], local: readonly LocalDone[]): ReadonlyMap<bigint, number> | undefined; collectAnswers(rows: readonly Done[], version: bigint, seen: Set<Lane>, out: Completion[]): void; complete(done: readonly Completion[]): Promise<void>; outcomes(rows: readonly Done[], version: bigint): Promise<void>; adjacent(frames: readonly BatchFrame[], publish: (frame: BatchFrame) => boolean | Promise<boolean>): boolean | undefined | Promise<boolean | undefined>; handoff(publish: () => boolean): boolean | Promise<boolean>; ordered(rows: readonly QueueReply[], version: bigint): Promise<boolean>; finishLocal(id: bigint, outcome: Outcome<Uint8Array>, version?: bigint): Promise<void>; incompatible(code: number, epoch: number): Promise<void>; resubscribe(): Promise<void>; applyCredit(grant: CallCredit): void; pump(): void; queueOf(handle: bigint): bigint | undefined; published(subs: readonly Sub[]): void; suspend(): Promise<void> }} Session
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
     * @type {Delivery[]}
     */
    scratchDeliveries = [];
    /**
     * @type {Array<{fate: {intent: bigint; outcome: Outcome<Uint8Array>; deliveryVersion: bigint}; call: Waiter}>}
     */
    deliveryPool = [];
    deliveryPoolUsed = 0;
    /**
     * @type {Completion[]}
     */
    completions = [];
    /**
     * @type {number[]}
     */
    batchEnds = [];
    /**
     * @type {number[]}
     */
    scratchFrameCosts = [];
    seen = (/**
     * @type {Set<Lane>}
     */
    (new Set()));
    adjacentEpoch = 0;
    adjacentIndex = 0;
    /**
     * @type {(bigint) | undefined}
     */
    pendingVersion;
    /**
     * @type {(BatchFrame) | undefined}
     */
    pendingFrame;
    /**
     * @type {(number) | undefined}
     */
    pendingBytes;
    /**
     * @type {(bigint) | undefined}
     */
    version;
    // The queue progress the Rounds have reported since the last Reset or transport loss, by queue token.
    /**
     * @type {Proof}
     */
    progress = new Map();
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
     * @returns {boolean}
     */
    emit(unit, frame, groups = [], owed) {
        const fates = unit.tag === 'Room' || unit.tag === 'Latest' ? [] : unit.fates.map(fate => codecFate(fate, this.session.state()));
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
        this.session.reduce({ tag: 'Offer', unit: encoded, fates: 'fates' in unit ? unit.fates : undefined, frame, owed });
        return this.publishPage(unit);
    }
    /**
     * @param {Publication} unit
     * @returns {boolean}
     */
    publishPage(unit) {
        const budget = (/**
         * @type {import("./kernel.js").Open}
         */
        (this.session.state().open)).hard;
        const pulled = this.session.reduce({ tag: 'Host', value: { tag: 'Pull', value: budget } }).pull;
        if (pulled.tag !== 'Some' || pulled.value.tag !== 'Page')
            return false;
        const { id, unit: page } = pulled.value.value;
        try {
            /**
             * @type {Publication}
             */
            const visible = page.tag === 'Ended' && page.value.reason.tag === 'Capacity'
                ? { tag: 'Ended', reason: 'Capacity', fates: [], capacity: page.value.reason.value } : unit;
            for (const listen of [...this.observers])
                eventCallback(() => listen(visible));
            return visible === unit;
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
        this.progress = new Map();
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
     * @returns {void}
     */
    clearScratchDeliveries() {
        const used = this.deliveryPoolUsed;
        if (used !== 0) {
            for (let i = 0; i < used; i++) {
                const slot = this.deliveryPool[i];
                slot.call = (/**
                 * @type {Waiter}
                 */
                ((/**
                 * @type {unknown}
                 */
                (undefined))));
                slot.fate.outcome = (/**
                 * @type {Outcome<Uint8Array>}
                 */
                ((/**
                 * @type {unknown}
                 */
                (undefined))));
            }
            this.deliveryPoolUsed = 0;
        }
        if (this.scratchDeliveries.length !== 0)
            empty(this.scratchDeliveries);
    }
    commitAdjacentBatch = (/**
     * @returns {boolean}
     */
    () => {
        return this.publishBatch(this.pendingVersion, emptyContent, emptyEvents, this.scratchDeliveries, this.pendingFrame, undefined, this.pendingBytes);
    });
    publishAdjacentUnit = (/**
     * @param {BatchFrame} frame
     * @returns {boolean | Promise<boolean>}
     */
    (frame) => {
        const epoch = this.adjacentEpoch;
        const version = frame.values[0];
        if (this.session.phase().epoch !== epoch) {
            this.clearScratchDeliveries();
            return false;
        }
        const credit = frame.values[7];
        if (credit.tag === 'Some')
            this.session.applyCredit(credit.value);
        this.session.publishVersion(epoch, version);
        this.version = version;
        this.pendingVersion = version;
        this.pendingFrame = frame;
        this.pendingBytes = this.scratchFrameCosts[this.adjacentIndex++];
        const done = this.session.handoff(this.commitAdjacentBatch);
        if (done !== true && done !== false && done instanceof Promise) {
            return done.finally(() => {
                this.clearScratchDeliveries();
                this.pendingFrame = undefined;
                this.pendingBytes = undefined;
            });
        }
        this.clearScratchDeliveries();
        this.pendingFrame = undefined;
        this.pendingBytes = undefined;
        return done;
    });
    /**
     * @param {readonly BatchFrame[]} frames
     * @param {number} count
     * @param {bigint} prior
     * @param {number} epoch
     * @param {boolean | undefined} ok
     * @returns {void | Promise<void>}
     */
    finishAdjacent(frames, count, prior, epoch, ok) {
        this.deliveries = undefined;
        this.clearScratchDeliveries();
        this.pendingFrame = undefined;
        this.pendingBytes = undefined;
        if (ok === undefined)
            return this.receiveAdjacentFallback(frames, count, prior, epoch);
        if (!ok)
            return this.session.incompatible(1008, epoch);
        if (count < frames.length) {
            if (frames[count].values[0] < prior)
                return this.session.incompatible(1008, epoch);
            return this.capacity(frames[count], epoch);
        }
        this.subscriptions.flushRooms();
        this.session.pump();
    }
    /**
     * @param {readonly BatchFrame[]} frames
     * @param {number} epoch
     * @returns {void | Promise<void>}
     */
    receiveAdjacent(frames, epoch) {
        const phase = this.session.phase();
        if (phase.epoch !== epoch || frames.length === 0)
            return;
        if (phase.tag !== 'Ready')
            return this.receiveAdjacentNotReady(frames, epoch);
        if (frames[0].values[6].length) {
            let count = 0, prior = phase.version;
            const state = this.session.state();
            const costs = this.scratchFrameCosts;
            for (let i = 0; i < frames.length; i++) {
                const frame = frames[i];
                if (frame.values[0] < prior)
                    break;
                const bytes = frameFitCost(state, frame);
                if (bytes < 0)
                    break;
                costs[count] = bytes;
                prior = frame.values[0];
                count++;
            }
            if (count) {
                this.adjacentEpoch = epoch;
                this.adjacentIndex = 0;
                this.clearScratchDeliveries();
                this.deliveries = this.scratchDeliveries;
                /**
                 * @type {boolean | undefined | Promise<boolean | undefined>}
                 */
                let ok;
                try {
                    ok = this.session.adjacent(count === frames.length ? frames : frames.slice(0, count), this.publishAdjacentUnit);
                }
                catch (error) {
                    this.deliveries = undefined;
                    this.clearScratchDeliveries();
                    this.pendingFrame = undefined;
                    this.pendingBytes = undefined;
                    throw error;
                }
                if (ok !== true && ok !== false && ok !== undefined && ok instanceof Promise) {
                    return ok.then(res => this.finishAdjacent(frames, count, prior, epoch, res), error => {
                        this.deliveries = undefined;
                        this.clearScratchDeliveries();
                        this.pendingFrame = undefined;
                        this.pendingBytes = undefined;
                        throw error;
                    });
                }
                return this.finishAdjacent(frames, count, prior, epoch, ok);
            }
            return this.finishAdjacent(frames, count, prior, epoch, true);
        }
        return this.receiveAdjacentLegacy(frames, phase, epoch);
    }
    /**
     * @param {readonly BatchFrame[]} frames
     * @param {number} epoch
     * @returns {Promise<void>}
     */
    async receiveAdjacentNotReady(frames, epoch) {
        for (const frame of frames)
            await this.session.run({ tag: 'Frame', frame, epoch });
    }
    /**
     * @param {readonly BatchFrame[]} frames
     * @param {number} count
     * @param {bigint} prior
     * @param {number} epoch
     * @returns {Promise<void>}
     */
    async receiveAdjacentFallback(frames, count, prior, epoch) {
        for (const frame of frames.slice(0, count)) {
            if (!current(this.session.phase(), { epoch }))
                return;
            await this.receive(frame, epoch);
        }
        if (count < frames.length) {
            if (frames[count].values[0] < prior)
                await this.session.incompatible(1008, epoch);
            else
                await this.capacity(frames[count], epoch);
        }
        this.subscriptions.flushRooms();
        this.session.pump();
    }
    /**
     * @param {readonly BatchFrame[]} frames
     * @param {Extract<Phase, {tag: 'Ready'}>} phase
     * @param {number} epoch
     * @returns {Promise<void>}
     */
    async receiveAdjacentLegacy(frames, phase, epoch) {
        // One driver write can settle several units. Each owns its frame's version
        // before the write and is published in receive order after it completes.
        const complete = this.completions, ends = this.batchEnds, seen = this.seen;
        try {
            let prior = phase.version;
            /**
             * @type {BatchFrame | undefined}
             */
            let overflow;
            for (const frame of frames) {
                const [version, , , , rows] = frame.values;
                if (!frameFits(this.session.state(), frame)) {
                    overflow = frame;
                    break;
                }
                try {
                    if (version < prior)
                        break;
                    this.session.collectAnswers(rows, version, seen, complete);
                }
                catch {
                    // A malformed frame can follow valid frames and contain valid leading rows.
                    complete.length = ends.at(-1) ?? 0;
                    break;
                }
                prior = version;
                ends.push(complete.length);
            }
            if (ends.length)
                await this.publishAdjacent(frames, ends, complete, epoch);
            if (overflow)
                await this.capacity(overflow, epoch);
            else if (ends.length < frames.length)
                await this.session.incompatible(1008, epoch);
        }
        finally {
            empty(complete);
            empty(ends);
            seen.clear();
        }
    }
    /**
     * @param {readonly BatchFrame[]} frames
     * @param {readonly number[]} ends
     * @param {Completion[]} complete
     * @param {number} epoch
     * @returns {Promise<void>}
     */
    async publishAdjacent(frames, ends, complete, epoch) {
        this.deliveries = [];
        await this.session.complete(complete);
        const deliveries = this.takeDeliveries();
        if (!current(this.session.phase(), { epoch }))
            return;
        let cursor = 0;
        for (let index = 0; index < ends.length; ++index) {
            const frame = frames[index];
            const version = frame.values[0];
            const credit = frame.values[7];
            if (credit.tag === 'Some')
                this.session.applyCredit(credit.value);
            await this.session.run({ tag: 'PublishedVersion', epoch, version });
            this.version = version;
            const own = frames.length === 1 ? deliveries : deliveries.slice(cursor, ends[index]);
            cursor = ends[index];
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
            const [version, , , , outcomes, local, ordered, credit, round] = frame.values;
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
            if (ordered.length && !await this.session.ordered(ordered, version)) {
                this.deliveries = undefined;
                await this.session.incompatible(1008, epoch);
                return;
            }
            if (outcomes.length !== 0)
                await this.session.outcomes(outcomes, version);
            if (local.length !== 0)
                await this.localOutcomes(local, version);
            const delivered = this.takeDeliveries(order);
            if (!current(this.session.phase(), { epoch }) || cleared !== this.cleared) {
                if (!ordered.length)
                    this.publishBatch(version, [], [], delivered);
                return;
            }
            if (credit.tag === 'Some')
                this.session.applyCredit(credit.value);
            await this.session.run({ tag: 'PublishedVersion', epoch, version });
            this.version = version;
            const publish = () => {
                const { content, seatLosses, subs } = this.subscriptions.commit(staged);
                if (round.tag === 'Some')
                    this.advance(round.value);
                this.subscriptions.prove(staged.completes, round.tag === 'Some' ? round.value : undefined, this.progress);
                for (const notify of seatLosses)
                    eventCallback(notify);
                const visible = this.publishBatch(version, content, staged.events, delivered, frame, staged.groups);
                this.session.published(subs);
                return visible;
            };
            if (!ordered.length)
                publish();
            else if (!await this.session.handoff(publish))
                await this.session.incompatible(1008, epoch);
        }
        else if (frame.tag === 'Reset') {
            const [version, , , outcomes, local] = frame.values;
            const order = this.session.inspectOutcomes(outcomes, local);
            if (!order) {
                await this.session.incompatible(1008, epoch);
                return;
            }
            this.deliveries = [];
            const ordered = (/**
             * @type {QueueReply[]}
             */
            (frame.values.at(-1)));
            if (ordered.length && !await this.session.ordered(ordered, version)) {
                this.deliveries = undefined;
                await this.session.incompatible(1008, epoch);
                return;
            }
            if (outcomes.length !== 0)
                await this.session.outcomes(outcomes, version);
            if (local.length !== 0)
                await this.localOutcomes(local, version);
            const delivered = this.takeDeliveries(order);
            const after = this.version;
            this.session.reduce({ tag: 'RetireInstances' });
            const { handles, events } = this.subscriptions.clear();
            this.version = undefined;
            this.progress = new Map();
            if (current(this.session.phase(), { epoch })) {
                await this.session.run({ tag: 'PublishedVersion', epoch, version });
            }
            // A Reset ends every saved prefix: no kept image may reopen offline before a new Complete.
            await this.session.suspend();
            const publish = () => {
                const visible = this.emit({ tag: 'Gap', after, handles, events, fates: delivered.map(row => row.fate) }, frame);
                if (visible)
                    this.deliver(delivered);
                return visible;
            };
            if (!ordered.length)
                publish();
            else if (!await this.session.handoff(publish)) {
                await this.session.incompatible(1008, epoch);
                return;
            }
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
                // Every handle on the interest ends with its instance; the frame is charged once.
                const handles = this.subscriptions.ids(sub);
                this.subscriptions.remove(sub);
                handles.forEach((handle, i) => this.emit({ tag: 'Ended', handle, reason, fates: [] }, i === 0 ? frame : undefined));
            }
        }
    }
    // A queue with no issued position has no decision, so every image that proves progress already
    // proves it through no decision. Runner's seed Round later states the same.
    /**
     * @param {bigint} queue
     * @returns {void}
     */
    undecided(queue) {
        if (this.progress.has(queue))
            return;
        this.progress = new Map(this.progress).set(queue, null);
        this.subscriptions.undecided(queue);
    }
    // Only a handle the client claimed in this connection names a queue; an advance of any other,
    // retired or never assigned, proves nothing the client holds.
    /**
     * @param {Round} arg0
     * @returns {void}
     */
    advance({ advances }) {
        /**
         * @type {Map<bigint, bigint | null> | undefined}
         */
        let next;
        for (const [handle, terminal] of advances) {
            const queue = this.session.queueOf(handle);
            if (queue !== undefined)
                (next ??= new Map(this.progress)).set(queue, terminal.tag === 'Some' ? terminal.value : null);
        }
        if (next)
            this.progress = next;
    }
    /**
     * @param {readonly Item[]} items
     * @returns {boolean}
     */
    recovered(items) {
        const deliveries = items.map(({ call, record }) => ({
            call, fate: { intent: record.intent, outcome: (/**
                 * @type {import("./persistence.js").OwedDelivery}
                 */
                (record.delivery)).outcome, deliveryVersion: (/**
                 * @type {import("./persistence.js").OwedDelivery}
                 */
                (record.delivery)).version },
        }));
        const { handles, events } = this.subscriptions.clear();
        this.session.reduce({ tag: 'RetireInstances' });
        const visible = this.emit({ tag: 'Gap', after: this.version, handles, events, fates: deliveries.map(row => row.fate) });
        if (visible)
            this.deliver(deliveries);
        return visible;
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
     * @param {bigint} intent
     * @param {Outcome<Uint8Array>} outcome
     * @param {bigint} deliveryVersion
     * @param {bigint} [position]
     * @returns {void}
     */
    recordOrdered(call, intent, outcome, deliveryVersion, position) {
        // Only pool Delivery/Fate wrappers when strictly inside the non-tapped, zero-observer adjacent turn.
        if (this.deliveries === this.scratchDeliveries && this.session.plainReduce && this.observers.size === 0) {
            /**
             * @type {{fate: {intent: bigint; outcome: Outcome<Uint8Array>; deliveryVersion: bigint}; call: Waiter}}
             */
            let slot;
            if (this.deliveryPoolUsed < this.deliveryPool.length) {
                slot = this.deliveryPool[this.deliveryPoolUsed++];
                slot.call = call;
                slot.fate.intent = intent;
                slot.fate.outcome = outcome;
                slot.fate.deliveryVersion = deliveryVersion;
            }
            else {
                slot = { call, fate: { intent, outcome, deliveryVersion } };
                this.deliveryPool.push(slot);
                this.deliveryPoolUsed++;
            }
            this.scratchDeliveries.push(slot);
            return;
        }
        const fate = { intent, outcome, deliveryVersion };
        if (position !== undefined)
            fatePositions.set(fate, position);
        this.record({ call, fate });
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
        if (order && rows.length > 1)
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
     * @param {number} [precomputedBytes]
     * @returns {boolean}
     */
    publishBatch(version, content, events, deliveries, frame, groups, precomputedBytes) {
        if (this.session.plainReduce && content.length === 0 && events.length === 0) {
            const hasObservers = this.observers.size > 0;
            const direct = publishBatchDirect(this.session.state(), frame, deliveries, hasObservers, precomputedBytes);
            if (direct === true) {
                this.deliver(deliveries);
                return true;
            }
            if (direct !== undefined) {
                const fates = (/**
                 * @type {Fate[]}
                 */
                (new Array(deliveries.length)));
                for (let i = 0; i < deliveries.length; i++)
                    fates[i] = deliveries[i].fate;
                /**
                 * @type {Publication}
                 */
                const unit = version !== undefined
                    ? { tag: 'Batch', version, content, events, fates }
                    : { tag: 'Batch', content, events, fates };
                try {
                    for (const listen of [...this.observers])
                        eventCallback(() => listen(unit));
                }
                finally {
                    releaseBatchDirect(this.session.state(), direct);
                }
                this.deliver(deliveries);
                return true;
            }
        }
        const fates = deliveries === this.scratchDeliveries && this.deliveryPoolUsed > 0
            ? deliveries.map(({ fate }) => ({ intent: fate.intent, outcome: fate.outcome, deliveryVersion: fate.deliveryVersion }))
            : deliveries.map(row => row.fate);
        const visible = this.emit({ tag: 'Batch', ...(version !== undefined && { version }), content, events, fates }, frame, groups);
        if (visible)
            this.deliver(deliveries);
        return visible;
    }
    /**
     * @param {readonly Delivery[]} deliveries
     * @returns {void}
     */
    deliver(deliveries) {
        for (let i = 0; i < deliveries.length; i++) {
            const { fate, call } = deliveries[i];
            call?.resolve(fate.outcome);
        }
    }
}
/**
 * @type {Extract<Publication, {tag: 'Batch'}>['content']}
 */
const emptyContent = [];
/**
 * @type {Extract<Publication, {tag: 'Batch'}>['events']}
 */
const emptyEvents = [];
