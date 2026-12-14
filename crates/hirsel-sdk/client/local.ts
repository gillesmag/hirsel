import {equal} from './bindings.js';
import type {EntryKind} from './client-api.js';
import type {CallOptions, SubscriptionControl} from './image.js';
import {key as hex} from './image.js';
import {applyEdits, contains, frame, inputOf, ReadScope, type Coverage, type Demand, type Edit as Change, type Frame,
  type Input, type KeyedSlot, type KeyOf, type LocalCodec, type QueryShape, type RowOf, type Scope,
  type SlotDescriptor, type SlotName} from './local-domain.js';
import type {Want} from './protocol/frame.js';
import type {PendingCall} from './publication.js';
export {all, both} from './local-domain.js';
export type {Bound, Coverage, Cursor, Demand, Input, LocalCodec, QueryShape, Scope, SlotDescriptor, SlotKind, SlotShape,
  Span, Step} from './local-domain.js';

export type Basis = {readonly id: string; readonly freshness: 'live' | 'saved'};
export type Mode = 'committed' | 'predicted' | 'scenario';
export interface Observation<T, M extends Mode> {
  readonly value: T;
  readonly basis: Basis;
  readonly mode: M;
  readonly intents: readonly bigint[];
  readonly decided: readonly bigint[];
  readonly pending: readonly bigint[];
}
export type Blocked =
  | {readonly tag: 'NeedsData'; readonly slot: string; readonly demand: readonly Demand[]}
  | {readonly tag: 'Repairing' | 'Pending' | 'Ended'}
  | {readonly tag: 'Unavailable'; readonly reason: string}
  | {readonly tag: 'RuleFault'; readonly cause: unknown};
export type Answer<T, M extends Mode = 'committed' | 'predicted'> =
  | {readonly tag: 'Ready'; readonly observation: Observation<T, M>} | Blocked;
export type Pin =
  | {readonly tag: 'Ready'; readonly basis: Basis; readonly bytes: bigint; readonly unpin: () => Promise<void>}
  | {readonly tag: 'Incomplete'; readonly missing: readonly Demand[]}
  | {readonly tag: 'Capacity'; readonly required: bigint; readonly available: bigint}
  | {readonly tag: 'Unsupported' | 'Refused'};

const argsBrand: unique symbol = Symbol();
export interface EntryDescriptor<A = unknown> {
  readonly key: string;
  readonly kind: EntryKind;
  readonly want: Want;
  readonly [argsBrand]?: (args: A) => void;
}
export interface QueryDescriptor {
  readonly want: Want; readonly slots: readonly SlotDescriptor[];
  // How long a committed image may outlive its session; only Pinnable admits a durable pin.
  readonly retention?: {readonly tag: 'Volatile' | 'Cached'} | {readonly tag: 'Pinnable'; readonly maxBytes: bigint};
}
export type Command<A> = ((args: A, options?: CallOptions) => PendingCall<unknown>) & {readonly entry: EntryDescriptor<A>};
export type Decision<R> = {readonly tag: 'Ok'; readonly value: R} | {readonly tag: 'Error'; readonly reason: unknown};
export type Edit<Q extends QueryShape> = {[S in KeyedSlot<Q>]:
  | {readonly tag: 'Put'; readonly slot: S; readonly key: KeyOf<Q, S>; readonly row: RowOf<Q, S>}
  | {readonly tag: 'Delete'; readonly slot: S; readonly key: KeyOf<Q, S>}}[KeyedSlot<Q>];

const ruleBrand: unique symbol = Symbol();
export interface Rule<A, N> { readonly [ruleBrand]?: {args: (args: A) => void; need: N} }
type Fits<Q extends QueryShape> =
  | {[S in SlotName<Q>]: {readonly slot: S; readonly key: KeyOf<Q, S>; readonly row: (row: RowOf<Q, S>) => RowOf<Q, S>}}[SlotName<Q>]
  | {readonly query: (query: Q) => Q};

const queryBrand: unique symbol = Symbol();
export interface Viewable<Q extends QueryShape> extends SubscriptionControl { readonly [queryBrand]?: Q }

export type Standing = 'open' | 'decided' | 'withheld';
export interface LocalIntent {
  readonly id: bigint;
  readonly order: bigint;
  readonly want: Want;
  readonly args: unknown;
  readonly standing: Standing;
}
export type LocalPublication =
  | {readonly tag: 'Pending' | 'Ended'}
  | {readonly tag: 'Unavailable'; readonly reason: string}
  | {readonly tag: 'Ready'; readonly basis: Basis; readonly repairing: boolean;
      readonly image: ReadonlyMap<string, ReadonlyMap<string, unknown>>;
      readonly coverage: Readonly<Record<string, Coverage>>;
      readonly intents: readonly LocalIntent[]};
export interface LocalFeed {
  readonly query: QueryDescriptor;
  readonly args: unknown;
  readonly codec: LocalCodec;
  current(): LocalPublication;
  observe(listener: () => void): () => void;
  release(): void;
  pin?(): Promise<Pin>;
}

const feeds = new WeakMap<object, LocalFeed>();
const owned = new WeakSet<object>();
export function attachLocalFeed(handle: SubscriptionControl, feed: LocalFeed): void {
  if (feeds.has(handle)) throw new TypeError('LocalFeedAttached');
  feeds.set(handle, feed);
}

type Outcome = {readonly tag: 'Edits'; readonly edits: readonly Change[]} | {readonly tag: 'Held'};
interface RuleImpl {
  readonly entry: EntryDescriptor;
  readonly slots: readonly string[] | undefined;
  apply(frame: Frame, feed: LocalFeed, args: unknown): Outcome;
}
const rules = new WeakMap<object, RuleImpl>();
export const MAX_EDITS = 1024;
export const MAX_DRAFTS = 64;

function descriptor(command: unknown): EntryDescriptor {
  const entry = typeof command === 'function' ? (command as {entry?: EntryDescriptor}).entry : undefined;
  if (!entry || !Object.isFrozen(entry) || !entry.want || entry.kind !== 'transact') throw new TypeError('EntryDescriptorRequired');
  return entry;
}

const sameWant = (a: Want, b: Want) => a.args_fp === b.args_fp && a.result_fp === b.result_fp &&
  a.recovery.tag === b.recovery.tag && (a.recovery.tag === 'None' || b.recovery.tag === 'Some' && a.recovery.value.tag === b.recovery.value.tag) &&
  equal(a.identity, b.identity);

function bind<A, N>(impl: RuleImpl): Rule<A, N> {
  const rule = Object.freeze({});
  rules.set(rule, impl);
  return rule as Rule<A, N>;
}

export function replace<A, const S extends string, const K, R>(command: Command<A>, slot: S, keyOf: (args: A) => K,
  change: (row: R, args: A) => Decision<R>): Rule<A, {readonly slot: S; readonly key: K; readonly row: (row: R) => R}> {
  const entry = descriptor(command);
  return bind({entry, slots: [slot], apply(frame, feed, args) {
    const state = frame.get(slot);
    if (!state || state.kind === 'cell') throw new TypeError(`WrongSlotKind ${slot}`);
    const bytes = feed.codec.key(slot, keyOf(args as A));
    const key = hex(bytes);
    if (!state.rows.has(key)) return {tag: 'Held'};
    const decision = change(state.rows.get(key) as R, args as A);
    if (decision.tag === 'Error') return {tag: 'Held'};
    if (decision.tag !== 'Ok') throw new TypeError('InvalidDecision');
    return {tag: 'Edits', edits: [{slot, key, row: feed.codec.row(slot, bytes, decision.value)}]};
  }});
}

export function rule<Q extends QueryShape, A, T>(command: Command<A>, select: (scope: Scope<Q>, args: A) => Input<T>,
  transform: (input: T, args: A) => readonly Edit<Q>[]): Rule<A, {readonly query: (query: Q) => Q}> {
  const entry = descriptor(command);
  return bind({entry, slots: undefined, apply(frame, feed, args) {
    const scope = new ReadScope(frame, feed.codec, feed.args);
    let state;
    try { state = inputOf(scope, select(scope.facade<Q>(), args as A)); }
    finally { scope.open = false; }
    if (scope.demands.length > 0 || !state.known) return {tag: 'Held'};
    const edits = transform(state.value as T, args as A);
    if (!Array.isArray(edits)) throw new TypeError('InvalidEdits');
    if (edits.length > MAX_EDITS) throw new RangeError('EditBound');
    return {tag: 'Edits', edits: edits.map((edit: Edit<Q>) => {
      const bytes = feed.codec.key(edit.slot, edit.key);
      if (edit.tag === 'Delete') return {slot: edit.slot, key: hex(bytes), row: undefined};
      if (edit.tag !== 'Put') throw new TypeError('InvalidEdit');
      return {slot: edit.slot, key: hex(bytes), row: feed.codec.row(edit.slot, bytes, edit.row)};
    })};
  }});
}

function validate(base: Frame, edits: readonly Change[]): void {
  if (edits.length > MAX_EDITS) throw new RangeError('EditBound');
  const seen = new Set<string>();
  for (const {slot, key} of edits) {
    const state = base.get(slot);
    if (!state || state.kind === 'cell') throw new TypeError(`EditSlot ${slot}`);
    const id = slot + '\0' + key;
    if (seen.has(id)) throw new TypeError('DuplicateEdit');
    seen.add(id);
    if (!contains(state, key)) throw new TypeError(`EditOutOfScope ${slot}`);
  }
}

interface Projection {
  readonly frame: Frame;
  readonly intents: readonly bigint[];
  readonly decided: readonly bigint[];
  readonly pending: readonly bigint[];
  readonly repairing: ReadonlySet<string> | 'all';
  readonly faults: ReadonlyMap<string | undefined, unknown>;
}

function fold(base: Frame, feed: LocalFeed, published: readonly LocalIntent[], bound: readonly RuleImpl[], repairing: boolean): Projection {
  let current = base;
  const intents: bigint[] = [], decided: bigint[] = [], pending: bigint[] = [];
  const blocked = new Set<string | undefined>();
  const repairs = new Set<string>();
  let repairAll = repairing;
  const faults = new Map<string | undefined, unknown>();
  const touches = (impl: RuleImpl, set: ReadonlySet<string | undefined>) =>
    set.has(undefined) || (impl.slots === undefined ? set.size > 0 : impl.slots.some(s => set.has(s)));
  const mark = (impl: RuleImpl | undefined, set: Set<string | undefined>) => {
    if (!impl || impl.slots === undefined) set.add(undefined); else for (const s of impl.slots) set.add(s);
  };
  const ordered = [...published].sort((a, b) => a.order < b.order ? -1 : a.order > b.order ? 1 : 0);
  for (const intent of ordered) {
    const impl = bound.find(r => sameWant(r.entry.want, intent.want));
    if (intent.standing === 'withheld') {
      pending.push(intent.id);
      if (impl) mark(impl, blocked); else blocked.add(undefined);
      continue;
    }
    if (!impl) {
      pending.push(intent.id);
      continue;
    }
    if (touches(impl, blocked)) {
      pending.push(intent.id);
      mark(impl, blocked);
      continue;
    }
    let outcome: Outcome;
    try {
      outcome = impl.apply(current, feed, intent.args);
      if (outcome.tag === 'Edits') validate(current, outcome.edits);
    } catch (cause) {
      pending.push(intent.id);
      mark(impl, blocked);
      for (const slot of impl.slots ?? [undefined]) faults.set(slot, cause);
      if (intent.standing === 'decided') { if (impl.slots) impl.slots.forEach(s => repairs.add(s)); else repairAll = true; }
      continue;
    }
    if (outcome.tag === 'Held') {
      pending.push(intent.id);
      if (intent.standing === 'decided') { if (impl.slots) impl.slots.forEach(s => repairs.add(s)); else repairAll = true; }
      continue;
    }
    current = applyEdits(current, outcome.edits);
    intents.push(intent.id);
    if (intent.standing === 'decided') decided.push(intent.id);
  }
  return {frame: current, intents, decided, pending, repairing: repairAll ? 'all' : repairs, faults};
}

export type Select<Q extends QueryShape, A, T> = (scope: Scope<Q>, args: A) => Input<T>;
export type Drafts<W extends readonly unknown[]> = {readonly [I in keyof W]: readonly [Command<W[I]>, NoInfer<W[I]>]};
export interface WhatIf<W extends readonly unknown[]> { readonly with: Drafts<W> }
export interface LocalOptions { readonly onError?: (error: unknown) => void }

export interface View<Q extends QueryShape> {
  read<A, T>(select: Select<Q, A, T>, args: NoInfer<A>): Answer<T>;
  read<A, T, const W extends readonly unknown[]>(select: Select<Q, A, T>, args: NoInfer<A>, options: WhatIf<W>): Answer<T, 'scenario'>;
  committed<A, T>(select: Select<Q, A, T>, args: NoInfer<A>): Answer<T, 'committed'>;
  watch<A, T>(select: Select<Q, A, T>, args: NoInfer<A>, onChange: (answer: Answer<T>) => void): () => void;
  pin(): Promise<Pin>;
  close(): void;
}

type Ready = Extract<LocalPublication, {tag: 'Ready'}>;
interface Prepared { readonly publication: Ready; readonly base: Frame; projection?: Projection }
interface Watcher {
  readonly select: Select<QueryShape, unknown, unknown>;
  readonly args: unknown;
  readonly listener: (answer: Answer<unknown>) => void;
  live: boolean;
  seen?: LocalPublication;
}

const ended: Blocked = Object.freeze({tag: 'Ended'});
const reportLater = (error: unknown) => queueMicrotask(() => { throw error; });

export function local<Q extends QueryShape>(handle: Viewable<Q>, ruleList: readonly Rule<any, Fits<NoInfer<Q>>>[] = [],
  {onError = reportLater}: LocalOptions = {}): View<Q> {
  if (owned.has(handle)) throw new TypeError('SubscriptionOwned');
  const feed = feeds.get(handle);
  let bound: RuleImpl[];
  try {
    if (!feed) throw new TypeError('LocalFeedRequired');
    bound = ruleList.map(r => {
      const impl = rules.get(r as object);
      if (!impl) throw new TypeError('ExpectedRule');
      return impl;
    });
    for (let i = 0; i < bound.length; i++) {
      for (let j = 0; j < i; j++) if (sameWant(bound[i].entry.want, bound[j].entry.want)) throw new TypeError('DuplicateRule');
    }
  } catch (error) {
    handle.unsubscribe();
    throw error;
  }
  owned.add(handle);
  const source = feed!;
  let closed = false, closing = false, dispatching = false, again = false;
  let seen: LocalPublication | undefined;
  let prepared: Prepared | Blocked = {tag: 'Pending'};
  const watchers = new Set<Watcher>();

  function prepare(): Prepared | Blocked {
    if (closed) return ended;
    const publication = source.current();
    if (publication === seen) return prepared;
    seen = publication;
    if (publication.tag === 'Ready') {
      try { prepared = {publication, base: frame(source.query.slots, publication.image, publication.coverage)}; }
      catch (error) { prepared = {tag: 'Unavailable', reason: error instanceof Error ? error.message : String(error)}; }
    } else prepared = publication.tag === 'Unavailable' ? publication : {tag: publication.tag};
    return prepared;
  }

  function evaluate<T, M extends Mode>(frame: Frame, select: Select<Q, unknown, T>, args: unknown, mode: M,
    meta: Pick<Observation<T, M>, 'intents' | 'decided' | 'pending'>, basis: Basis, projection?: Projection): Answer<T, M> {
    const scope = new ReadScope(frame, source.codec, source.args);
    let state;
    try { state = inputOf(scope, select(scope.facade<Q>(), args)); }
    finally { scope.open = false; }
    if (projection) {
      const {repairing, faults} = projection;
      if (repairing === 'all' || [...scope.touched].some(s => repairing.has(s))) return {tag: 'Repairing'};
      for (const [slot, cause] of faults) if (slot === undefined || scope.touched.has(slot)) return {tag: 'RuleFault', cause};
    }
    if (scope.demands.length > 0 || !state.known) {
      return {tag: 'NeedsData', slot: scope.demands[0]?.slot ?? '', demand: Object.freeze([...scope.demands])};
    }
    return {tag: 'Ready', observation: Object.freeze({value: state.value as T, basis, mode, ...meta})};
  }

  function project(ready: Prepared): Projection {
    return ready.projection ??= fold(ready.base, source, ready.publication.intents, bound, ready.publication.repairing);
  }

  function predicted<T>(select: Select<Q, unknown, T>, args: unknown): Answer<T> {
    const ready = prepare();
    if (!('publication' in ready)) return ready;
    const p = project(ready);
    return evaluate(p.frame, select, args, p.intents.length > 0 ? 'predicted' : 'committed', p, ready.publication.basis, p);
  }

  function scenario<T>(select: Select<Q, unknown, T>, args: unknown, drafts: readonly (readonly [unknown, unknown])[]): Answer<T, 'scenario'> {
    if (!Array.isArray(drafts)) throw new TypeError('ExpectedDrafts');
    if (drafts.length > MAX_DRAFTS) return {tag: 'Unavailable', reason: 'DraftBound'};
    const impls = drafts.map(([command]) => {
      const entry = descriptor(command);
      return bound.find(r => sameWant(r.entry.want, entry.want));
    });
    const missing = impls.findIndex(impl => !impl);
    if (missing >= 0) return {tag: 'Unavailable', reason: `NoRule ${missing}`};
    const ready = prepare();
    if (!('publication' in ready)) return ready;
    const p = project(ready);
    let current = p.frame;
    for (let i = 0; i < drafts.length; i++) {
      let outcome: Outcome;
      try {
        outcome = impls[i]!.apply(current, source, drafts[i][1]);
        if (outcome.tag === 'Edits') validate(current, outcome.edits);
      } catch (cause) { return {tag: 'RuleFault', cause}; }
      if (outcome.tag === 'Held') return {tag: 'Unavailable', reason: `DraftHeld ${i}`};
      current = applyEdits(current, outcome.edits);
    }
    return evaluate(current, select, args, 'scenario', p, ready.publication.basis, p);
  }

  function committed<T>(select: Select<Q, unknown, T>, args: unknown): Answer<T, 'committed'> {
    const ready = prepare();
    if (!('publication' in ready)) return ready;
    const pending = Object.freeze(ready.publication.intents.map(i => i.id));
    return evaluate(ready.base, select, args, 'committed', {intents: [], decided: [], pending}, ready.publication.basis);
  }

  function deliver(watcher: Watcher) {
    if (!watcher.live || closing) return;
    prepare();
    if (watcher.seen === seen) return;
    watcher.seen = seen;
    try { watcher.listener(predicted(watcher.select as Select<Q, unknown, unknown>, watcher.args)); }
    catch (error) { onError(error); }
  }

  function guarded(run: () => void) {
    if (dispatching) { again = true; return; }
    dispatching = true;
    try {
      run();
      while (again && !closing && !closed) {
        again = false;
        for (const watcher of [...watchers]) deliver(watcher);
      }
    } finally {
      dispatching = false;
      again = false;
      for (const watcher of [...watchers]) if (!watcher.live) watchers.delete(watcher);
      if (closing) shutdown();
    }
  }

  const stop = source.observe(() => {
    if (!closed) guarded(() => { for (const watcher of [...watchers]) deliver(watcher); });
  });

  function shutdown() {
    if (closed) return;
    closed = true;
    for (const watcher of watchers) watcher.live = false;
    watchers.clear();
    prepared = ended;
    try { stop(); }
    finally {
      try { source.release(); }
      finally { handle.unsubscribe(); }
    }
  }

  const view = {
    read(select: Select<Q, unknown, unknown>, args: unknown, options?: WhatIf<readonly unknown[]>) {
      if (closed) return ended;
      return options === undefined ? predicted(select, args) : scenario(select, args, options.with);
    },
    committed(select: Select<Q, unknown, unknown>, args: unknown) {
      return closed ? ended : committed(select, args);
    },
    watch(select: Select<Q, unknown, unknown>, args: unknown, listener: (answer: Answer<unknown>) => void) {
      const watcher: Watcher = {select: select as Watcher['select'], args, listener, live: !closed && !closing};
      if (!watcher.live) {
        listener(ended);
        return () => {};
      }
      watchers.add(watcher);
      if (dispatching) deliver(watcher);
      else guarded(() => deliver(watcher));
      return () => { watcher.live = false; if (!dispatching) watchers.delete(watcher); };
    },
    pin(): Promise<Pin> {
      if (closed || !source.pin) return Promise.resolve({tag: 'Unsupported'});
      return source.pin();
    },
    close() {
      if (closed || closing) return;
      if (dispatching) { closing = true; for (const watcher of watchers) watcher.live = false; return; }
      shutdown();
    },
  };
  return Object.freeze(view) as View<Q>;
}
