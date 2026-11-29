import {stageImage, stageImageValue, type BatchFrame, type Change, type StagedBatch, type Sub, type Subscription} from './image.js';
import type {Options} from './client-api.js';
import type {Subscriptions} from './subscriptions.js';
import type {SubscriptionEnd} from './wire.js';

export interface Occurrence<P> {
  readonly version: bigint;
  readonly order: number;
  readonly payload: P;
}

export interface EventGap { readonly after: bigint | undefined }

export interface EventHandlers<P, V, Slots extends object, Keys extends Record<keyof Slots, unknown>> {
  onChange?: (sub: Subscription<V, Slots, Keys>, change: Change<V, Slots>) => void;
  onEvent?: (sub: Subscription<V, Slots, Keys>, event: Occurrence<P>) => void;
  onGap?: (sub: Subscription<V, Slots, Keys>, gap: EventGap) => void;
  onEnd?: (reason: SubscriptionEnd) => void;
}

export type DecodeEventGroup<P> = (bytes: Uint8Array) => {
  value: Uint8Array | undefined;
  events: Array<Omit<Occurrence<P>, 'version'>>;
};

export interface EventFeed {
  decode: DecodeEventGroup<unknown>;
  onEvent(event: Occurrence<unknown>): void;
  onGap(gap: EventGap): void;
}

export function eventCallback(callback: () => void, diagnostic?: (message: string) => void): void {
  try { callback(); }
  catch (error) {
    try { diagnostic?.(String(error)); } catch {}
  }
}

function stageEventBatch(subscriptions: Iterable<Sub>, frame: BatchFrame) {
  const [version, complete, groups] = frame.values;
  const indexed = new Map(groups.map(group => [group.sub, group]));
  const completing = new Set(complete);
  if (indexed.size !== groups.length || completing.size !== complete.length ||
      complete.some(id => !indexed.has(id))) throw new TypeError('invalid batch groups');
  const staged = new Map<Sub, ReturnType<typeof stageImage>>();
  const events: {id: number; feed: EventFeed; event: Occurrence<unknown>}[] = [];
  for (const sub of subscriptions) {
    const id = sub.id;
    if (id === undefined) continue;
    const group = indexed.get(id);
    if (!group) continue;
    const replace = completing.has(id);
    if (!replace && !sub.server) throw new TypeError('delta before complete');
    const feed = sub.event;
    if (!feed) {
      staged.set(sub, stageImage(sub.codec, sub.server, group, replace));
      continue;
    }
    const envelope = feed.decode(group.value);
    if (replace && (envelope.value === undefined || envelope.events.length !== 0)) {
      throw new TypeError('invalid complete event image');
    }
    staged.set(sub, stageImageValue(sub.codec, sub.server, group, replace, envelope.value));
    for (const occurrence of envelope.events) events.push({id, feed, event: {...occurrence, version}});
  }
  events.sort((a, b) => a.event.order - b.event.order || a.id - b.id);
  return {staged, events};
}

export class EventDelivery {
  private version?: bigint;
  dispatching = false;

  constructor(private options: Options) {}

  private notify = (callback: () => void) => eventCallback(callback, this.options.onDiagnostic);

  prepare = (subscriptions: Iterable<Sub>, frame: BatchFrame): StagedBatch => {
    const {staged, events} = stageEventBatch(subscriptions, frame);
    return {staged, dispatch: (publish, onBatch) => {
      this.version = frame.values[0];
      this.dispatching = true;
      try {
        publish(this.notify);
        for (const {feed, event} of events) this.notify(() => feed.onEvent(event));
        this.notify(onBatch);
      } finally { this.dispatching = false; }
    }};
  };

  clear(subscriptions: Subscriptions): void {
    const feeds = [...subscriptions.entries].flatMap(sub => sub.server && sub.event ? [sub.event] : []);
    const after = this.version;
    this.version = undefined;
    this.dispatching = true;
    try {
      subscriptions.clear(this.notify);
      for (const feed of feeds) this.notify(() => feed.onGap({after}));
    } finally { this.dispatching = false; }
  }
}
