import { equal } from './bindings.js';
export { equal } from './bindings.js';
/**
 * @import {Coverage, Frame, Group, GroupEvent, Row as SlotRow, SlotCover as WireCover, Want} from './protocol/frame.js'
 */
/**
 * @import {EventFeed} from './event.js'
 */
/**
 * @import {Cover, SlotCover, Span} from './cover.js'
 */
import { normalizeSpans } from './cover.js';
/**
 * @template T
 * @typedef {{tag: 'Pending' | 'Ended'} | {tag: 'Ready'; value: T}} Access
 */
/**
 * @typedef {{ readonly id: number; unsubscribe(): void }} SubscriptionControl
 */
/**
 * @template T
 * @typedef {T extends Uint8Array ? Readonly<T>
  : T extends ReadonlyMap<infer K, infer V> ? ReadonlyMap<K, V>
  : T extends object ? {readonly [K in keyof T]: Frozen<T[K]>}
  : T} Frozen
 */
/**
 * @template {object} Slots
 * @typedef {{
  [S in keyof Slots]: {readonly slot: S; readonly key: string; readonly old?: Frozen<Slots[S]>; readonly new?: Frozen<Slots[S]>}
}[keyof Slots]} RowChange
 */
/**
 * @template V
 * @template {object} Slots
 * @typedef {{ readonly invalidated?: true; readonly replaced: boolean; readonly value?: {readonly old?: Frozen<V>; readonly new: Frozen<V>}; readonly rows: readonly RowChange<Slots>[] }} Change
 */
/**
 * @template [V=Uint8Array]
 * @template {object} [Slots=Record<number, SlotRow>]
 * @template {Record<keyof Slots, unknown>} [Keys=Record<keyof Slots, Uint8Array>]
 * @typedef {SubscriptionControl & { readonly __subscriptionTypes?: {value: V; slots: Slots; keys: Keys}; value(): Access<Frozen<V>>; rows<S extends keyof Slots>(slot: S): Access<readonly Frozen<Slots[S]>[]>; map<S extends keyof Slots>(slot: S): Access<ReadonlyMap<string, Frozen<Slots[S]>>>; get<S extends keyof Slots>(slot: S, key: Keys[S]): Access<Frozen<Slots[S]> | undefined>; current(): boolean }} Subscription
 */
/**
 * @template V
 * @template {object} Slots
 * @template {Record<keyof Slots, unknown>} [Keys=Record<keyof Slots, Uint8Array>]
 * @typedef {{ value(bytes: Uint8Array): V; slot(position: number): keyof Slots; row(row: SlotRow): Slots[keyof Slots]; key<S extends keyof Slots>(slot: S, value: Keys[S]): Uint8Array; encodeValue?(value: V): Uint8Array; encodeRow?<S extends keyof Slots>(slot: S, key: Uint8Array, row: Slots[S]): {raw: Uint8Array; decoded: Slots[S]}; keyPrefixBytes?: number }} SubscriptionCodec
 */
/**
 * @typedef {{ deadlineMs?: number; signal?: AbortSignal; queue?: string }} CallOptions
 */
/**
 * @typedef {ImageState & { want: Want; args: Uint8Array; wireId?: number; handle: number; active: boolean; codec: SubscriptionCodec<unknown, ImageSlots, ImageSlots>; event?: EventFeed; restorable?: boolean; proof?: Proof; due?: boolean; cover?: ReadonlyMap<number, Cover> }} Sub
 */
/**
 * @typedef {ReadonlyMap<bigint, bigint | null>} Proof
 */
export const key = (/**
 * @param {Uint8Array} b
 */
(b) => Array.from(b, n => n.toString(16).padStart(2, '0')).join(''));
/**
 * @typedef {{raw: Uint8Array; decoded: unknown; row?: SlotRow}} ImageValue
 */
/**
 * @typedef {{ entries: Map<string, ImageValue>; map?: ReadonlyMap<string, unknown>; rows?: readonly unknown[] }} SlotImage
 */
/**
 * @typedef {{ value: ImageValue; slots: Map<PropertyKey, SlotImage> }} Image
 */
/**
 * @typedef {Record<PropertyKey, unknown>} ImageSlots
 */
/**
 * @typedef {Change<unknown, ImageSlots>} ImageChange
 */
/**
 * @typedef {Map<string, ImageValue | undefined>} SlotEdits
 */
/**
 * @typedef {{ value?: ImageValue; slots: Map<PropertyKey, SlotEdits> }} ImageEdits
 */
/**
 * @typedef {{ image?: Image; restored?: boolean }} ImageState
 */
/**
 * @typedef {Extract<Frame, {tag: 'Batch'}>} BatchFrame
 */
/**
 * @typedef {{ sub: number; first: boolean; replaced: boolean; value: Uint8Array | undefined; rows: SlotRow[]; events: GroupEvent[]; covers: Map<number, Cover> }} GroupStep
 */
/**
 * @param {Uint8Array} a
 * @param {Uint8Array} b
 * @returns {number}
 */
function compareKeys(a, b) {
    const n = Math.min(a.length, b.length);
    for (let i = 0; i < n; i++)
        if (a[i] !== b[i])
            return (/**
             * @type {number}
             */
            (a[i])) - (/**
             * @type {number}
             */
            (b[i]));
    return a.length - b.length;
}
const bound = (/**
 * @param {{tag: 'None'} | {tag: 'Some'; value: Uint8Array}} key
 */
(key) => key.tag === 'Some' ? key.value : null);
// One slot's boundary as received, or undefined when it is malformed: spans must be nonempty,
// ascending and disjoint, and a tail a safe integer.
/**
 * @param {Coverage} cover
 * @returns {Cover | undefined}
 */
function wireCover(cover) {
    if (cover.tag === 'Opaque')
        return { tag: 'Opaque' };
    const [wire, tail] = cover.values;
    /**
     * @type {Span[]}
     */
    const spans = wire.map(({ lo, hi }) => [bound(lo), bound(hi)]);
    for (let i = 0; i < spans.length; i++) {
        const [lo, hi] = (/**
         * @type {Span}
         */
        (spans[i]));
        if (lo !== null && hi !== null && compareKeys(lo, hi) >= 0)
            return;
        const next = spans[i + 1];
        if (next && (hi === null || next[0] === null || compareKeys(hi, next[0]) > 0))
            return;
    }
    if (tail.tag === 'Some' && tail.value > BigInt(Number.MAX_SAFE_INTEGER))
        return;
    return { tag: 'Covered', spans: normalizeSpans(spans), tail: tail.tag === 'Some' && tail.value > 0n ? Number(tail.value) : null };
}
// A group's boundaries by slot, or undefined when one is malformed or a slot repeats.
/**
 * @param {Group} group
 * @returns {Map<number, Cover> | undefined}
 */
export function groupCovers(group) {
    /**
     * @type {readonly WireCover[]}
     */
    const wire = group.tag === 'Complete' ? group.values[3] : group.values[4];
    const covers = (/**
     * @type {Map<number, Cover>}
     */
    (new Map()));
    for (const { slot, cover } of wire) {
        const parsed = wireCover(cover);
        if (!parsed || covers.has(slot))
            return;
        covers.set(slot, parsed);
    }
    return covers;
}
// The boundary of every slot the image holds, opaque unless a group covered it, in slot order.
/**
 * @param {Sub} sub
 * @returns {SlotCover[]}
 */
export function imageCovers(sub) {
    const slots = (/**
     * @type {Map<number, Cover>}
     */
    (new Map(sub.cover)));
    for (const slot of sub.image?.slots.values() ?? []) {
        for (const entry of slot.entries.values())
            if (entry.row && !slots.has(entry.row.slot))
                slots.set(entry.row.slot, { tag: 'Opaque' });
    }
    return [...slots].sort((a, b) => a[0] - b[0]).map(([slot, cover]) => ({ slot, cover }));
}
// Groups apply in wire order. A Complete discards the value and rows that earlier groups
// of its sub carried and keeps their events; a later Delta's rows follow the earlier rows.
/**
 * @param {readonly Group[]} groups
 * @returns {Map<number, GroupStep>}
 */
export function foldGroups(groups) {
    const steps = (/**
     * @type {Map<number, GroupStep>}
     */
    (new Map()));
    for (const group of groups) {
        const sub = group.values[0];
        const prior = steps.get(sub);
        const covers = (/**
         * @type {Map<number, Cover>}
         */
        (groupCovers(group)));
        if (group.tag === 'Complete') {
            steps.set(sub, { sub, first: !prior || prior.first, replaced: true, value: group.values[1],
                rows: group.values[2], events: prior?.events ?? [], covers });
            continue;
        }
        const [, value, rows, events] = group.values;
        const bytes = value.tag === 'Some' ? value.value : undefined;
        if (!prior)
            steps.set(sub, { sub, first: false, replaced: false, value: bytes, rows, events, covers });
        else
            steps.set(sub, { ...prior, value: bytes ?? prior.value, rows: [...prior.rows, ...rows],
                events: [...prior.events, ...events], covers: new Map([...prior.covers, ...covers]) });
    }
    return steps;
}
/**
 * @type {SubscriptionCodec<Uint8Array, Record<number, SlotRow>>}
 */
export const rawSubscription = {
    value: bytes => bytes.slice(),
    slot: slot => slot,
    row: row => ({ ...row, key: row.key.slice(), value: row.value.tag === 'Some'
            ? { tag: 'Some', value: row.value.value.slice() } : { tag: 'None' } }),
    key: (_slot, bytes) => bytes,
    encodeValue: bytes => bytes,
    encodeRow: (slot, key, row) => {
        if (row.slot !== slot || !equal(row.key, key) || row.value.tag !== 'Some')
            throw new TypeError('Invalid projection row');
        const raw = row.value.value.slice();
        return { raw, decoded: rawSubscription.row({ slot, key, value: { tag: 'Some', value: raw } }) };
    },
};
/**
 * @param {unknown} value
 * @returns {unknown}
 */
export function freezeDecoded(value) {
    if (value !== null && typeof value === 'object'
        && (Array.isArray(value) || Object.getPrototypeOf(value) === Object.prototype
            || Object.getPrototypeOf(value) === null)) {
        for (const child of Object.values(value))
            freezeDecoded(child);
        Object.freeze(value);
    }
    return value;
}
/**
 * @param {SubscriptionCodec<unknown, ImageSlots, ImageSlots>} codec
 * @param {Image | undefined} image
 * @param {{sub: number; rows: readonly SlotRow[]}} group
 * @param {boolean} replaced
 * @param {Uint8Array | undefined} bytes
 */
export function stageImageValue(codec, image, group, replaced, bytes) {
    const value = bytes !== undefined && (!image || !equal(image.value.raw, bytes))
        ? { raw: bytes, decoded: freezeDecoded(codec.value(bytes)) } : undefined;
    const slots = (/**
     * @type {Map<PropertyKey, SlotEdits>}
     */
    (new Map()));
    const prefix = codec.keyPrefixBytes ?? 0;
    for (const row of group.rows) {
        const slot = codec.slot(row.slot);
        if (row.key.length < prefix)
            throw new TypeError('Truncated row key');
        const hex = key(row.key.subarray(prefix));
        const before = image?.slots.get(slot)?.entries.get(hex);
        const raw = row.value.tag === 'Some' ? row.value.value : undefined;
        const after = raw && before && equal(before.raw, raw) ? before
            : raw ? { raw, decoded: freezeDecoded(codec.row(row)), row } : undefined;
        if (raw === undefined)
            codec.row(row);
        const edits = slotEdits(slots, slot);
        if (before !== after || (replaced && after))
            edits.set(hex, after);
        else
            edits.delete(hex);
    }
    if (replaced && image) {
        for (const [slot, prior] of image.slots) {
            const edits = slotEdits(slots, slot);
            for (const hex of prior.entries.keys()) {
                if (!edits.has(hex))
                    edits.set(hex, undefined);
            }
            for (const [hex, after] of edits) {
                if (prior.entries.get(hex) === after)
                    edits.delete(hex);
            }
        }
    }
    return { id: group.sub, replaced, value, slots };
}
/**
 * @param {Image} image
 * @param {ImageEdits} arg1
 * @param {RowChange<ImageSlots>[]} [rows]
 * @returns {void}
 */
export function applyImage(image, { value, slots }, rows) {
    for (const [slot, edits] of slots) {
        if (edits.size === 0)
            continue;
        const target = image.slots.get(slot) ?? { entries: (/**
             * @type {Map<string, ImageValue>}
             */
            (new Map())) };
        for (const [hex, after] of edits) {
            const before = rows && target.entries.get(hex);
            if (after)
                target.entries.set(hex, after);
            else
                target.entries.delete(hex);
            rows?.push((/**
             * @type {RowChange<ImageSlots>}
             */
            (Object.freeze({ slot, key: hex,
                ...(before && { old: before.decoded }), ...(after && { new: after.decoded }) }))));
        }
        target.map = target.rows = undefined;
        image.slots.set(slot, target);
    }
    if (value)
        image.value = value;
}
export const sameImageValue = (/**
 * @param {ImageValue} [a]
 * @param {ImageValue} [b]
 */
(a, b) => a === b || (a !== undefined && b !== undefined && equal(a.raw, b.raw)));
/**
 * @param {ImageEdits['slots']} slots
 * @param {PropertyKey} slot
 * @returns {SlotEdits}
 */
export function slotEdits(slots, slot) {
    let edits = slots.get(slot);
    if (!edits)
        slots.set(slot, edits = new Map());
    return edits;
}
/**
 * @param {ImageState} state
 * @param {ReturnType<typeof stageImageValue>} edit
 * @returns {ImageChange}
 */
export function commitImage(state, edit) {
    const prior = state.image?.value;
    const value = edit.value && Object.freeze({ ...(prior && { old: prior.decoded }), new: edit.value.decoded });
    /**
     * @type {RowChange<ImageSlots>[]}
     */
    const rows = [];
    state.image ??= { value: (/**
         * @type {{ raw: Uint8Array<ArrayBufferLike>; decoded: unknown; }}
         */
        (edit.value)), slots: new Map() };
    applyImage(state.image, edit, rows);
    return Object.freeze({ replaced: edit.replaced, ...(value && { value }), rows: Object.freeze(rows) });
}
/**
 * @type {readonly never[]}
 */
const emptyRows = Object.freeze([]);
/**
 * @type {ReadonlyMap<string, never>}
 */
const emptyMap = (/**
 * @type {Map<string, never>}
 */
(new Map()));
/**
 * @type {ImageChange}
 */
export const invalidation = Object.freeze({ invalidated: true, replaced: false, rows: emptyRows });
/**
 * @typedef {ImageState & {active: boolean; handle?: number; want?: Want; args?: Uint8Array; proof?: Proof; due?: boolean}} ReaderState
 */
const readers = (/**
 * @type {WeakMap<object, { state: ReaderState; codec: Sub["codec"]; }>}
 */
(new WeakMap()));
/**
 * @param {object} handle
 */
export function subscriptionReader(handle) { return readers.get(handle); }
/**
 * @template V
 * @template {object} Slots
 * @template {Record<keyof Slots, unknown>} Keys
 * @param {ReaderState} sub
 * @param {SubscriptionCodec<unknown, ImageSlots, ImageSlots>} codec
 * @param {() => void} unsubscribe
 * @returns {Subscription<V, Slots, Keys>}
 */
export function subscriptionHandle(sub, codec, unsubscribe) {
    const access = (/**
     * @template T
     * @param {(value: NonNullable<ImageState['image']>) => T} read
     * @returns {Access<T>}
     */
    (read) => {
        if (!sub.active)
            return { tag: 'Ended' };
        if (!sub.image)
            return { tag: 'Pending' };
        return { tag: 'Ready', value: read(sub.image) };
    });
    /**
     * @type {Subscription<V, Slots, Keys>}
     */
    const handle = {
        id: sub.handle ?? 0,
        value: () => access(image => (/**
         * @type {Frozen<V>}
         */
        (image.value.decoded))),
        rows: slot => access(image => {
            const current = image.slots.get(slot);
            if (!current)
                return emptyRows;
            current.rows ??= Object.freeze(Array.from(current.entries.values(), entry => entry.decoded));
            return (/**
             * @type {readonly Frozen<Slots[typeof slot]>[]}
             */
            (current.rows));
        }),
        map: slot => access(image => {
            const current = image.slots.get(slot);
            if (!current)
                return emptyMap;
            current.map ??= new Map(Array.from(current.entries, ([hex, entry]) => [hex, entry.decoded]));
            return (/**
             * @type {ReadonlyMap<string, Frozen<Slots[typeof slot]>>}
             */
            (current.map));
        }),
        get: (slot, typedKey) => access(image => {
            const current = image.slots.get(slot);
            if (!current)
                return undefined;
            const hex = key(codec.key(slot, typedKey));
            return (/**
             * @type {Frozen<Slots[typeof slot]> | undefined}
             */
            (current.entries.get(hex)?.decoded));
        }),
        current: () => sub.active && sub.image !== undefined && !sub.restored,
        unsubscribe,
    };
    readers.set(handle, { state: sub, codec });
    return handle;
}
