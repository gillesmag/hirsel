import {foldGroups, stageImageValue, type BatchFrame, type Change, type StagedBatch, type Sub, type Subscription} from './image.js';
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

// Decodes one occurrence's payload from P's codec bytes.
export type DecodePayload<P> = (bytes: Uint8Array) => P;

export interface EventFeed {
  decode: DecodePayload<unknown>;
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
  const [version, groups] = frame.values;
  const steps = foldGroups(groups);
  const staged: StagedBatch['staged'] = new Map();
  const events: {id: number; feed: EventFeed; event: Occurrence<unknown>}[] = [];
  for (const sub of subscriptions) {
    const id = sub.id;
    if (id === undefined) continue;
    const step = steps.get(id);
    if (!step) continue;
    if (!step.first && !sub.server) throw new TypeError('delta before complete');
    const feed = sub.event;
    if (!feed && step.events.length !== 0) throw new TypeError('events on an ordinary subscription');
    staged.set(sub, stageImageValue(sub.codec, sub.server, step, step.replaced, step.value));
    if (!feed) continue;
    for (const {order, payload} of step.events) events.push({id, feed, event: {version, order, payload: feed.decode(payload)}});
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
