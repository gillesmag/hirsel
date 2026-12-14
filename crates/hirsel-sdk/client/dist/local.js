import { equal } from './bindings.js';
/**
 * @import {EntryKind} from './client-api.js'
 */
/**
 * @import {CallOptions, SubscriptionControl} from './image.js'
 */
import { key as hex } from './image.js';
/**
 * @import {Coverage, Demand, Edit as Change, Frame, Input, KeyedSlot, KeyOf, LocalCodec, QueryShape, RowOf, Scope, SlotDescriptor, SlotName} from './local-domain.js'
 */
import { applyEdits, contains, frame, inputOf, ReadScope } from './local-domain.js';
/**
 * @import {Want} from './protocol/frame.js'
 */
/**
 * @import {PendingCall} from './publication.js'
 */
export { all, both } from './local-domain.js';
/**
 * @typedef {{readonly id: string; readonly freshness: 'live' | 'saved'}} Basis
 */
/**
 * @typedef {'committed' | 'predicted' | 'scenario'} Mode
 */
/**
 * @template T
 * @template {Mode} M
 * @typedef {{ readonly value: T; readonly basis: Basis; readonly mode: M; readonly intents: readonly bigint[]; readonly decided: readonly bigint[]; readonly pending: readonly bigint[] }} Observation
 */
/**
 * @typedef {| {readonly tag: 'NeedsData'; readonly slot: string; readonly demand: readonly Demand[]}
  | {readonly tag: 'Repairing' | 'Pending' | 'Ended'}
  | {readonly tag: 'Unavailable'; readonly reason: string}
  | {readonly tag: 'RuleFault'; readonly cause: unknown}} Blocked
 */
/**
 * @template T
 * @template {Mode} [M='committed' | 'predicted']
 * @typedef {| {readonly tag: 'Ready'; readonly observation: Observation<T, M>} | Blocked} Answer
 */
/**
 * @typedef {| {readonly tag: 'Ready'; readonly basis: Basis; readonly bytes: bigint; readonly unpin: () => Promise<void>}
  | {readonly tag: 'Incomplete'; readonly missing: readonly Demand[]}
  | {readonly tag: 'Capacity'; readonly required: bigint; readonly available: bigint}
  | {readonly tag: 'Unsupported' | 'Refused'}} Pin
 */
/**
 * @type {unique symbol}
 */
const argsBrand = Symbol();
/**
 * @template [A=unknown]
 * @typedef {{ readonly key: string; readonly kind: EntryKind; readonly want: Want; readonly [argsBrand]?: (args: A) => void }} EntryDescriptor
 */
/**
 * @typedef {{ readonly want: Want; readonly slots: readonly SlotDescriptor[]; readonly retention?: {readonly tag: 'Volatile' | 'Cached'} | {readonly tag: 'Pinnable'; readonly maxBytes: bigint} }} QueryDescriptor
 */
/**
 * @template A
 * @typedef {((args: A, options?: CallOptions) => PendingCall<unknown>) & {readonly entry: EntryDescriptor<A>}} Command
 */
/**
 * @template R
 * @typedef {{readonly tag: 'Ok'; readonly value: R} | {readonly tag: 'Error'; readonly reason: unknown}} Decision
 */
/**
 * @template {QueryShape} Q
 * @typedef {{[S in KeyedSlot<Q>]:
  | {readonly tag: 'Put'; readonly slot: S; readonly key: KeyOf<Q, S>; readonly row: RowOf<Q, S>}
  | {readonly tag: 'Delete'; readonly slot: S; readonly key: KeyOf<Q, S>}}[KeyedSlot<Q>]} Edit
 */
/**
 * @type {unique symbol}
 */
const ruleBrand = Symbol();
/**
 * @template A
 * @template N
 * @typedef {{ readonly [ruleBrand]?: {args: (args: A) => void; need: N} }} Rule
 */
/**
 * @template {QueryShape} Q
 * @typedef {| {[S in SlotName<Q>]: {readonly slot: S; readonly key: KeyOf<Q, S>; readonly row: (row: RowOf<Q, S>) => RowOf<Q, S>}}[SlotName<Q>]
  | {readonly query: (query: Q) => Q}} Fits
 */
/**
 * @type {unique symbol}
 */
const queryBrand = Symbol();
/**
 * @template {QueryShape} Q
 * @typedef {SubscriptionControl & { readonly [queryBrand]?: Q }} Viewable
 */
/**
 * @typedef {'open' | 'decided' | 'withheld'} Standing
 */
/**
 * @typedef {{ readonly id: bigint; readonly order: bigint; readonly want: Want; readonly args: unknown; readonly standing: Standing }} LocalIntent
 */
/**
 * @typedef {| {readonly tag: 'Pending' | 'Ended'}
  | {readonly tag: 'Unavailable'; readonly reason: string}
  | {readonly tag: 'Ready'; readonly basis: Basis; readonly repairing: boolean;
      readonly image: ReadonlyMap<string, ReadonlyMap<string, unknown>>;
      readonly coverage: Readonly<Record<string, Coverage>>;
      readonly intents: readonly LocalIntent[]}} LocalPublication
 */
/**
 * @typedef {{ readonly query: QueryDescriptor; readonly args: unknown; readonly codec: LocalCodec; current(): LocalPublication; observe(listener: () => void): () => void; release(): void; pin?(): Promise<Pin> }} LocalFeed
 */
const feeds = (/**
 * @type {WeakMap<object, LocalFeed>}
 */
(new WeakMap()));
const owned = (/**
 * @type {WeakSet<object>}
 */
(new WeakSet()));
/**
 * @param {SubscriptionControl} handle
 * @param {LocalFeed} feed
 * @returns {void}
 */
export function attachLocalFeed(handle, feed) {
    if (feeds.has(handle))
        throw new TypeError('LocalFeedAttached');
    feeds.set(handle, feed);
}
/**
 * @typedef {{readonly tag: 'Edits'; readonly edits: readonly Change[]} | {readonly tag: 'Held'}} Outcome
 */
/**
 * @typedef {{ readonly entry: EntryDescriptor; readonly slots: readonly string[] | undefined; apply(frame: Frame, feed: LocalFeed, args: unknown): Outcome }} RuleImpl
 */
const rules = (/**
 * @type {WeakMap<object, RuleImpl>}
 */
(new WeakMap()));
export const MAX_EDITS = 1024;
export const MAX_DRAFTS = 64;
/**
 * @param {unknown} command
 * @returns {EntryDescriptor}
 */
function descriptor(command) {
    const entry = typeof command === 'function' ? ((/**
     * @type {{entry?: EntryDescriptor}}
     */
    (command))).entry : undefined;
    if (!entry || !Object.isFrozen(entry) || !entry.want || entry.kind !== 'transact')
        throw new TypeError('EntryDescriptorRequired');
    return entry;
}
const sameWant = (/**
 * @param {Want} a
 * @param {Want} b
 */
(a, b) => a.args_fp === b.args_fp && a.result_fp === b.result_fp &&
    a.recovery.tag === b.recovery.tag && (a.recovery.tag === 'None' || b.recovery.tag === 'Some' && a.recovery.value.tag === b.recovery.value.tag) &&
    equal(a.identity, b.identity));
/**
 * @template A
 * @template N
 * @param {RuleImpl} impl
 * @returns {Rule<A, N>}
 */
function bind(impl) {
    const rule = Object.freeze({});
    rules.set(rule, impl);
    return (/**
     * @type {Rule<A, N>}
     */
    (rule));
}
/**
 * @template A
 * @template {string} S
 * @template K
 * @template R
 * @param {Command<A>} command
 * @param {S} slot
 * @param {(args: A) => K} keyOf
 * @param {(row: R, args: A) => Decision<R>} change
 * @returns {Rule<A, {readonly slot: S; readonly key: K; readonly row: (row: R) => R}>}
 */
export function replace(command, slot, keyOf, change) {
    const entry = descriptor(command);
    return bind({ entry, slots: [slot], apply(frame, feed, args) {
            const state = frame.get(slot);
            if (!state || state.kind === 'cell')
                throw new TypeError(`WrongSlotKind ${slot}`);
            const bytes = feed.codec.key(slot, keyOf((/**
             * @type {A}
             */
            (args))));
            const key = hex(bytes);
            if (!state.rows.has(key))
                return { tag: 'Held' };
            const decision = change((/**
             * @type {R}
             */
            (state.rows.get(key))), (/**
             * @type {A}
             */
            (args)));
            if (decision.tag === 'Error')
                return { tag: 'Held' };
            if (decision.tag !== 'Ok')
                throw new TypeError('InvalidDecision');
            return { tag: 'Edits', edits: [{ slot, key, row: feed.codec.row(slot, bytes, decision.value) }] };
        } });
}
/**
 * @template {QueryShape} Q
 * @template A
 * @template T
 * @param {Command<A>} command
 * @param {(scope: Scope<Q>, args: A) => Input<T>} select
 * @param {(input: T, args: A) => readonly Edit<Q>[]} transform
 * @returns {Rule<A, {readonly query: (query: Q) => Q}>}
 */
export function rule(command, select, transform) {
    const entry = descriptor(command);
    return bind({ entry, slots: undefined, apply(frame, feed, args) {
            const scope = new ReadScope(frame, feed.codec, feed.args);
            let state;
            try {
                state = inputOf(scope, select((/**
                 * @type {typeof scope.facade<Q>}
                 */
                (scope.facade))(), (/**
                 * @type {A}
                 */
                (args))));
            }
            finally {
                scope.open = false;
            }
            if (scope.demands.length > 0 || !state.known)
                return { tag: 'Held' };
            const edits = transform((/**
             * @type {T}
             */
            (state.value)), (/**
             * @type {A}
             */
            (args)));
            if (!Array.isArray(edits))
                throw new TypeError('InvalidEdits');
            if (edits.length > MAX_EDITS)
                throw new RangeError('EditBound');
            return { tag: 'Edits', edits: edits.map((/**
                 * @param {Edit<Q>} edit
                 */
                (edit) => {
                    const bytes = feed.codec.key(edit.slot, edit.key);
                    if (edit.tag === 'Delete')
                        return { slot: edit.slot, key: hex(bytes), row: undefined };
                    if (edit.tag !== 'Put')
                        throw new TypeError('InvalidEdit');
                    return { slot: edit.slot, key: hex(bytes), row: feed.codec.row(edit.slot, bytes, edit.row) };
                })) };
        } });
}
/**
 * @param {Frame} base
 * @param {readonly Change[]} edits
 * @returns {void}
 */
function validate(base, edits) {
    if (edits.length > MAX_EDITS)
        throw new RangeError('EditBound');
    const seen = (/**
     * @type {Set<string>}
     */
    (new Set()));
    for (const { slot, key } of edits) {
        const state = base.get(slot);
        if (!state || state.kind === 'cell')
            throw new TypeError(`EditSlot ${slot}`);
        const id = slot + '\0' + key;
        if (seen.has(id))
            throw new TypeError('DuplicateEdit');
        seen.add(id);
        if (!contains(state, key))
            throw new TypeError(`EditOutOfScope ${slot}`);
    }
}
/**
 * @typedef {{ readonly frame: Frame; readonly intents: readonly bigint[]; readonly decided: readonly bigint[]; readonly pending: readonly bigint[]; readonly repairing: ReadonlySet<string> | 'all'; readonly faults: ReadonlyMap<string | undefined, unknown> }} Projection
 */
/**
 * @param {Frame} base
 * @param {LocalFeed} feed
 * @param {readonly LocalIntent[]} published
 * @param {readonly RuleImpl[]} bound
 * @param {boolean} repairing
 * @returns {Projection}
 */
function fold(base, feed, published, bound, repairing) {
    let current = base;
    /**
     * @type {bigint[]}
     */
    const intents = [];
    /**
     * @type {bigint[]}
     */
    const decided = [];
    /**
     * @type {bigint[]}
     */
    const pending = [];
    const blocked = (/**
     * @type {Set<string | undefined>}
     */
    (new Set()));
    const repairs = (/**
     * @type {Set<string>}
     */
    (new Set()));
    let repairAll = repairing;
    const faults = (/**
     * @type {Map<string | undefined, unknown>}
     */
    (new Map()));
    const touches = (/**
     * @param {RuleImpl} impl
     * @param {ReadonlySet<string | undefined>} set
     */
    (impl, set) => set.has(undefined) || (impl.slots === undefined ? set.size > 0 : impl.slots.some(s => set.has(s))));
    const mark = (/**
     * @param {RuleImpl | undefined} impl
     * @param {Set<string | undefined>} set
     */
    (impl, set) => {
        if (!impl || impl.slots === undefined)
            set.add(undefined);
        else
            for (const s of impl.slots)
                set.add(s);
    });
    const ordered = [...published].sort((a, b) => a.order < b.order ? -1 : a.order > b.order ? 1 : 0);
    for (const intent of ordered) {
        const impl = bound.find(r => sameWant(r.entry.want, intent.want));
        if (intent.standing === 'withheld') {
            pending.push(intent.id);
            if (impl)
                mark(impl, blocked);
            else
                blocked.add(undefined);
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
        /**
         * @type {Outcome}
         */
        let outcome;
        try {
            outcome = impl.apply(current, feed, intent.args);
            if (outcome.tag === 'Edits')
                validate(current, outcome.edits);
        }
        catch (cause) {
            pending.push(intent.id);
            mark(impl, blocked);
            for (const slot of impl.slots ?? [undefined])
                faults.set(slot, cause);
            if (intent.standing === 'decided') {
                if (impl.slots)
                    impl.slots.forEach(s => repairs.add(s));
                else
                    repairAll = true;
            }
            continue;
        }
        if (outcome.tag === 'Held') {
            pending.push(intent.id);
            if (intent.standing === 'decided') {
                if (impl.slots)
                    impl.slots.forEach(s => repairs.add(s));
                else
                    repairAll = true;
            }
            continue;
        }
        current = applyEdits(current, outcome.edits);
        intents.push(intent.id);
        if (intent.standing === 'decided')
            decided.push(intent.id);
    }
    return { frame: current, intents, decided, pending, repairing: repairAll ? 'all' : repairs, faults };
}
/**
 * @template {QueryShape} Q
 * @template A
 * @template T
 * @typedef {(scope: Scope<Q>, args: A) => Input<T>} Select
 */
/**
 * @template {readonly unknown[]} W
 * @typedef {{readonly [I in keyof W]: readonly [Command<W[I]>, NoInfer<W[I]>]}} Drafts
 */
/**
 * @template {readonly unknown[]} W
 * @typedef {{ readonly with: Drafts<W> }} WhatIf
 */
/**
 * @typedef {{ readonly onError?: (error: unknown) => void }} LocalOptions
 */
/**
 * @template {QueryShape} Q
 * @typedef {{ read<A, T>(select: Select<Q, A, T>, args: NoInfer<A>): Answer<T>; read<A, T, const W extends readonly unknown[]>(select: Select<Q, A, T>, args: NoInfer<A>, options: WhatIf<W>): Answer<T, 'scenario'>; committed<A, T>(select: Select<Q, A, T>, args: NoInfer<A>): Answer<T, 'committed'>; watch<A, T>(select: Select<Q, A, T>, args: NoInfer<A>, onChange: (answer: Answer<T>) => void): () => void; pin(): Promise<Pin>; close(): void }} View
 */
/**
 * @typedef {Extract<LocalPublication, {tag: 'Ready'}>} Ready
 */
/**
 * @typedef {{ readonly publication: Ready; readonly base: Frame; projection?: Projection }} Prepared
 */
/**
 * @typedef {{ readonly select: Select<QueryShape, unknown, unknown>; readonly args: unknown; readonly listener: (answer: Answer<unknown>) => void; live: boolean; seen?: LocalPublication }} Watcher
 */
/**
 * @type {Blocked}
 */
const ended = Object.freeze({ tag: 'Ended' });
const reportLater = (/**
 * @param {unknown} error
 */
(error) => queueMicrotask(() => { throw error; }));
/**
 * @template {QueryShape} Q
 * @param {Viewable<Q>} handle
 * @param {readonly Rule<any, Fits<NoInfer<Q>>>[]} [ruleList]
 * @param {LocalOptions} [arg2]
 * @returns {View<Q>}
 */
export function local(handle, ruleList = [], { onError = reportLater } = {}) {
    if (owned.has(handle))
        throw new TypeError('SubscriptionOwned');
    const feed = feeds.get(handle);
    /**
     * @type {RuleImpl[]}
     */
    let bound;
    try {
        if (!feed)
            throw new TypeError('LocalFeedRequired');
        bound = ruleList.map(r => {
            const impl = rules.get((/**
             * @type {object}
             */
            (r)));
            if (!impl)
                throw new TypeError('ExpectedRule');
            return impl;
        });
        for (let i = 0; i < bound.length; i++) {
            for (let j = 0; j < i; j++)
                if (sameWant(bound[i].entry.want, bound[j].entry.want))
                    throw new TypeError('DuplicateRule');
        }
    }
    catch (error) {
        handle.unsubscribe();
        throw error;
    }
    owned.add(handle);
    const source = (/**
     * @type {LocalFeed}
     */
    (feed));
    let closed = false, closing = false, dispatching = false, again = false;
    /**
     * @type {LocalPublication | undefined}
     */
    let seen;
    /**
     * @type {Prepared | Blocked}
     */
    let prepared = { tag: 'Pending' };
    const watchers = (/**
     * @type {Set<Watcher>}
     */
    (new Set()));
    /**
     * @returns {Prepared | Blocked}
     */
    function prepare() {
        if (closed)
            return ended;
        const publication = source.current();
        if (publication === seen)
            return prepared;
        seen = publication;
        if (publication.tag === 'Ready') {
            try {
                prepared = { publication, base: frame(source.query.slots, publication.image, publication.coverage) };
            }
            catch (error) {
                prepared = { tag: 'Unavailable', reason: error instanceof Error ? error.message : String(error) };
            }
        }
        else
            prepared = publication.tag === 'Unavailable' ? publication : { tag: publication.tag };
        return prepared;
    }
    /**
     * @template T
     * @template {Mode} M
     * @param {Frame} frame
     * @param {Select<Q, unknown, T>} select
     * @param {unknown} args
     * @param {M} mode
     * @param {Pick<Observation<T, M>, 'intents' | 'decided' | 'pending'>} meta
     * @param {Basis} basis
     * @param {Projection} [projection]
     * @returns {Answer<T, M>}
     */
    function evaluate(frame, select, args, mode, meta, basis, projection) {
        const scope = new ReadScope(frame, source.codec, source.args);
        let state;
        try {
            state = inputOf(scope, select((/**
             * @type {typeof scope.facade<Q>}
             */
            (scope.facade))(), args));
        }
        finally {
            scope.open = false;
        }
        if (projection) {
            const { repairing, faults } = projection;
            if (repairing === 'all' || [...scope.touched].some(s => repairing.has(s)))
                return { tag: 'Repairing' };
            for (const [slot, cause] of faults)
                if (slot === undefined || scope.touched.has(slot))
                    return { tag: 'RuleFault', cause };
        }
        if (scope.demands.length > 0 || !state.known) {
            return { tag: 'NeedsData', slot: scope.demands[0]?.slot ?? '', demand: Object.freeze([...scope.demands]) };
        }
        return { tag: 'Ready', observation: Object.freeze({ value: (/**
                 * @type {T}
                 */
                (state.value)), basis, mode, ...meta }) };
    }
    /**
     * @param {Prepared} ready
     * @returns {Projection}
     */
    function project(ready) {
        return ready.projection ??= fold(ready.base, source, ready.publication.intents, bound, ready.publication.repairing);
    }
    /**
     * @template T
     * @param {Select<Q, unknown, T>} select
     * @param {unknown} args
     * @returns {Answer<T>}
     */
    function predicted(select, args) {
        const ready = prepare();
        if (!('publication' in ready))
            return ready;
        const p = project(ready);
        return evaluate(p.frame, select, args, p.intents.length > 0 ? 'predicted' : 'committed', p, ready.publication.basis, p);
    }
    /**
     * @template T
     * @param {Select<Q, unknown, T>} select
     * @param {unknown} args
     * @param {readonly (readonly [unknown, unknown])[]} drafts
     * @returns {Answer<T, 'scenario'>}
     */
    function scenario(select, args, drafts) {
        if (!Array.isArray(drafts))
            throw new TypeError('ExpectedDrafts');
        if (drafts.length > MAX_DRAFTS)
            return { tag: 'Unavailable', reason: 'DraftBound' };
        const impls = drafts.map(([command]) => {
            const entry = descriptor(command);
            return bound.find(r => sameWant(r.entry.want, entry.want));
        });
        const missing = impls.findIndex(impl => !impl);
        if (missing >= 0)
            return { tag: 'Unavailable', reason: `NoRule ${missing}` };
        const ready = prepare();
        if (!('publication' in ready))
            return ready;
        const p = project(ready);
        let current = p.frame;
        for (let i = 0; i < drafts.length; i++) {
            /**
             * @type {Outcome}
             */
            let outcome;
            try {
                outcome = (/**
                 * @type {RuleImpl}
                 */
                (impls[i])).apply(current, source, drafts[i][1]);
                if (outcome.tag === 'Edits')
                    validate(current, outcome.edits);
            }
            catch (cause) {
                return { tag: 'RuleFault', cause };
            }
            if (outcome.tag === 'Held')
                return { tag: 'Unavailable', reason: `DraftHeld ${i}` };
            current = applyEdits(current, outcome.edits);
        }
        return evaluate(current, select, args, 'scenario', p, ready.publication.basis, p);
    }
    /**
     * @template T
     * @param {Select<Q, unknown, T>} select
     * @param {unknown} args
     * @returns {Answer<T, 'committed'>}
     */
    function committed(select, args) {
        const ready = prepare();
        if (!('publication' in ready))
            return ready;
        const pending = Object.freeze(ready.publication.intents.map(i => i.id));
        return evaluate(ready.base, select, args, 'committed', { intents: [], decided: [], pending }, ready.publication.basis);
    }
    /**
     * @param {Watcher} watcher
     */
    function deliver(watcher) {
        if (!watcher.live || closing)
            return;
        prepare();
        if (watcher.seen === seen)
            return;
        watcher.seen = seen;
        try {
            watcher.listener(predicted((/**
             * @type {Select<Q, unknown, unknown>}
             */
            (watcher.select)), watcher.args));
        }
        catch (error) {
            onError(error);
        }
    }
    /**
     * @param {() => void} run
     */
    function guarded(run) {
        if (dispatching) {
            again = true;
            return;
        }
        dispatching = true;
        try {
            run();
            while (again && !closing && !closed) {
                again = false;
                for (const watcher of [...watchers])
                    deliver(watcher);
            }
        }
        finally {
            dispatching = false;
            again = false;
            for (const watcher of [...watchers])
                if (!watcher.live)
                    watchers.delete(watcher);
            if (closing)
                shutdown();
        }
    }
    const stop = source.observe(() => {
        if (!closed)
            guarded(() => { for (const watcher of [...watchers])
                deliver(watcher); });
    });
    function shutdown() {
        if (closed)
            return;
        closed = true;
        for (const watcher of watchers)
            watcher.live = false;
        watchers.clear();
        prepared = ended;
        try {
            stop();
        }
        finally {
            try {
                source.release();
            }
            finally {
                handle.unsubscribe();
            }
        }
    }
    const view = {
        /**
         * @param {Select<Q, unknown, unknown>} select
         * @param {unknown} args
         * @param {WhatIf<readonly unknown[]>} [options]
         */
        read(select, args, options) {
            if (closed)
                return ended;
            return options === undefined ? predicted(select, args) : scenario(select, args, options.with);
        },
        /**
         * @param {Select<Q, unknown, unknown>} select
         * @param {unknown} args
         */
        committed(select, args) {
            return closed ? ended : committed(select, args);
        },
        /**
         * @param {Select<Q, unknown, unknown>} select
         * @param {unknown} args
         * @param {(answer: Answer<unknown>) => void} listener
         */
        watch(select, args, listener) {
            /**
             * @type {Watcher}
             */
            const watcher = { select: (/**
                 * @type {Watcher['select']}
                 */
                (select)), args, listener, live: !closed && !closing };
            if (!watcher.live) {
                listener(ended);
                return () => { };
            }
            watchers.add(watcher);
            if (dispatching)
                deliver(watcher);
            else
                guarded(() => deliver(watcher));
            return () => { watcher.live = false; if (!dispatching)
                watchers.delete(watcher); };
        },
        /**
         * @returns {Promise<Pin>}
         */
        pin() {
            if (closed || !source.pin)
                return Promise.resolve({ tag: 'Unsupported' });
            return source.pin();
        },
        close() {
            if (closed || closing)
                return;
            if (dispatching) {
                closing = true;
                for (const watcher of watchers)
                    watcher.live = false;
                return;
            }
            shutdown();
        },
    };
    return (/**
     * @type {View<Q>}
     */
    (Object.freeze(view)));
}
