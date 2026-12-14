import { ClientError } from './client-api.js';
/**
 * @import {DecodePayload, Occurrence} from './event.js'
 */
/**
 * @import {BatchFrame, Proof, Sub, Subscription, SubscriptionCodec} from './image.js'
 */
import { commitImage, foldGroups, groupCovers, key as hex, rawSubscription, stageImageValue, subscriptionHandle } from './image.js';
/**
 * @import {FindWant} from './bindings.js'
 */
import { copyWant } from './bindings.js';
/**
 * @import {Content} from './publication.js'
 */
/**
 * @import {Cover} from './cover.js'
 */
/**
 * @import {Messages, LiveLink, LiveRoom, RoomCodec, RoomHandlers} from './room.js'
 */
import { RoomMember, SendCredit } from './room.js';
/**
 * @import {Frame, Group, Part, Round, Want} from './protocol/frame.js'
 */
/**
 * @import {Snapshot} from './persistence.js'
 */
/**
 * @import {StepEffect} from './protocol/step.js'
 */
/**
 * @typedef {{ readonly id: number; active: boolean; readonly sub: Sub }} Holder
 */
/**
 * @typedef {Pick<Sub, 'handle' | 'active' | 'want' | 'args' | 'image' | 'restored' | 'proof' | 'due' | 'cover' | 'wireId'>} HolderState
 */
export class Subscriptions {
    findWant;
    link;
    schedule;
    removed;
    entries = (/**
     * @type {Set<Sub>}
     */
    (new Set()));
    rooms = (/**
     * @type {Map<Sub, RoomMember>}
     */
    (new Map()));
    instances = (/**
     * @type {Map<number, Sub>}
     */
    (new Map()));
    holders = (/**
     * @type {Map<Sub, Set<Holder>>}
     */
    (new Map()));
    handleHolders = (/**
     * @type {WeakMap<object, Holder>}
     */
    (new WeakMap()));
    shared = (/**
     * @type {Map<string, Sub>}
     */
    (new Map()));
    sharedKey = (/**
     * @type {Map<Sub, string>}
     */
    (new Map()));
    codecs = (/**
     * @type {WeakMap<object, number>}
     */
    (new WeakMap()));
    nextCodec = 0;
    nextHandle = 0;
    nextWire = 0;
    credit = new SendCredit();
    /**
     * @param {FindWant} findWant
     * @param {LiveLink} link
     * @param {() => void} schedule
     * @param {(id: number) => void} removed
     */
    constructor(findWant, link, schedule, removed) {
        this.findWant = findWant;
        this.link = link;
        this.schedule = schedule;
        this.removed = removed;
    }
    /**
     * @param {BatchFrame} frame
     */
    stage(frame) {
        const [version, , , groups] = frame.values;
        /**
         * @type {{sub: Sub; wire: number; edit: ReturnType<typeof stageImageValue>; replaced: boolean; covers: Map<number, Cover>}[]}
         */
        const edits = [];
        /**
         * @type {{handle: number; wire: number; occurrence: Occurrence<unknown>}[]}
         */
        const events = [];
        const initialized = (/**
         * @type {Set<Sub>}
         */
        (new Set()));
        /**
         * @type {Group[]}
         */
        const accepted = [];
        for (const group of groups) {
            const wire = group.values[0];
            if (wire >= this.nextWire)
                return;
            const sub = this.instances.get(wire);
            if (!sub)
                continue;
            if (!groupCovers(group))
                return;
            if (group.tag === 'Complete') {
                initialized.add(sub);
            }
            else {
                // A Delta needs the instance's own Complete: never a restored image (CLIENT-SPEC §2 "Groups").
                if ((!sub.image || sub.restored) && !initialized.has(sub))
                    return;
                const [, , , occurrences] = group.values;
                if (occurrences.length !== 0 && !sub.event)
                    return;
                for (const { order, payload } of occurrences) {
                    events.push({ handle: sub.handle, wire, occurrence: { version, order, payload: (/**
                             * @type {import("./event.js").EventFeed}
                             */
                            (sub.event)).decode(payload) } });
                }
            }
            accepted.push(group);
        }
        const folded = foldGroups(accepted);
        const retained = new Map([...folded].map(([wire, group]) => [wire, new Set(group.rows)]));
        // A later Complete may replace an earlier group. Its discarded values
        // still need validation before any part of this frame can publish.
        for (const group of accepted) {
            const [wire, raw, rows] = group.values;
            const sub = (/**
             * @type {Sub}
             */
            (this.instances.get(wire)));
            const value = raw instanceof Uint8Array ? raw : raw.tag === 'Some' ? raw.value : undefined;
            if (value !== undefined && value !== folded.get(wire)?.value)
                sub.codec.value(value);
            for (const row of rows)
                if (!retained.get(wire)?.has(row))
                    sub.codec.row(row);
        }
        for (const group of folded.values()) {
            const sub = this.instances.get(group.sub);
            if (!sub)
                continue;
            edits.push({ sub, wire: group.sub, edit: stageImageValue(sub.codec, sub.image, group, group.replaced, group.value),
                replaced: group.replaced, covers: group.covers });
        }
        events.sort((a, b) => a.occurrence.order - b.occurrence.order || a.wire - b.wire);
        const mapped = accepted.flatMap(group => this.ids((/**
         * @type {Sub}
         */
        (this.instances.get(group.values[0])))).map((/**
         * @returns {Group}
         */
        (id) => group.tag === 'Complete'
            ? { tag: 'Complete', values: [id, group.values[1], group.values[2], group.values[3]] }
            : { tag: 'Delta', values: [id, group.values[1], group.values[2], group.values[3], group.values[4]] })));
        return { edits, groups: mapped, completes: initialized, events: events.map(({ handle, occurrence }) => ({ handle, occurrence })) };
    }
    /**
     * @param {NonNullable<ReturnType<Subscriptions['stage']>>} batch
     */
    commit(batch) {
        /**
         * @type {Content[]}
         */
        const content = [];
        /**
         * @type {(() => void)[]}
         */
        const seatLosses = [];
        /**
         * @type {Sub[]}
         */
        const subs = [];
        for (const { sub, wire, edit, replaced, covers } of batch.edits) {
            if (sub.wireId !== wire)
                continue;
            // The instance's first group is a Complete, which replaces a restored image from empty.
            sub.restored = sub.restorable = false;
            sub.cover = replaced ? covers : new Map([...sub.cover ?? [], ...covers]);
            const change = commitImage(sub, edit);
            for (const handle of this.ids(sub))
                content.push({ handle, change });
            subs.push(sub);
            const raw = edit.value?.raw;
            // runner.Grant is a little-endian u32 tag: Denied 0, Watch 1, Spoke 2, Join 3.
            if (raw?.length === 4 && raw[1] === 0 && raw[2] === 0 && raw[3] === 0) {
                const room = this.rooms.get(sub);
                if (raw[0] === 0) {
                    const notify = room?.clearMembership();
                    if (notify)
                        seatLosses.push(notify);
                }
                room?.regrant(raw[0] === 3);
            }
        }
        return { content, seatLosses, subs };
    }
    // Gives each image the queue progress it includes once a Batch publishes. A Complete takes the
    // session's progress at its Batch. A Round advances every other established image that it does
    // not name due; a due image keeps its proof until its next Complete.
    /**
     * @param {ReadonlySet<Sub>} completes
     * @param {Round | undefined} round
     * @param {Proof} progress
     * @returns {void}
     */
    prove(completes, round, progress) {
        const due = (/**
         * @type {Set<Sub>}
         */
        (new Set()));
        for (const id of round?.due ?? []) {
            const sub = this.instances.get(id);
            if (sub)
                due.add(sub);
        }
        for (const sub of this.entries) {
            if (sub.wireId === undefined)
                continue;
            if (due.has(sub)) {
                sub.due = true;
                if (completes.has(sub))
                    sub.proof = undefined;
            }
            else if (completes.has(sub)) {
                sub.due = false;
                sub.proof = progress;
            }
            else if (round && !sub.due && sub.proof)
                sub.proof = progress;
        }
    }
    /**
     * @param {bigint} queue
     * @returns {void}
     */
    undecided(queue) {
        for (const sub of this.entries)
            if (sub.proof && !sub.proof.has(queue))
                sub.proof = new Map(sub.proof).set(queue, null);
    }
    /**
     * @param {readonly Part[]} parts
     * @returns {{parts: Part[]} | {code: number}}
     */
    receiveLive(parts) {
        /**
         * @type {{part: Part; messages: Messages; room: RoomMember; handle: number}[]}
         */
        const staged = [];
        for (const part of parts) {
            const wire = part.values[0];
            if (wire >= this.nextWire)
                return { code: 1008 };
            const sub = this.instances.get(wire);
            if (!sub)
                continue;
            const room = this.rooms.get(sub);
            if (!room)
                return { code: 1008 };
            try {
                staged.push({ part, room, messages: room.messages(part), handle: sub.handle });
            }
            catch {
                return { code: 1007 };
            }
        }
        for (const { part, room, messages } of staged)
            room.apply(part, messages);
        return { parts: staged.map((/**
             * @returns {Part}
             */
            ({ part, handle }) => part.tag === 'Waiting' ? { tag: 'Waiting', values: [handle, part.values[1]] }
                : part.tag === 'Complete' ? { tag: 'Complete', values: [handle, part.values[1], part.values[2]] }
                    : { tag: 'Delta', values: [handle, part.values[1]] })) };
    }
    /**
     * @param {number} id
     * @returns {Sub | undefined}
     */
    find(id) { return this.instances.get(id); }
    /** The handle ids of the interest's live holders, which every unit about the interest names. */
    /**
     * @param {Sub} sub
     * @returns {number[]}
     */
    ids(sub) {
        const held = this.holders.get(sub);
        return held ? [...held].map(holder => holder.id) : [sub.handle];
    }
    // Makes a stored snapshot the image of a handle that has had none this session: held and not
    // current. A kept image, which carries its cover, may also stand in for an interest whose instance
    // a transport loss retired. Returns the replacement to publish, or nothing when an image arrived
    // first or the snapshot does not decode.
    /**
     * @param {Sub} sub
     * @param {Snapshot} snapshot
     * @param {ReadonlyMap<number, Cover>} [cover]
     * @returns {Content[] | undefined}
     */
    restore(sub, snapshot, cover) {
        if (!sub.active || sub.image || (!sub.restorable && !(cover && sub.wireId === undefined)))
            return;
        const rows = snapshot.rows.map(({ slot, key, value }) => ({ slot, key, value: { tag: (/**
                 * @type {const}
                 */
                ('Some')), value } }));
        /**
         * @type {ReturnType<typeof stageImageValue>}
         */
        let edit;
        try {
            edit = stageImageValue(sub.codec, undefined, { sub: sub.handle, rows }, true, snapshot.value);
        }
        catch {
            return;
        }
        sub.restorable = false;
        sub.restored = true;
        sub.cover = cover;
        const change = commitImage(sub, edit);
        return this.ids(sub).map(handle => ({ handle, change }));
    }
    /**
     * @template V
     * @template {object} Slots
     * @template {Record<keyof Slots, unknown>} Keys
     * @param {Want} want
     * @param {Uint8Array} args
     * @param {SubscriptionCodec<V, Slots, Keys>} [decode]
     * @param {DecodePayload<unknown>} [payload]
     * @returns {Subscription<V, Slots, Keys>}
     */
    subscribe(want, args, decode, payload) {
        return this.open(want, args, decode, payload).handle;
    }
    /** A handle on the interest in `want` with `args` and `decode`, opening the interest unless a live
     * one has them all. `fresh` is true for a new interest. */
    /**
     * @template V
     * @template {object} Slots
     * @template {Record<keyof Slots, unknown>} Keys
     * @param {Want} want
     * @param {Uint8Array} args
     * @param {SubscriptionCodec<V, Slots, Keys>} [decode]
     * @param {DecodePayload<unknown>} [payload]
     * @returns {{handle: Subscription<V, Slots, Keys>; sub: Sub; fresh: boolean}}
     */
    open(want, args, decode, payload) {
        const slot = this.findWant(want);
        if (slot === undefined)
            throw new ClientError('UnknownWant');
        const codec = (/**
         * @type {Sub['codec']}
         */
        ((/**
         * @type {unknown}
         */
        ((decode ?? rawSubscription)))));
        let id = this.codecs.get(codec);
        if (id === undefined)
            this.codecs.set(codec, id = this.nextCodec++);
        const key = payload ? undefined : `${slot}:${id}:${hex(args)}`;
        const found = key === undefined ? undefined : this.shared.get(key);
        if (found)
            return { handle: this.reader(found, this.mint()), sub: found, fresh: false };
        const sub = this.add(want, args, codec);
        if (payload)
            sub.event = { decode: payload };
        if (key !== undefined) {
            this.shared.set(key, sub);
            this.sharedKey.set(sub, key);
        }
        return { handle: this.reader(sub, sub.handle), sub, fresh: true };
    }
    /**
     * @returns {number}
     */
    mint() {
        if (this.nextHandle > 0xffffffff)
            throw new ClientError('SubscriptionCapacity');
        return this.nextHandle++;
    }
    /**
     * @param {Want} want
     * @param {Uint8Array} args
     * @param {Sub['codec']} codec
     * @returns {Sub}
     */
    add(want, args, codec) {
        const sub = { handle: this.mint(), want: copyWant(want), args: args.slice(), active: true, codec, restorable: true };
        this.entries.add(sub);
        this.holders.set(sub, new Set());
        this.schedule();
        return sub;
    }
    /**
     * @template V
     * @template {object} Slots
     * @template {Record<keyof Slots, unknown>} Keys
     * @param {Sub} sub
     * @param {number} id
     * @returns {Subscription<V, Slots, Keys>}
     */
    reader(sub, id) {
        /**
         * @type {Holder}
         */
        const holder = { id, active: true, sub };
        (/**
         * @type {Set<Holder>}
         */
        (this.holders.get(sub))).add(holder);
        /**
         * @type {HolderState}
         */
        const state = {
            handle: id, want: sub.want, args: sub.args,
            get active() { return holder.active; },
            get image() { return sub.image; },
            get restored() { return sub.restored; },
            get proof() { return sub.proof; },
            get due() { return sub.due; },
            get cover() { return sub.cover; },
            get wireId() { return sub.wireId; },
        };
        const handle = (/**
         * @type {typeof subscriptionHandle<V, Slots, Keys>}
         */
        (subscriptionHandle))(state, sub.codec, () => {
            if (!holder.active)
                return;
            holder.active = false;
            const held = this.holders.get(sub);
            held?.delete(holder);
            if (!sub.active || (held && held.size > 0))
                return;
            this.remove(sub);
            this.removed(sub.handle);
        });
        this.handleHolders.set(handle, holder);
        return handle;
    }
    /** The live interest a handle holds, or undefined once the handle is released. */
    /**
     * @param {object} handle
     * @returns {Sub | undefined}
     */
    held(handle) {
        const holder = this.handleHolders.get(handle);
        return holder?.active && holder.sub.active ? holder.sub : undefined;
    }
    /**
     * @returns {void}
     */
    flushRooms() {
        for (const room of this.rooms.values())
            room.flush();
    }
    /**
     * @template S
     * @template M
     * @template V
     * @template {object} Slots
     * @template {Record<keyof Slots, unknown>} Keys
     * @param {Want} want
     * @param {Uint8Array} args
     * @param {RoomHandlers<S, M>} handlers
     * @param {SubscriptionCodec<V, Slots, Keys>} decode
     * @param {RoomCodec<S, M>} live
     * @returns {LiveRoom<S, M, V, Slots, Keys>}
     */
    room(want, args, handlers, decode, live) {
        if (this.findWant(want) === undefined)
            throw new ClientError('UnknownWant');
        const sub = this.add(want, args, (/**
         * @type {Sub['codec']}
         */
        ((/**
         * @type {unknown}
         */
        (decode)))));
        const room = new RoomMember((/**
         * @type {RoomCodec<unknown, unknown>}
         */
        (live)), (/**
         * @type {RoomHandlers<unknown, unknown>}
         */
        (handlers)), this.link, sub, this.credit);
        this.rooms.set(sub, room);
        return (/**
         * @type {LiveRoom<S, M, V, Slots, Keys>}
         */
        (room.handle((/**
         * @type {typeof this.reader<V, Slots, Keys>}
         */
        (this.reader))(sub, sub.handle))));
    }
    /**
     * @returns {{handles: number[]; events: number[]}}
     */
    clear() {
        /**
         * @type {number[]}
         */
        const handles = [];
        /**
         * @type {number[]}
         */
        const events = [];
        this.instances.clear();
        for (const sub of this.entries) {
            if (sub.image) {
                handles.push(...this.ids(sub));
                if (sub.event)
                    events.push(...this.ids(sub));
                // A Gap invalidates a restored image like any other, and none is restored in its place.
                sub.restored = sub.restorable = false;
            }
            sub.image = sub.proof = sub.cover = undefined;
            sub.due = false;
            sub.wireId = undefined;
        }
        for (const room of this.rooms.values())
            room.end();
        return { handles, events };
    }
    /**
     * @param {Sub} sub
     * @returns {void}
     */
    remove(sub) {
        if (sub.wireId !== undefined)
            this.instances.delete(sub.wireId);
        for (const holder of this.holders.get(sub) ?? [])
            holder.active = false;
        this.holders.delete(sub);
        const key = this.sharedKey.get(sub);
        if (key !== undefined) {
            this.shared.delete(key);
            this.sharedKey.delete(sub);
        }
        sub.active = false;
        sub.wireId = undefined;
        sub.image = sub.proof = sub.cover = undefined;
        this.entries.delete(sub);
        this.rooms.get(sub)?.drop();
        this.rooms.delete(sub);
    }
    /**
     * @param {() => boolean} ready
     * @param {(sub: Sub) => StepEffect | undefined} plan
     * @param {(frame: Frame, operation: bigint) => Promise<void>} send
     * @param {() => Promise<void>} exhausted
     * @returns {Promise<void>}
     */
    async sendPending(ready, plan, send, exhausted) {
        for (const sub of this.entries) {
            if (!ready())
                return;
            if (!sub.active || sub.wireId !== undefined)
                continue;
            const effect = plan(sub);
            if (!effect || effect.request.tag !== 'Send' || effect.request.value.tag !== 'Subscribe') {
                await exhausted();
                return;
            }
            const frame = effect.request.value;
            sub.wireId = frame.values[0];
            this.nextWire = sub.wireId + 1;
            this.instances.set(sub.wireId, sub);
            await send(frame, effect.operation);
        }
    }
}
