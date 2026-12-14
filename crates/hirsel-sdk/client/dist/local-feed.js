/**
 * @import {State} from './client-api.js'
 */
/**
 * @import {Cover} from './cover.js'
 */
import { slotCover } from './cover.js';
/**
 * @import {PinResult} from './kept.js'
 */
/**
 * @import {Sub, SubscriptionControl} from './image.js'
 */
import { subscriptionReader } from './image.js';
/**
 * @import {Coverage, LocalCodec, LocalFeed, LocalIntent, LocalPublication, Pin, QueryDescriptor} from './local.js'
 */
import { attachLocalFeed } from './local.js';
/**
 * @import {Want} from './protocol/frame.js'
 */
/**
 * @import {Publication} from './publication.js'
 */
import { fatePositions } from './publication.js';
/**
 * @import {Folded, PreviewSession} from './signals.js'
 */
import { standing } from './signals.js';
/**
 * @typedef {PreviewSession & { readonly state: State; observeState(listener: () => void): () => void; pin?(handle: object, maxBytes: number | null): Promise<PinResult> }} FeedSession
 */
/**
 * @typedef {{ readonly intentArgs?: (key: string, args: unknown) => unknown; readonly label?: string; readonly onError?: (error: unknown) => void }} FeedOptions
 */
/**
 * @typedef {{ readonly query: QueryDescriptor; readonly args: unknown; readonly codec: LocalCodec; readonly unavailable?: (value: unknown) => string | undefined; readonly pin?: () => Promise<Pin> }} FeedSpec
 */
/**
 * @typedef {{ attach(handle: SubscriptionControl, spec: FeedSpec): LocalFeed; feed(handle: SubscriptionControl): LocalFeed | undefined; readonly open: number; readonly observers: number; handles(): SubscriptionControl[]; close(): void }} LocalFeeds
 */
/**
 * @typedef {Folded & {readonly want: Want; readonly args: unknown}} Known
 */
/**
 * @typedef {{ readonly handle: SubscriptionControl; readonly spec: FeedSpec; readonly feed: LocalFeed; readonly listeners: Set<() => void>; released: boolean; cache?: {readonly epoch: number; readonly publication: LocalPublication} }} Entry
 */
const intentKey = (/**
 * @param {Uint8Array} bytes
 */
(bytes) => bytes.reduce((n, byte) => n << 8n | BigInt(byte), 0n));
const byOrder = (/**
 * @param {Folded} a
 * @param {Folded} b
 */
(a, b) => a.order < b.order ? -1 : a.order > b.order ? 1 : 0);
/**
 * @param {Cover} cover
 * @returns {Coverage}
 */
function coverage(cover) {
    if (cover.tag === 'Opaque')
        return { tag: 'Opaque' };
    return (/**
     * @type {Coverage}
     */
    ({ tag: 'Covered', spans: cover.spans.map(([lo, hi]) => ({
            lo: lo === null ? { tag: 'Unbounded' } : { tag: 'Included', key: lo },
            hi: hi === null ? { tag: 'Unbounded' } : { tag: 'Excluded', key: hi }
        })),
        ...(cover.tail !== null && { tail: cover.tail }) }));
}
// The query's declaration bounds the pin; one that is not Pinnable is refused by the host.
/**
 * @param {FeedSession} session
 * @param {SubscriptionControl} handle
 * @param {QueryDescriptor} query
 * @param {string} label
 * @returns {Promise<Pin>}
 */
async function hostPin(session, handle, query, label) {
    const retention = query.retention;
    const maxBytes = retention?.tag === 'Pinnable'
        ? Number(retention.maxBytes < BigInt(Number.MAX_SAFE_INTEGER) ? retention.maxBytes : BigInt(Number.MAX_SAFE_INTEGER)) : null;
    const result = await (/**
     * @type {(handle: object, maxBytes: number | null) => Promise<PinResult>}
     */
    (session.pin))(handle, maxBytes);
    switch (result.tag) {
        case 'Ready': return { tag: 'Ready', basis: { id: `${label}pin:${result.pin.toString(16)}@${result.basis.version}`, freshness: 'live' },
            bytes: BigInt(result.bytes), unpin: async () => { await result.unpin(); } };
        case 'Incomplete': return { tag: 'Incomplete', missing: [] };
        case 'Capacity': return { tag: 'Capacity', required: BigInt(result.required), available: BigInt(result.available) };
        default: return { tag: result.tag };
    }
}
/** The kernel side of `local()`: one `LocalFeed` per subscription handle, folded from the session's committed
 * image, cover and Round proof and its stored intents and Fates with the `signals.ts` standing rule. */
/**
 * @param {FeedSession} session
 * @param {FeedOptions} [arg1]
 * @returns {LocalFeeds}
 */
export function localFeeds(session, { intentArgs, label = '', onError } = {}) {
    const entries = (/**
     * @type {Map<SubscriptionControl, Entry>}
     */
    (new Map()));
    // Every stored intent seen, kept past its listing until its Fate: a success stays until no image owes it.
    const known = (/**
     * @type {Map<bigint, Known>}
     */
    (new Map()));
    const undecodable = (/**
     * @type {Set<bigint>}
     */
    (new Set()));
    let epoch = 0, closed = false;
    function learn() {
        for (const p of session.pending('arguments')) {
            if (p.queue.length === 0 || p.phase.tag === 'Retained')
                continue;
            const id = intentKey(p.intent), { phase } = p;
            const sent = phase.tag === 'Sent' || phase.tag === 'Preparing';
            const at = phase.tag === 'Persisted' || phase.tag === 'Sent' ? phase.value : undefined;
            const k = known.get(id);
            if (k) {
                if (at !== undefined)
                    k.position = at;
                k.sent ||= sent;
                continue;
            }
            if (undecodable.has(id))
                continue;
            let decoded;
            try {
                decoded = session.decodeIntent(p);
            }
            catch (error) {
                onError?.(error);
            }
            if (!decoded) {
                undecodable.add(id);
                continue;
            }
            const args = intentArgs ? intentArgs(decoded.key, decoded.args) : decoded.args;
            known.set(id, { id, order: p.order, queue: intentKey(p.queue), want: p.entry, args, sent, decided: false,
                ...(at !== undefined && { position: at }) });
        }
    }
    function changed() {
        epoch++;
        for (const entry of [...entries.values()])
            for (const listener of [...entry.listeners])
                listener();
    }
    /**
     * @param {Publication} unit
     */
    function published(unit) {
        learn();
        if (unit.tag !== 'Room' && unit.tag !== 'Latest' && unit.fates.length > 0) {
            // A failed intent is still listed, as `Retained`; a succeeded one is not.
            const retained = new Set(session.pending('arguments').filter(p => p.phase.tag === 'Retained').map(p => intentKey(p.intent)));
            for (const fate of unit.fates) {
                const k = known.get(fate.intent);
                undecodable.delete(fate.intent);
                if (!k)
                    continue;
                if (fate.outcome.tag === 'Returned' && !retained.has(fate.intent)) {
                    k.decided = k.sent = true;
                    const at = fatePositions.get(fate);
                    if (at !== undefined)
                        k.position = at;
                }
                else
                    known.delete(fate.intent);
            }
        }
        if ((unit.tag === 'Gap' && unit.scopeChanged) || (unit.tag === 'Ended' && unit.handle === undefined)) {
            known.clear();
            undecodable.clear();
        }
        changed();
    }
    // The session is observed only while a feed is attached, so a client without feeds pays nothing per exchange.
    /**
     * @type {(() => void)[]}
     */
    let stops = [];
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
        for (const stop of stops.splice(0))
            stop();
        known.clear();
        undecodable.clear();
    }
    // The session's stored intents over one image, in submission order.
    /**
     * @param {Sub} state
     * @param {boolean} current
     * @returns {LocalIntent[]}
     */
    function intents(state, current) {
        /**
         * @type {LocalIntent[]}
         */
        const out = [];
        let blocked = false;
        for (const k of [...known.values()].sort(byOrder)) {
            const s = standing(k, current ? state.proof : undefined, current && !state.due, blocked);
            if (s === 'withheld')
                blocked = true;
            if (s === undefined) {
                if (k.decided)
                    known.delete(k.id);
                continue;
            }
            out.push({ id: k.id, order: k.order, want: k.want, args: k.args, standing: s });
        }
        return out;
    }
    /**
     * @param {Entry} entry
     * @returns {LocalPublication}
     */
    function publish(entry) {
        const reader = subscriptionReader((/**
         * @type {never}
         */
        (entry.handle)));
        const state = (/**
         * @type {Sub | undefined}
         */
        (reader?.state));
        if (!state?.active)
            return { tag: 'Ended' };
        const live = session.state === 'Ready';
        if (!state.image)
            return live ? { tag: 'Pending' } : { tag: 'Unavailable', reason: 'Offline' };
        const reason = entry.spec.unavailable?.(state.image.value.decoded);
        if (reason !== undefined)
            return { tag: 'Unavailable', reason };
        const slots = entry.spec.query.slots.map(s => s.name);
        const image = (/**
         * @type {Map<string, ReadonlyMap<string, unknown>>}
         */
        (new Map()));
        for (const name of slots) {
            const slot = state.image.slots.get(name);
            image.set(name, new Map([...(slot?.entries ?? [])].map(([key, v]) => [key, v.decoded])));
        }
        // The image's rows are keyed by the codec's keys, so its cover is read in the same key space.
        const prefix = (/**
         * @type {{ state: import("./image.js").ImageState & { active: boolean; handle?: number; want?: Want; args?: Uint8Array; proof?: import("./image.js").Proof; due?: boolean; }; codec: Sub["codec"]; }}
         */
        (reader)).codec.keyPrefixBytes ?? 0;
        /**
         * @type {Record<string, Coverage>}
         */
        const covered = {};
        for (const [slot, cover] of state.cover ?? []) {
            const name = slots[slot];
            if (name !== undefined)
                covered[name] = coverage(slotCover(cover, prefix));
        }
        const current = !state.restored;
        return { tag: 'Ready', basis: { id: `${label}h${entry.handle.id}#${epoch}`, freshness: current && live ? 'live' : 'saved' },
            repairing: false, image, coverage: covered, intents: intents(state, current) };
    }
    /**
     * @param {Entry} entry
     * @returns {LocalPublication}
     */
    function current(entry) {
        if (entry.released || closed)
            return { tag: 'Ended' };
        if (entry.cache?.epoch === epoch)
            return entry.cache.publication;
        const publication = publish(entry);
        entry.cache = { epoch, publication };
        return publication;
    }
    return {
        attach(handle, spec) {
            if (closed)
                throw new TypeError('LocalFeedsClosed');
            const attached = entries.get(handle);
            if (attached)
                return attached.feed;
            if (entries.size === 0)
                watch();
            const listeners = (/**
             * @type {Set<() => void>}
             */
            (new Set()));
            const pin = spec.pin ?? (session.pin && (() => hostPin(session, handle, spec.query, label)));
            /**
             * @type {Entry}
             */
            const entry = { handle, spec, listeners, released: false, feed: {
                    query: spec.query, args: spec.args, codec: spec.codec,
                    current: () => current(entry),
                    observe: listener => {
                        const once = () => listener();
                        listeners.add(once);
                        return () => { listeners.delete(once); };
                    },
                    release: () => {
                        if (entry.released)
                            return;
                        entry.released = true;
                        listeners.clear();
                        entries.delete(handle);
                        if (entries.size === 0 && !closed)
                            unwatch();
                        handle.unsubscribe();
                    },
                    ...(pin && { pin }),
                } };
            entries.set(handle, entry);
            attachLocalFeed(handle, entry.feed);
            return entry.feed;
        },
        feed: handle => entries.get(handle)?.feed,
        get open() { return entries.size; },
        get observers() { let n = 0; for (const e of entries.values())
            n += e.listeners.size; return n; },
        handles: () => [...entries.keys()],
        close() {
            if (closed)
                return;
            closed = true;
            for (const entry of entries.values()) {
                entry.released = true;
                entry.listeners.clear();
            }
            entries.clear();
            unwatch();
        },
    };
}
