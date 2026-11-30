import { ClientError } from './client-api.js';
import { commitImage, foldGroups, rawSubscription, stageImageValue, subscriptionHandle } from './image.js';
import { copyWant, sameWant } from './lanes.js';
import { RoomMember } from './room.js';
export class Subscriptions {
    wants;
    link;
    schedule;
    removed;
    entries = new Set();
    rooms = new Map();
    instances = new Map();
    nextHandle = 0;
    nextWire = 0;
    constructor(wants, link, schedule, removed) {
        this.wants = wants;
        this.link = link;
        this.schedule = schedule;
        this.removed = removed;
    }
    stage(frame) {
        const [version, groups] = frame.values;
        const edits = [];
        const events = [];
        const initialized = new Set();
        const accepted = [];
        for (const group of groups) {
            const wire = group.values[0];
            if (wire >= this.nextWire)
                return;
            const sub = this.instances.get(wire);
            if (!sub)
                continue;
            if (group.tag === 'Complete') {
                initialized.add(sub);
            }
            else {
                if (!sub.image && !initialized.has(sub))
                    return;
                const [, , , occurrences] = group.values;
                if (occurrences.length !== 0 && !sub.event)
                    return;
                for (const { order, payload } of occurrences) {
                    events.push({ handle: sub.handle, wire, occurrence: { version, order, payload: sub.event.decode(payload) } });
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
            const sub = this.instances.get(wire);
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
            edits.push({ sub, wire: group.sub, edit: stageImageValue(sub.codec, sub.image, group, group.replaced, group.value) });
        }
        events.sort((a, b) => a.occurrence.order - b.occurrence.order || a.wire - b.wire);
        const mapped = accepted.map((group) => group.tag === 'Complete'
            ? { tag: 'Complete', values: [this.instances.get(group.values[0]).handle, group.values[1], group.values[2]] }
            : { tag: 'Delta', values: [this.instances.get(group.values[0]).handle, group.values[1], group.values[2], group.values[3]] });
        return { edits, groups: mapped, events: events.map(({ handle, occurrence }) => ({ handle, occurrence })) };
    }
    commit(batch) {
        const content = [], seatLosses = [];
        for (const { sub, wire, edit } of batch.edits) {
            if (sub.wireId !== wire)
                continue;
            content.push({ handle: sub.handle, change: commitImage(sub, edit) });
            const raw = edit.value?.raw;
            // runner.Grant encodes Denied as the little-endian u32 tag 0.
            if (raw?.length === 4 && raw.every(byte => byte === 0)) {
                const notify = this.rooms.get(sub)?.clearMembership();
                if (notify)
                    seatLosses.push(notify);
            }
        }
        return { content, seatLosses };
    }
    receiveLive(parts) {
        const staged = [];
        for (const part of parts) {
            if (part.sub >= this.nextWire)
                return { code: 1008 };
            const sub = this.instances.get(part.sub);
            if (!sub)
                continue;
            const room = this.rooms.get(sub);
            if (!room)
                return { code: 1008 };
            try {
                staged.push({ part, room, decoded: room.decode(part), handle: sub.handle });
            }
            catch {
                return { code: 1007 };
            }
        }
        for (const { part, room, decoded } of staged)
            room.apply(part, decoded);
        return { parts: staged.map(({ part, handle }) => ({ ...part, sub: handle })) };
    }
    find(id) { return this.instances.get(id); }
    subscribe(want, args, decode, payload) {
        const sub = this.add(want, args, decode);
        if (payload)
            sub.event = { decode: payload };
        return this.reader(sub);
    }
    add(want, args, decode) {
        if (!this.wants.some(w => sameWant(w, want)))
            throw new ClientError('UnknownWant');
        if (this.nextHandle > 0xffffffff)
            throw new ClientError('SubscriptionCapacity');
        const codec = (decode ?? rawSubscription);
        const sub = { handle: this.nextHandle++, want: copyWant(want), args: args.slice(), active: true, codec };
        this.entries.add(sub);
        this.schedule();
        return sub;
    }
    reader(sub) {
        return subscriptionHandle(sub, sub.codec, () => {
            if (!sub.active)
                return;
            this.remove(sub);
            this.removed(sub.handle);
        });
    }
    flushRooms() {
        for (const room of this.rooms.values())
            room.flush();
    }
    room(want, args, handlers, decode, live) {
        const sub = this.add(want, args, decode);
        const room = new RoomMember(live, handlers, this.link, sub);
        this.rooms.set(sub, room);
        return room.handle(this.reader(sub));
    }
    clear() {
        const handles = [], events = [];
        this.instances.clear();
        for (const sub of this.entries) {
            if (sub.image) {
                handles.push(sub.handle);
                if (sub.event)
                    events.push(sub.handle);
            }
            sub.image = undefined;
            sub.wireId = undefined;
        }
        for (const room of this.rooms.values())
            room.end();
        return { handles, events };
    }
    remove(sub) {
        if (sub.wireId !== undefined)
            this.instances.delete(sub.wireId);
        sub.active = false;
        sub.wireId = undefined;
        sub.image = undefined;
        this.entries.delete(sub);
        this.rooms.get(sub)?.drop();
        this.rooms.delete(sub);
    }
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
