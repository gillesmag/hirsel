import {ClientError} from './client-api.js';
import type {DecodeEventGroup, EventHandlers} from './event.js';
import {commitVisible, invalidation, rawSubscription, runOverlay, stageImage, subscriptionHandle,
  type Change, type Layer, type Overlay, type Sub, type Subscription, type SubscriptionCodec} from './image.js';
import {copyWant, sameWant} from './lanes.js';
import {RoomMember, type Decoded, type LiveLink, type LiveRoom, type RoomCodec, type RoomHandlers} from './room.js';
import type {Frame, SubscriptionEnd, Want} from './wire.js';

export class Subscriptions {
  readonly entries = new Set<Sub>();
  readonly rooms = new Map<Sub, RoomMember>();
  private readonly handles = new WeakMap<object, Sub>();
  private layer: Layer = new Map();
  private nextSub = 0;

  constructor(private readonly wants: readonly Want[], private readonly link: LiveLink,
    private readonly schedule: () => void, private readonly removed: (id: number | undefined) => void,
    private readonly deferRemoval: (remove: () => void) => void = remove => remove()) {}

  receiveLive(parts: Extract<Frame, {tag: 'Live'}>['value']): number | undefined {
    for (const part of parts) {
      if (part.sub >= this.nextSub) return 1008;
      const sub = this.find(part.sub);
      if (!sub) continue;
      const room = this.rooms.get(sub);
      if (!room) return 1008;
      let decoded: Decoded;
      try { decoded = room.decode(part); } catch { return 1007; }
      room.apply(part, decoded);
    }
  }
  find(id: number): Sub | undefined {
    for (const sub of this.entries) if (sub.id === id) return sub;
  }
  subscribe<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    onChange: (sub: Subscription<V, Slots, Keys>, change: Change<V, Slots>) => void,
    onEnd?: (reason: SubscriptionEnd) => void, decode?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys> {
    if (!this.wants.some(w => sameWant(w, want))) throw new ClientError('UnknownWant');
    const codec = (decode ?? rawSubscription) as unknown as Sub['codec'];
    const sub: Sub = {
      want: copyWant(want), args: args.slice(), active: true, codec, onEnd,
      notify: change => onChange(handle, change as Change<V, Slots>),
    };
    const handle = this.add<V, Slots, Keys>(sub);
    return handle;
  }
  subscribeEvent<P, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, topic: Uint8Array,
    handlers: EventHandlers<P, V, Slots, Keys>, decode: DecodeEventGroup<P>,
    selected?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys> {
    if (!this.wants.some(w => sameWant(w, want))) throw new ClientError('UnknownWant');
    const codec = (selected ?? rawSubscription) as unknown as Sub['codec'];
    const event: NonNullable<Sub['event']> = {
      decode,
      onEvent: occurrence => handlers.onEvent?.(handle, occurrence as Parameters<NonNullable<typeof handlers.onEvent>>[1]),
      onGap: gap => handlers.onGap?.(handle, gap),
    };
    const sub: Sub = {want: copyWant(want), args: topic.slice(), active: true, codec,
      notify: change => handlers.onChange?.(handle, change as Change<V, Slots>),
      onEnd: handlers.onEnd, event};
    const handle = this.add<V, Slots, Keys>(sub);
    return handle;
  }
  private add<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(sub: Sub): Subscription<V, Slots, Keys> {
    const handle = subscriptionHandle<V, Slots, Keys>(sub, sub.codec, () => this.deferRemoval(() => this.unsubscribe(sub)));
    this.handles.set(handle, sub);
    this.entries.add(sub);
    this.schedule();
    return handle;
  }
  flushRooms(): void {
    for (const room of this.rooms.values()) room.flush();
  }
  room<S, M, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    handlers: RoomHandlers<S, M, V, Slots, Keys>, decode: SubscriptionCodec<V, Slots, Keys>, live: RoomCodec<S, M>): LiveRoom<S, M, V, Slots, Keys> {
    if (!this.wants.some(w => sameWant(w, want))) throw new ClientError('UnknownWant');
    const codec = decode as unknown as Sub['codec'];
    let handle: LiveRoom<S, M, V, Slots, Keys> | undefined;
    const sub: Sub = {
      want: copyWant(want), args: args.slice(), active: true, codec, onEnd: handlers.onEnd,
      notify: change => handlers.onChange?.(handle!, change as Change<V, Slots>),
    };
    const room = new RoomMember(live as RoomCodec<unknown, unknown>, handlers as never, this.link, sub);
    handle = room.handle(subscriptionHandle<V, Slots, Keys>(sub, codec,
      () => this.deferRemoval(() => this.unsubscribe(sub)))) as LiveRoom<S, M, V, Slots, Keys>;
    this.handles.set(handle, sub);
    this.rooms.set(sub, room);
    this.entries.add(sub);
    this.schedule();
    return handle;
  }
  clear(notify: (callback: () => void) => void = callback => callback()): void {
    for (const room of this.rooms.values()) room.end();
    const cleared: Sub[] = [];
    this.layer.clear();
    for (const sub of this.entries) {
      if (sub.image) cleared.push(sub);
      sub.id = undefined; sub.image = sub.server = undefined;
    }
    for (const sub of cleared) notify(() => sub.notify(invalidation));
  }
  remove(sub: Sub): void {
    sub.active = false; sub.id = undefined; sub.image = sub.server = undefined; this.entries.delete(sub);
    this.layer.delete(sub);
    this.rooms.get(sub)?.drop();
    this.rooms.delete(sub);
  }
  private unsubscribe(sub: Sub): void {
    const id = sub.id;
    this.remove(sub);
    this.removed(id);
  }
  async sendPending(ready: () => boolean, send: (frame: Frame) => Promise<void>, exhausted: () => Promise<void>): Promise<void> {
    for (const sub of this.entries) {
      if (!ready()) return;
      if (!sub.active || sub.id !== undefined) continue;
      if (this.nextSub > 0xffffffff) { await exhausted(); return; }
      sub.id = this.nextSub++;
      await send({tag: 'Subscribe', values: [sub.id, this.wants.findIndex(w => sameWant(w, sub.want)),
        sub.args, {tag: 'None'}]});
    }
  }
  recompute(overlays: Map<symbol, Overlay>, notify: (fn: () => void) => void,
    diagnostic: ((message: string) => void) | undefined, staged?: Map<Sub, ReturnType<typeof stageImage>>): void {
    const next: Layer = new Map();
    const diagnostics: string[] = [];
    for (const [id, overlay] of overlays) {
      if (overlay.done && [...overlay.writes].every(sub => !sub.active || sub.server)) {
        overlays.delete(id);
        continue;
      }
      try { runOverlay(overlay, next, this.handles, code => new ClientError(code)); }
      catch (error) {
        overlays.delete(id);
        diagnostics.push(String(error));
      }
    }
    const changes: Array<() => void> = [];
    const affected = new Set([...staged?.keys() ?? [], ...this.layer.keys(), ...next.keys()]);
    for (const sub of affected) {
      const change = commitVisible(sub, staged?.get(sub), this.layer.get(sub), next.get(sub));
      const id = sub.id;
      if (change) changes.push(() => { if (sub.id === id) sub.notify(change); });
    }
    this.layer = next;
    for (const change of changes) notify(change);
    for (const message of diagnostics) notify(() => diagnostic?.(message));
  }
}
