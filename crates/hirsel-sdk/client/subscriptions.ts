import {ClientError} from './client-api.js';
import type {DecodePayload, Occurrence} from './event.js';
import {commitImage, foldGroups, groupCovers, key as hex, rawSubscription, stageImageValue, subscriptionHandle,
  type BatchFrame, type Proof, type Sub, type Subscription, type SubscriptionCodec} from './image.js';
import {copyWant, type FindWant} from './bindings.js';
import type {Content} from './publication.js';
import type {Cover} from './cover.js';
import {RoomMember, SendCredit, type Messages, type LiveLink, type LiveRoom, type RoomCodec, type RoomHandlers} from './room.js';
import type {Frame, Group, Part, Round, Want} from './protocol/frame.js';
import type {Snapshot} from './persistence.js';
import type {StepEffect} from './protocol/step.js';

// One handle on an interest. Handles with one entry, argument bytes and codec share an interest:
// its wire instance, its image and what the image proves. The interest ends with its last handle.
// A Room or event handle has an interest of its own, as its sends and occurrences are its own.
interface Holder { readonly id: number; active: boolean; readonly sub: Sub }
type HolderState = Pick<Sub, 'handle' | 'active' | 'want' | 'args' | 'image' | 'restored' | 'proof' | 'due' | 'cover' | 'wireId'>;

export class Subscriptions {
  readonly entries = new Set<Sub>();
  readonly rooms = new Map<Sub, RoomMember>();
  private readonly instances = new Map<number, Sub>();
  private readonly holders = new Map<Sub, Set<Holder>>();
  private readonly handleHolders = new WeakMap<object, Holder>();
  private readonly shared = new Map<string, Sub>();
  private readonly sharedKey = new Map<Sub, string>();
  private readonly codecs = new WeakMap<object, number>();
  private nextCodec = 0;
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
    const mapped = accepted.flatMap(group => this.ids(this.instances.get(group.values[0])!).map((id): Group => group.tag === 'Complete'
      ? {tag: 'Complete', values: [id, group.values[1], group.values[2], group.values[3]]}
      : {tag: 'Delta', values: [id, group.values[1], group.values[2], group.values[3], group.values[4]]}));
    return {edits, groups: mapped, completes: initialized, events: events.map(({handle, occurrence}) => ({handle, occurrence}))};
  }

  commit(batch: NonNullable<ReturnType<Subscriptions['stage']>>) {
    const content: Content[] = [], seatLosses: (() => void)[] = [], subs: Sub[] = [];
    for (const {sub, wire, edit, replaced, covers} of batch.edits) {
      if (sub.wireId !== wire) continue;
      // The instance's first group is a Complete, which replaces a restored image from empty.
      sub.restored = sub.restorable = false;
      sub.cover = replaced ? covers : new Map([...sub.cover ?? [], ...covers]);
      const change = commitImage(sub, edit);
      for (const handle of this.ids(sub)) content.push({handle, change});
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

  /** The handle ids of the interest's live holders, which every unit about the interest names. */
  ids(sub: Sub): number[] {
    const held = this.holders.get(sub);
    return held ? [...held].map(holder => holder.id) : [sub.handle];
  }

  // Makes a stored snapshot the image of a handle that has had none this session: held and not
  // current. A kept image, which carries its cover, may also stand in for an interest whose instance
  // a transport loss retired. Returns the replacement to publish, or nothing when an image arrived
  // first or the snapshot does not decode.
  restore(sub: Sub, snapshot: Snapshot, cover?: ReadonlyMap<number, Cover>): Content[] | undefined {
    if (!sub.active || sub.image || (!sub.restorable && !(cover && sub.wireId === undefined))) return;
    const rows = snapshot.rows.map(({slot, key, value}) => ({slot, key, value: {tag: 'Some' as const, value}}));
    let edit: ReturnType<typeof stageImageValue>;
    try { edit = stageImageValue(sub.codec, undefined, {sub: sub.handle, rows}, true, snapshot.value); }
    catch { return; }
    sub.restorable = false;
    sub.restored = true;
    sub.cover = cover;
    const change = commitImage(sub, edit);
    return this.ids(sub).map(handle => ({handle, change}));
  }

  subscribe<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    decode?: SubscriptionCodec<V, Slots, Keys>, payload?: DecodePayload<unknown>): Subscription<V, Slots, Keys> {
    return this.open(want, args, decode, payload).handle;
  }

  /** A handle on the interest in `want` with `args` and `decode`, opening the interest unless a live
   * one has them all. `fresh` is true for a new interest. */
  open<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    decode?: SubscriptionCodec<V, Slots, Keys>, payload?: DecodePayload<unknown>):
    {handle: Subscription<V, Slots, Keys>; sub: Sub; fresh: boolean} {
    const slot = this.findWant(want);
    if (slot === undefined) throw new ClientError('UnknownWant');
    const codec = (decode ?? rawSubscription) as unknown as Sub['codec'];
    let id = this.codecs.get(codec);
    if (id === undefined) this.codecs.set(codec, id = this.nextCodec++);
    const key = payload ? undefined : `${slot}:${id}:${hex(args)}`;
    const found = key === undefined ? undefined : this.shared.get(key);
    if (found) return {handle: this.reader(found, this.mint()), sub: found, fresh: false};
    const sub = this.add(want, args, codec);
    if (payload) sub.event = {decode: payload};
    if (key !== undefined) { this.shared.set(key, sub); this.sharedKey.set(sub, key); }
    return {handle: this.reader(sub, sub.handle), sub, fresh: true};
  }

  private mint(): number {
    if (this.nextHandle > 0xffffffff) throw new ClientError('SubscriptionCapacity');
    return this.nextHandle++;
  }

  private add(want: Want, args: Uint8Array, codec: Sub['codec']): Sub {
    const sub = {handle: this.mint(), want: copyWant(want), args: args.slice(), active: true, codec, restorable: true};
    this.entries.add(sub);
    this.holders.set(sub, new Set());
    this.schedule();
    return sub;
  }

  private reader<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(sub: Sub, id: number): Subscription<V, Slots, Keys> {
    const holder: Holder = {id, active: true, sub};
    this.holders.get(sub)!.add(holder);
    const state: HolderState = {
      handle: id, want: sub.want, args: sub.args,
      get active() { return holder.active; },
      get image() { return sub.image; },
      get restored() { return sub.restored; },
      get proof() { return sub.proof; },
      get due() { return sub.due; },
      get cover() { return sub.cover; },
      get wireId() { return sub.wireId; },
    };
    const handle = subscriptionHandle<V, Slots, Keys>(state, sub.codec, () => {
      if (!holder.active) return;
      holder.active = false;
      const held = this.holders.get(sub);
      held?.delete(holder);
      if (!sub.active || (held && held.size > 0)) return;
      this.remove(sub);
      this.removed(sub.handle);
    });
    this.handleHolders.set(handle, holder);
    return handle;
  }

  /** The live interest a handle holds, or undefined once the handle is released. */
  held(handle: object): Sub | undefined {
    const holder = this.handleHolders.get(handle);
    return holder?.active && holder.sub.active ? holder.sub : undefined;
  }

  flushRooms(): void {
    for (const room of this.rooms.values()) room.flush();
  }

  room<S, M, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    handlers: RoomHandlers<S, M>, decode: SubscriptionCodec<V, Slots, Keys>, live: RoomCodec<S, M>): LiveRoom<S, M, V, Slots, Keys> {
    if (this.findWant(want) === undefined) throw new ClientError('UnknownWant');
    const sub = this.add(want, args, decode as unknown as Sub['codec']);
    const room = new RoomMember(live as RoomCodec<unknown, unknown>, handlers as RoomHandlers<unknown, unknown>, this.link, sub, this.credit);
    this.rooms.set(sub, room);
    return room.handle(this.reader<V, Slots, Keys>(sub, sub.handle)) as LiveRoom<S, M, V, Slots, Keys>;
  }

  clear(): {handles: number[]; events: number[]} {
    const handles: number[] = [], events: number[] = [];
    this.instances.clear();
    for (const sub of this.entries) {
      if (sub.image) {
        handles.push(...this.ids(sub));
        if (sub.event) events.push(...this.ids(sub));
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
    for (const holder of this.holders.get(sub) ?? []) holder.active = false;
    this.holders.delete(sub);
    const key = this.sharedKey.get(sub);
    if (key !== undefined) { this.shared.delete(key); this.sharedKey.delete(sub); }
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
