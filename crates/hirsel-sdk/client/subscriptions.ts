import {ClientError} from './client-api.js';
import type {DecodePayload, Occurrence} from './event.js';
import {commitImage, foldGroups, groupCovers, rawSubscription, stageImageValue, subscriptionHandle,
  type BatchFrame, type Proof, type Sub, type Subscription, type SubscriptionCodec} from './image.js';
import {copyWant, type FindWant} from './bindings.js';
import type {Content} from './publication.js';
import type {Cover} from './cover.js';
import {RoomMember, SendCredit, type Messages, type LiveLink, type LiveRoom, type RoomCodec, type RoomHandlers} from './room.js';
import type {Frame, Group, Part, Round, Want} from './protocol/frame.js';
import type {Snapshot} from './persistence.js';
import type {StepEffect} from './protocol/step.js';

export class Subscriptions {
  readonly entries = new Set<Sub>();
  readonly rooms = new Map<Sub, RoomMember>();
  private readonly instances = new Map<number, Sub>();
  private nextHandle = 0;
  private nextWire = 0;
  readonly credit = new SendCredit();

  constructor(private readonly findWant: FindWant, private readonly link: LiveLink,
    private readonly schedule: () => void, private readonly removed: (id: number) => void) {}

  stage(frame: BatchFrame) {
    const [version, , , groups] = frame.values;
    const edits: {sub: Sub; wire: number; edit: ReturnType<typeof stageImageValue>; replaced: boolean; covers: Map<number, Cover>}[] = [];
    const events: {handle: number; wire: number; occurrence: Occurrence<unknown>}[] = [];
    const initialized = new Set<Sub>();
    const accepted: Group[] = [];
    for (const group of groups) {
      const wire = group.values[0];
      if (wire >= this.nextWire) return;
      const sub = this.instances.get(wire);
      if (!sub) continue;
      if (!groupCovers(group)) return;
      if (group.tag === 'Complete') {
        initialized.add(sub);
      } else {
        // A Delta needs the instance's own Complete: never a restored image (CLIENT-SPEC §2 "Groups").
        if ((!sub.image || sub.restored) && !initialized.has(sub)) return;
        const [, , , occurrences] = group.values;
        if (occurrences.length !== 0 && !sub.event) return;
        for (const {order, payload} of occurrences) {
          events.push({handle: sub.handle, wire, occurrence: {version, order, payload: sub.event!.decode(payload)}});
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
      const sub = this.instances.get(wire)!;
      const value = raw instanceof Uint8Array ? raw : raw.tag === 'Some' ? raw.value : undefined;
      if (value !== undefined && value !== folded.get(wire)?.value) sub.codec.value(value);
      for (const row of rows) if (!retained.get(wire)?.has(row)) sub.codec.row(row);
    }
    for (const group of folded.values()) {
      const sub = this.instances.get(group.sub);
      if (!sub) continue;
      edits.push({sub, wire: group.sub, edit: stageImageValue(sub.codec, sub.image, group, group.replaced, group.value),
        replaced: group.replaced, covers: group.covers});
    }
    events.sort((a, b) => a.occurrence.order - b.occurrence.order || a.wire - b.wire);
    const mapped = accepted.map((group): Group => group.tag === 'Complete'
      ? {tag: 'Complete', values: [this.instances.get(group.values[0])!.handle, group.values[1], group.values[2], group.values[3]]}
      : {tag: 'Delta', values: [this.instances.get(group.values[0])!.handle, group.values[1], group.values[2], group.values[3], group.values[4]]});
    return {edits, groups: mapped, completes: initialized, events: events.map(({handle, occurrence}) => ({handle, occurrence}))};
  }

  commit(batch: NonNullable<ReturnType<Subscriptions['stage']>>) {
    const content: Content[] = [], seatLosses: (() => void)[] = [], subs: Sub[] = [];
    for (const {sub, wire, edit, replaced, covers} of batch.edits) {
      if (sub.wireId !== wire) continue;
      // The instance's first group is a Complete, which replaces a restored image from empty.
      sub.restored = sub.restorable = false;
      sub.cover = replaced ? covers : new Map([...sub.cover ?? [], ...covers]);
      content.push({handle: sub.handle, change: commitImage(sub, edit)});
      subs.push(sub);
      const raw = edit.value?.raw;
      // runner.Grant is a little-endian u32 tag: Denied 0, Watch 1, Spoke 2, Join 3.
      if (raw?.length === 4 && raw[1] === 0 && raw[2] === 0 && raw[3] === 0) {
        const room = this.rooms.get(sub);
        if (raw[0] === 0) {
          const notify = room?.clearMembership();
          if (notify) seatLosses.push(notify);
        }
        room?.regrant(raw[0] === 3);
      }
    }
    return {content, seatLosses, subs};
  }

  // Gives each image the queue progress it includes once a Batch publishes. A Complete takes the
  // session's progress at its Batch. A Round advances every other established image that it does
  // not name due; a due image keeps its proof until its next Complete.
  prove(completes: ReadonlySet<Sub>, round: Round | undefined, progress: Proof): void {
    const due = new Set<Sub>();
    for (const id of round?.due ?? []) { const sub = this.instances.get(id); if (sub) due.add(sub); }
    for (const sub of this.entries) {
      if (sub.wireId === undefined) continue;
      if (due.has(sub)) {
        sub.due = true;
        if (completes.has(sub)) sub.proof = undefined;
      } else if (completes.has(sub)) {
        sub.due = false;
        sub.proof = progress;
      } else if (round && !sub.due && sub.proof) sub.proof = progress;
    }
  }

  undecided(queue: bigint): void {
    for (const sub of this.entries) if (sub.proof && !sub.proof.has(queue)) sub.proof = new Map(sub.proof).set(queue, null);
  }

  receiveLive(parts: readonly Part[]): {parts: Part[]} | {code: number} {
    const staged: {part: Part; messages: Messages; room: RoomMember; handle: number}[] = [];
    for (const part of parts) {
      const wire = part.values[0];
      if (wire >= this.nextWire) return {code: 1008};
      const sub = this.instances.get(wire);
      if (!sub) continue;
      const room = this.rooms.get(sub);
      if (!room) return {code: 1008};
      try { staged.push({part, room, messages: room.messages(part), handle: sub.handle}); }
      catch { return {code: 1007}; }
    }
    for (const {part, room, messages} of staged) room.apply(part, messages);
    return {parts: staged.map(({part, handle}): Part =>
      part.tag === 'Waiting' ? {tag: 'Waiting', values: [handle, part.values[1]]}
        : part.tag === 'Complete' ? {tag: 'Complete', values: [handle, part.values[1], part.values[2]]}
        : {tag: 'Delta', values: [handle, part.values[1]]})};
  }

  find(id: number): Sub | undefined { return this.instances.get(id); }

  // Makes a stored snapshot the image of a handle that has had none this session: held and not
  // current. Returns the replacement to publish, or nothing when an image arrived first or the
  // snapshot does not decode.
  restore(sub: Sub, snapshot: Snapshot): Content | undefined {
    if (!sub.active || !sub.restorable || sub.image) return;
    const rows = snapshot.rows.map(({slot, key, value}) => ({slot, key, value: {tag: 'Some' as const, value}}));
    let edit: ReturnType<typeof stageImageValue>;
    try { edit = stageImageValue(sub.codec, undefined, {sub: sub.handle, rows}, true, snapshot.value); }
    catch { return; }
    sub.restorable = false;
    sub.restored = true;
    sub.cover = undefined;
    return {handle: sub.handle, change: commitImage(sub, edit)};
  }

  subscribe<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    decode?: SubscriptionCodec<V, Slots, Keys>, payload?: DecodePayload<unknown>): Subscription<V, Slots, Keys> {
    const sub = this.add(want, args, decode);
    if (payload) sub.event = {decode: payload};
    return this.reader<V, Slots, Keys>(sub);
  }

  private add<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    decode?: SubscriptionCodec<V, Slots, Keys>): Sub {
    if (this.findWant(want) === undefined) throw new ClientError('UnknownWant');
    if (this.nextHandle > 0xffffffff) throw new ClientError('SubscriptionCapacity');
    const codec = (decode ?? rawSubscription) as unknown as Sub['codec'];
    const sub = {handle: this.nextHandle++, want: copyWant(want), args: args.slice(), active: true, codec, restorable: true};
    this.entries.add(sub);
    this.schedule();
    return sub;
  }

  private reader<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(sub: Sub): Subscription<V, Slots, Keys> {
    return subscriptionHandle(sub, sub.codec, () => {
      if (!sub.active) return;
      this.remove(sub);
      this.removed(sub.handle);
    });
  }

  flushRooms(): void {
    for (const room of this.rooms.values()) room.flush();
  }

  room<S, M, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    handlers: RoomHandlers<S, M>, decode: SubscriptionCodec<V, Slots, Keys>, live: RoomCodec<S, M>): LiveRoom<S, M, V, Slots, Keys> {
    const sub = this.add(want, args, decode);
    const room = new RoomMember(live as RoomCodec<unknown, unknown>, handlers as RoomHandlers<unknown, unknown>, this.link, sub, this.credit);
    this.rooms.set(sub, room);
    return room.handle(this.reader<V, Slots, Keys>(sub)) as LiveRoom<S, M, V, Slots, Keys>;
  }

  clear(): {handles: number[]; events: number[]} {
    const handles: number[] = [], events: number[] = [];
    this.instances.clear();
    for (const sub of this.entries) {
      if (sub.image) {
        handles.push(sub.handle);
        if (sub.event) events.push(sub.handle);
        // A Gap invalidates a restored image like any other, and none is restored in its place.
        sub.restored = sub.restorable = false;
      }
      sub.image = sub.proof = sub.cover = undefined;
      sub.due = false;
      sub.wireId = undefined;
    }
    for (const room of this.rooms.values()) room.end();
    return {handles, events};
  }

  remove(sub: Sub): void {
    if (sub.wireId !== undefined) this.instances.delete(sub.wireId);
    sub.active = false;
    sub.wireId = undefined;
    sub.image = sub.proof = sub.cover = undefined;
    this.entries.delete(sub);
    this.rooms.get(sub)?.drop();
    this.rooms.delete(sub);
  }

  async sendPending(ready: () => boolean, plan: (sub: Sub) => StepEffect | undefined,
    send: (frame: Frame, operation: bigint) => Promise<void>, exhausted: () => Promise<void>): Promise<void> {
    for (const sub of this.entries) {
      if (!ready()) return;
      if (!sub.active || sub.wireId !== undefined) continue;
      const effect = plan(sub);
      if (!effect || effect.request.tag !== 'Send' || effect.request.value.tag !== 'Subscribe') {
        await exhausted(); return;
      }
      const frame = effect.request.value;
      sub.wireId = frame.values[0];
      this.nextWire = sub.wireId + 1;
      this.instances.set(sub.wireId, sub);
      await send(frame, effect.operation);
    }
  }
}
