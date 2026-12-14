import type {State} from './client-api.js';
import {slotCover, type Cover} from './cover.js';
import type {PinResult} from './kept.js';
import {subscriptionReader, type Sub, type SubscriptionControl} from './image.js';
import {attachLocalFeed, type Coverage, type LocalCodec, type LocalFeed, type LocalIntent, type LocalPublication, type Pin,
  type QueryDescriptor} from './local.js';
import type {Want} from './protocol/frame.js';
import {fatePositions, type Publication} from './publication.js';
import {standing, type Folded, type PreviewSession} from './signals.js';

/** The client surface a feed reads: the session's intents, Fates and connection state. `Client` is one. */
export interface FeedSession extends PreviewSession {
  readonly state: State;
  observeState(listener: () => void): () => void;
  /** Pins a handle's committed image durably; without it a feed's `pin()` answers `Unsupported`. */
  pin?(handle: object, maxBytes: number | null): Promise<PinResult>;
}
export interface FeedOptions {
  /** A stored intent's arguments as the view's rules take them, from the entry key and the stub's decoding. */
  readonly intentArgs?: (key: string, args: unknown) => unknown;
  /** Prefixes every basis id, to tell installations apart. */
  readonly label?: string;
  readonly onError?: (error: unknown) => void;
}
/** What the generated SDK knows about one subscription: its query, decoded arguments and key and row codecs. */
export interface FeedSpec {
  readonly query: QueryDescriptor;
  readonly args: unknown;
  readonly codec: LocalCodec;
  /** Why a committed value withholds its image (a Place's denial answers `Revoked`), or undefined to publish it. */
  readonly unavailable?: (value: unknown) => string | undefined;
  /** Replaces the session's pin of this handle. */
  readonly pin?: () => Promise<Pin>;
}
export interface LocalFeeds {
  /** Builds the handle's feed and attaches it, so `local(handle)` reads this session's state. Attaching a
   * handle that already has a feed returns that feed unchanged. */
  attach(handle: SubscriptionControl, spec: FeedSpec): LocalFeed;
  feed(handle: SubscriptionControl): LocalFeed | undefined;
  /** Feeds not yet released, and the listeners observing them. */
  readonly open: number;
  readonly observers: number;
  handles(): SubscriptionControl[];
  /** Stops reading the session; every feed then publishes `Ended`. */
  close(): void;
}

// A stored intent as the fold keeps it: the `signals.ts` fold state plus what a rule needs to project it.
type Known = Folded & {readonly want: Want; readonly args: unknown};
interface Entry {
  readonly handle: SubscriptionControl;
  readonly spec: FeedSpec;
  readonly feed: LocalFeed;
  readonly listeners: Set<() => void>;
  released: boolean;
  cache?: {readonly epoch: number; readonly publication: LocalPublication};
}

const intentKey = (bytes: Uint8Array) => bytes.reduce((n, byte) => n << 8n | BigInt(byte), 0n);
const byOrder = (a: Folded, b: Folded) => a.order < b.order ? -1 : a.order > b.order ? 1 : 0;

function coverage(cover: Cover): Coverage {
  if (cover.tag === 'Opaque') return {tag: 'Opaque'};
  return {tag: 'Covered', spans: cover.spans.map(([lo, hi]) => ({
    lo: lo === null ? {tag: 'Unbounded'} : {tag: 'Included', key: lo},
    hi: hi === null ? {tag: 'Unbounded'} : {tag: 'Excluded', key: hi}})),
    ...(cover.tail !== null && {tail: cover.tail})} as Coverage;
}

// The query's declaration bounds the pin; one that is not Pinnable is refused by the host.
async function hostPin(session: FeedSession, handle: SubscriptionControl, query: QueryDescriptor, label: string): Promise<Pin> {
  const retention = query.retention;
  const maxBytes = retention?.tag === 'Pinnable'
    ? Number(retention.maxBytes < BigInt(Number.MAX_SAFE_INTEGER) ? retention.maxBytes : BigInt(Number.MAX_SAFE_INTEGER)) : null;
  const result = await session.pin!(handle, maxBytes);
  switch (result.tag) {
    case 'Ready': return {tag: 'Ready', basis: {id: `${label}pin:${result.pin.toString(16)}@${result.basis.version}`, freshness: 'live'},
      bytes: BigInt(result.bytes), unpin: async () => { await result.unpin(); }};
    case 'Incomplete': return {tag: 'Incomplete', missing: []};
    case 'Capacity': return {tag: 'Capacity', required: BigInt(result.required), available: BigInt(result.available)};
    default: return {tag: result.tag};
  }
}

/** The kernel side of `local()`: one `LocalFeed` per subscription handle, folded from the session's committed
 * image, cover and Round proof and its stored intents and Fates with the `signals.ts` standing rule. */
export function localFeeds(session: FeedSession, {intentArgs, label = '', onError}: FeedOptions = {}): LocalFeeds {
  const entries = new Map<SubscriptionControl, Entry>();
  // Every stored intent seen, kept past its listing until its Fate: a success stays until no image owes it.
  const known = new Map<bigint, Known>();
  const undecodable = new Set<bigint>();
  let epoch = 0, closed = false;

  function learn() {
    for (const p of session.pending('arguments')) {
      if (p.queue.length === 0 || p.phase.tag === 'Retained') continue;
      const id = intentKey(p.intent), {phase} = p;
      const sent = phase.tag === 'Sent' || phase.tag === 'Preparing';
      const at = phase.tag === 'Persisted' || phase.tag === 'Sent' ? phase.value : undefined;
      const k = known.get(id);
      if (k) { if (at !== undefined) k.position = at; k.sent ||= sent; continue; }
      if (undecodable.has(id)) continue;
      let decoded;
      try { decoded = session.decodeIntent(p); } catch (error) { onError?.(error); }
      if (!decoded) { undecodable.add(id); continue; }
      const args = intentArgs ? intentArgs(decoded.key, decoded.args) : decoded.args;
      known.set(id, {id, order: p.order, queue: intentKey(p.queue), want: p.entry, args, sent, decided: false,
        ...(at !== undefined && {position: at})});
    }
  }

  function changed() {
    epoch++;
    for (const entry of [...entries.values()]) for (const listener of [...entry.listeners]) listener();
  }

  function published(unit: Publication) {
    learn();
    if (unit.tag !== 'Room' && unit.tag !== 'Latest' && unit.fates.length > 0) {
      // A failed intent is still listed, as `Retained`; a succeeded one is not.
      const retained = new Set(session.pending('arguments').filter(p => p.phase.tag === 'Retained').map(p => intentKey(p.intent)));
      for (const fate of unit.fates) {
        const k = known.get(fate.intent);
        undecodable.delete(fate.intent);
        if (!k) continue;
        if (fate.outcome.tag === 'Returned' && !retained.has(fate.intent)) {
          k.decided = k.sent = true;
          const at = fatePositions.get(fate);
          if (at !== undefined) k.position = at;
        } else known.delete(fate.intent);
      }
    }
    if ((unit.tag === 'Gap' && unit.scopeChanged) || (unit.tag === 'Ended' && unit.handle === undefined)) {
      known.clear();
      undecodable.clear();
    }
    changed();
  }

  // The session is observed only while a feed is attached, so a client without feeds pays nothing per exchange.
  let stops: (() => void)[] = [];
  function watch() {
    stops = [
      session.observe(published),
      session.observeIntents(() => { learn(); changed(); }),
      session.observeState(changed),
    ];
    learn();
  }
  // With no feed left, nothing would see the session's Fates, so what it knew is dropped and relearned on the next attach.
  function unwatch() {
    for (const stop of stops.splice(0)) stop();
    known.clear();
    undecodable.clear();
  }

  // The session's stored intents over one image, in submission order.
  function intents(state: Sub, current: boolean): LocalIntent[] {
    const out: LocalIntent[] = [];
    let blocked = false;
    for (const k of [...known.values()].sort(byOrder)) {
      const s = standing(k, current ? state.proof : undefined, current && !state.due, blocked);
      if (s === 'withheld') blocked = true;
      if (s === undefined) { if (k.decided) known.delete(k.id); continue; }
      out.push({id: k.id, order: k.order, want: k.want, args: k.args, standing: s});
    }
    return out;
  }

  function publish(entry: Entry): LocalPublication {
    const reader = subscriptionReader(entry.handle as never);
    const state = reader?.state as Sub | undefined;
    if (!state?.active) return {tag: 'Ended'};
    const live = session.state === 'Ready';
    if (!state.image) return live ? {tag: 'Pending'} : {tag: 'Unavailable', reason: 'Offline'};
    const reason = entry.spec.unavailable?.(state.image.value.decoded);
    if (reason !== undefined) return {tag: 'Unavailable', reason};
    const slots = entry.spec.query.slots.map(s => s.name);
    const image = new Map<string, ReadonlyMap<string, unknown>>();
    for (const name of slots) {
      const slot = state.image.slots.get(name);
      image.set(name, new Map([...(slot?.entries ?? [])].map(([key, v]) => [key, v.decoded])));
    }
    // The image's rows are keyed by the codec's keys, so its cover is read in the same key space.
    const prefix = reader!.codec.keyPrefixBytes ?? 0;
    const covered: Record<string, Coverage> = {};
    for (const [slot, cover] of state.cover ?? []) {
      const name = slots[slot];
      if (name !== undefined) covered[name] = coverage(slotCover(cover, prefix));
    }
    const current = !state.restored;
    return {tag: 'Ready', basis: {id: `${label}h${entry.handle.id}#${epoch}`, freshness: current && live ? 'live' : 'saved'},
      repairing: false, image, coverage: covered, intents: intents(state, current)};
  }

  function current(entry: Entry): LocalPublication {
    if (entry.released || closed) return {tag: 'Ended'};
    if (entry.cache?.epoch === epoch) return entry.cache.publication;
    const publication = publish(entry);
    entry.cache = {epoch, publication};
    return publication;
  }

  return {
    attach(handle, spec) {
      if (closed) throw new TypeError('LocalFeedsClosed');
      const attached = entries.get(handle);
      if (attached) return attached.feed;
      if (entries.size === 0) watch();
      const listeners = new Set<() => void>();
      const pin = spec.pin ?? (session.pin && (() => hostPin(session, handle, spec.query, label)));
      const entry: Entry = {handle, spec, listeners, released: false, feed: {
        query: spec.query, args: spec.args, codec: spec.codec,
        current: () => current(entry),
        observe: listener => {
          const once = () => listener();
          listeners.add(once);
          return () => { listeners.delete(once); };
        },
        release: () => {
          if (entry.released) return;
          entry.released = true;
          listeners.clear();
          entries.delete(handle);
          if (entries.size === 0 && !closed) unwatch();
          handle.unsubscribe();
        },
        ...(pin && {pin}),
      }};
      entries.set(handle, entry);
      attachLocalFeed(handle, entry.feed);
      return entry.feed;
    },
    feed: handle => entries.get(handle)?.feed,
    get open() { return entries.size; },
    get observers() { let n = 0; for (const e of entries.values()) n += e.listeners.size; return n; },
    handles: () => [...entries.keys()],
    close() {
      if (closed) return;
      closed = true;
      for (const entry of entries.values()) { entry.released = true; entry.listeners.clear(); }
      entries.clear();
      unwatch();
    },
  };
}
