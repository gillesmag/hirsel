import { key as hex } from './image.js';
/**
 * @template K
 * @typedef {{readonly tag: 'Unbounded'} | {readonly tag: 'Included' | 'Excluded'; readonly key: K}} Bound
 */
/**
 * @typedef {{readonly lo: Bound<Uint8Array>; readonly hi: Bound<Uint8Array>}} Span
 */
/**
 * @typedef {{readonly tag: 'Opaque'} | {readonly tag: 'Covered'; readonly spans: readonly Span[]; readonly tail?: number}} Coverage
 */
/**
 * @typedef {'table' | 'seqtable' | 'log' | 'groups' | 'cell'} SlotKind
 */
/**
 * @typedef {| {readonly slot: string; readonly lo: Bound<Uint8Array>; readonly hi: Bound<Uint8Array>}
  | {readonly slot: string; readonly tail: number}} Demand
 */
/**
 * @typedef {{ readonly row: unknown; readonly key: unknown; readonly kind: SlotKind; readonly disclosed: boolean }} SlotShape
 */
/**
 * @typedef {{ readonly args: unknown; readonly slots: {readonly [name: string]: SlotShape} }} QueryShape
 */
/**
 * @template {QueryShape} Q
 * @typedef {keyof Q['slots'] & string} SlotName
 */
/**
 * @template {QueryShape} Q
 * @template {SlotName<Q>} S
 * @typedef {Q['slots'][S]['row']} RowOf
 */
/**
 * @template {QueryShape} Q
 * @template {SlotName<Q>} S
 * @typedef {Q['slots'][S]['key']} KeyOf
 */
/**
 * @template {QueryShape} Q
 * @template P
 * @typedef {{[S in SlotName<Q>]: Q['slots'][S] extends P ? S : never}[SlotName<Q>]} Where
 */
/**
 * @template {QueryShape} Q
 * @typedef {Where<Q, {kind: 'table' | 'seqtable' | 'log' | 'groups'; disclosed: true}>} PointSlot
 */
/**
 * @template {QueryShape} Q
 * @typedef {PointSlot<Q>} RangeSlot
 */
/**
 * @template {QueryShape} Q
 * @typedef {Where<Q, {kind: 'cell'; disclosed: true}>} CellSlot
 */
/**
 * @template {QueryShape} Q
 * @typedef {Where<Q, {kind: 'log'; disclosed: true}>} LogSlot
 */
/**
 * @template {QueryShape} Q
 * @typedef {Where<Q, {kind: 'table' | 'seqtable' | 'log' | 'groups'}>} KeyedSlot
 */
/**
 * @type {unique symbol}
 */
const inputBrand = Symbol();
/**
 * @template T
 * @typedef {{ readonly [inputBrand]: T; map<U>(fn: (input: T) => U): Input<U> }} Input
 */
/**
 * @template R
 * @typedef {{readonly tag: 'Row'; readonly row: R} | {readonly tag: 'End'} | {readonly tag: 'NeedsData'}} Step
 */
/**
 * @template R
 * @typedef {{ next(): Step<R> }} Cursor
 */
/**
 * @template {QueryShape} Q
 * @typedef {{ readonly args: Q['args']; rows<S extends SlotName<Q>>(slot: S): Input<readonly RowOf<Q, S>[]>; point<S extends PointSlot<Q>>(slot: S, key: KeyOf<Q, S>): Input<RowOf<Q, S> | undefined>; range<S extends RangeSlot<Q>>(slot: S, lo: Bound<KeyOf<Q, S>>, hi: Bound<KeyOf<Q, S>>): Input<readonly RowOf<Q, S>[]>; cursor<S extends RangeSlot<Q>>(slot: S, lo: Bound<KeyOf<Q, S>>, hi: Bound<KeyOf<Q, S>>): Cursor<RowOf<Q, S>>; cell<S extends CellSlot<Q>>(slot: S): Input<RowOf<Q, S> | undefined>; tail<S extends LogSlot<Q>>(slot: S, n: number): Input<readonly RowOf<Q, S>[]> }} Scope
 */
/**
 * @typedef {{ readonly name: string; readonly kind: SlotKind; readonly disclosed: boolean }} SlotDescriptor
 */
/**
 * @typedef {{ key(slot: string, key: unknown): Uint8Array; row(slot: string, key: Uint8Array, row: unknown): unknown }} LocalCodec
 */
/**
 * @typedef {string | null} Cut
 */
/**
 * @typedef {{ readonly lo: string; readonly hi: Cut; readonly after: Bound<Uint8Array> }} Interval
 */
/**
 * @typedef {{ readonly name: string; readonly kind: SlotKind; readonly disclosed: boolean; readonly rows: ReadonlyMap<string, unknown>; readonly cover?: readonly Interval[]; readonly tail: number; sorted?: readonly string[]; list?: readonly unknown[] }} SlotState
 */
/**
 * @typedef {ReadonlyMap<string, SlotState>} Frame
 */
const below = (/**
 * @param {Cut} a
 * @param {Cut} b
 */
(a, b) => b === null ? a !== null : a !== null && a < b);
const lowCut = (/**
 * @param {Bound<Uint8Array>} b
 * @returns {string}
 */
(b) => b.tag === 'Unbounded' ? '' : b.tag === 'Included' ? hex(b.key) : hex(b.key) + '00');
const highCut = (/**
 * @param {Bound<Uint8Array>} b
 * @returns {Cut}
 */
(b) => b.tag === 'Unbounded' ? null : b.tag === 'Included' ? hex(b.key) + '00' : hex(b.key));
const bytesOf = (/**
 * @param {string} key
 */
(key) => Uint8Array.from(key.match(/../g) ?? [], pair => parseInt(pair, 16)));
const excluded = (/**
 * @param {string} key
 * @returns {Bound<Uint8Array>}
 */
(key) => ({ tag: 'Excluded', key: bytesOf(key) }));
const afterBound = (/**
 * @param {Bound<Uint8Array>} b
 * @returns {Bound<Uint8Array>}
 */
(b) => b.tag === 'Unbounded' ? b : { tag: b.tag === 'Included' ? 'Excluded' : 'Included', key: b.key });
/**
 * @param {readonly Span[]} spans
 * @returns {readonly Interval[]}
 */
export function normalize(spans) {
    const open = spans.map(s => ({ lo: lowCut(s.lo), hi: highCut(s.hi), after: afterBound(s.hi) })).filter(s => below(s.lo, s.hi))
        .sort((a, b) => a.lo < b.lo ? -1 : a.lo > b.lo ? 1 : 0);
    /**
     * @type {{lo: string; hi: Cut; after: Bound<Uint8Array>}[]}
     */
    const merged = [];
    for (const span of open) {
        const last = merged[merged.length - 1];
        if (last && !below(last.hi, span.lo)) {
            if (below(last.hi, span.hi)) {
                last.hi = span.hi;
                last.after = span.after;
            }
        }
        else
            merged.push({ ...span });
    }
    return Object.freeze(merged.map(s => Object.freeze(s)));
}
/**
 * @param {SlotState} slot
 * @param {string} lo
 * @param {Cut} hi
 * @returns {boolean}
 */
function covered(slot, lo, hi) {
    if (!below(lo, hi))
        return true;
    return slot.cover?.some(s => s.lo <= lo && !below(s.hi, hi)) ?? false;
}
/**
 * @param {SlotState} slot
 * @param {string} key
 * @returns {boolean}
 */
export function contains(slot, key) {
    return slot.rows.has(key) || covered(slot, key, key + '00');
}
/**
 * @param {SlotState} slot
 * @returns {readonly string[]}
 */
function sortedKeys(slot) {
    return slot.sorted ??= Object.freeze([...slot.rows.keys()].sort());
}
/**
 * @param {readonly string[]} keys
 * @param {string} cut
 * @returns {number}
 */
function lowerBound(keys, cut) {
    let lo = 0, hi = keys.length;
    while (lo < hi) {
        const mid = (lo + hi) >>> 1;
        if (keys[mid] < cut)
            lo = mid + 1;
        else
            hi = mid;
    }
    return lo;
}
/**
 * @param {readonly SlotDescriptor[]} slots
 * @param {ReadonlyMap<string, ReadonlyMap<string, unknown>>} image
 * @param {Readonly<Record<string, Coverage>>} coverage
 * @returns {Frame}
 */
export function frame(slots, image, coverage) {
    const out = (/**
     * @type {Map<string, SlotState>}
     */
    (new Map()));
    for (const { name, kind, disclosed } of slots) {
        const cover = coverage[name] ?? { tag: 'Opaque' };
        if (cover.tag === 'Covered' && !disclosed)
            throw new TypeError(`CoverageOnOpaqueSlot ${name}`);
        const tail = cover.tag === 'Covered' ? cover.tail ?? 0 : 0;
        if (tail !== 0 && (kind !== 'log' || !Number.isSafeInteger(tail) || tail < 0))
            throw new TypeError(`InvalidTail ${name}`);
        out.set(name, { name, kind, disclosed, rows: image.get(name) ?? new Map(), tail,
            ...(cover.tag === 'Covered' && { cover: kind === 'cell' && cover.spans.length > 0
                    ? normalize([{ lo: { tag: 'Unbounded' }, hi: { tag: 'Unbounded' } }]) : normalize(cover.spans) }) });
    }
    for (const name of image.keys())
        if (!out.has(name))
            throw new TypeError(`UnknownSlot ${name}`);
    for (const name of Object.keys(coverage))
        if (!out.has(name))
            throw new TypeError(`UnknownSlot ${name}`);
    return out;
}
/**
 * @typedef {{ readonly slot: string; readonly key: string; readonly row: unknown }} Edit
 */
/**
 * @param {Frame} base
 * @param {readonly Edit[]} edits
 * @returns {Frame}
 */
export function applyEdits(base, edits) {
    if (edits.length === 0)
        return base;
    const out = new Map(base);
    const rows = (/**
     * @type {Map<string, Map<string, unknown>>}
     */
    (new Map()));
    for (const { slot, key, row } of edits) {
        let target = rows.get(slot);
        if (!target)
            rows.set(slot, target = new Map((/**
             * @type {SlotState}
             */
            (base.get(slot))).rows));
        if (row === undefined)
            target.delete(key);
        else
            target.set(key, row);
    }
    for (const [slot, target] of rows) {
        const { sorted: _sorted, list: _list, ...prior } = (/**
         * @type {SlotState}
         */
        (base.get(slot)));
        out.set(slot, { ...prior, rows: target });
    }
    return out;
}
const inputs = (/**
 * @type {WeakMap<object, { readonly scope: ReadScope; readonly known: boolean; readonly value: unknown; }>}
 */
(new WeakMap()));
/**
 * @template T
 * @param {ReadScope} scope
 * @param {boolean} known
 * @param {T} [value]
 * @returns {Input<T>}
 */
function input(scope, known, value) {
    const made = (/**
     * @type {Input<T>}
     */
    ((/**
     * @type {unknown}
     */
    (Object.freeze({
        /**
         * @template U
         * @param {(value: T) => U} fn
         * @returns {Input<U>}
         */
        map(fn) {
            scope.check();
            return known ? input(scope, true, fn((/**
             * @type {T}
             */
            (value)))) : (/**
             * @type {typeof input<U>}
             */
            (input))(scope, false);
        },
    })))));
    inputs.set(made, { scope, known, value });
    return made;
}
/**
 * @param {ReadScope} scope
 * @param {unknown} value
 * @returns {{known: boolean; value: unknown}}
 */
export function inputOf(scope, value) {
    const state = typeof value === 'object' && value !== null ? inputs.get(value) : undefined;
    if (!state)
        throw new TypeError('ExpectedInput');
    if (state.scope !== scope)
        throw new TypeError('ForeignInput');
    return state;
}
/**
 * @template {readonly unknown[]} T
 * @typedef {{readonly [I in keyof T]: Input<T[I]>}} Inputs
 */
/**
 * @template {readonly unknown[]} T
 * @param {Inputs<T>} parts
 * @returns {Input<T>}
 */
export function all(...parts) {
    if (parts.length === 0)
        throw new TypeError('EmptyProduct');
    const scope = inputs.get(parts[0])?.scope;
    if (!scope)
        throw new TypeError('ExpectedInput');
    scope.check();
    const states = parts.map(part => inputOf(scope, part));
    return states.every(s => s.known) ? input(scope, true, (/**
     * @type {T}
     */
    ((/**
     * @type {unknown}
     */
    (Object.freeze(states.map(s => s.value)))))))
        : (/**
         * @type {typeof input<T>}
         */
        (input))(scope, false);
}
export const both = (/**
 * @template A
 * @template B
 * @param {Input<A>} a
 * @param {Input<B>} b
 * @returns {Input<readonly [A, B]>}
 */
(a, b) => all(a, b));
export class ReadScope {
    frame;
    codec;
    args;
    open = true;
    /**
     * @type {Demand[]}
     */
    demands = [];
    touched = (/**
     * @type {Set<string>}
     */
    (new Set()));
    /**
     * @param {Frame} frame
     * @param {LocalCodec} codec
     * @param {unknown} args
     */
    constructor(frame, codec, args) {
        this.frame = frame;
        this.codec = codec;
        this.args = args;
    }
    check() { if (!this.open)
        throw new TypeError('EscapedInput'); }
    /**
     * @param {string} name
     * @param {'rows' | 'point' | 'range' | 'cell' | 'tail'} use
     * @returns {SlotState}
     */
    slot(name, use) {
        this.check();
        const slot = this.frame.get(name);
        if (!slot)
            throw new TypeError(`UnknownSlot ${name}`);
        if (use !== 'rows' && !slot.disclosed)
            throw new TypeError(`SlotNotDisclosed ${name}`);
        const fits = use === 'rows' || (use === 'cell' ? slot.kind === 'cell' : use === 'tail' ? slot.kind === 'log' : slot.kind !== 'cell');
        if (!fits)
            throw new TypeError(`WrongSlotKind ${name}`);
        this.touched.add(name);
        return slot;
    }
    /**
     * @template T
     * @param {Demand} demand
     * @returns {Input<T>}
     */
    miss(demand) {
        this.demands.push(Object.freeze(demand));
        return (/**
         * @type {typeof input<T>}
         */
        (input))(this, false);
    }
    /**
     * @param {string} name
     * @returns {Input<readonly unknown[]>}
     */
    rows(name) {
        const slot = this.slot(name, 'rows');
        slot.list ??= Object.freeze(sortedKeys(slot).map(k => slot.rows.get(k)));
        return input(this, true, slot.list);
    }
    /**
     * @param {string} name
     * @param {unknown} key
     * @returns {Input<unknown>}
     */
    point(name, key) {
        const slot = this.slot(name, 'point');
        const k = hex(this.codec.key(name, key));
        if (slot.rows.has(k))
            return input(this, true, slot.rows.get(k));
        if (covered(slot, k, k + '00'))
            return input(this, true, undefined);
        return this.miss({ slot: name, lo: { tag: 'Included', key: bytesOf(k) }, hi: { tag: 'Included', key: bytesOf(k) } });
    }
    /**
     * @param {string} name
     * @returns {Input<unknown>}
     */
    cell(name) {
        const slot = this.slot(name, 'cell');
        const first = sortedKeys(slot)[0];
        if (first !== undefined)
            return input(this, true, slot.rows.get(first));
        if (covered(slot, '', null))
            return input(this, true, undefined);
        return this.miss({ slot: name, lo: { tag: 'Unbounded' }, hi: { tag: 'Unbounded' } });
    }
    /**
     * @param {string} name
     * @param {Bound<unknown>} bound
     * @returns {Bound<Uint8Array>}
     */
    encodeBound(name, bound) {
        return bound.tag === 'Unbounded' ? bound : { tag: bound.tag, key: this.codec.key(name, bound.key) };
    }
    /**
     * @param {string} name
     * @param {Bound<unknown>} lo
     * @param {Bound<unknown>} hi
     * @returns {Cursor<unknown>}
     */
    cursor(name, lo, hi) {
        const slot = this.slot(name, 'range');
        const until = this.encodeBound(name, hi);
        const end = highCut(until);
        const keys = sortedKeys(slot);
        let from = this.encodeBound(name, lo);
        let at = lowCut(from);
        let index = lowerBound(keys, at);
        /**
         * @type {Step<unknown> | undefined}
         */
        let last;
        if (!below(at, end))
            last = { tag: 'End' };
        return {
            next: () => {
                this.check();
                if (last)
                    return last;
                const k = index < keys.length && below(keys[index], end) ? keys[index] : undefined;
                const gap = k ?? end;
                if (!covered(slot, at, gap)) {
                    const known = slot.cover?.find(s => s.lo <= at && below(at, s.hi));
                    this.demands.push(Object.freeze({ slot: name, lo: known ? known.after : from,
                        hi: k === undefined ? until : excluded(k) }));
                    return last = { tag: 'NeedsData' };
                }
                if (k === undefined)
                    return last = { tag: 'End' };
                index++;
                at = k + '00';
                from = excluded(k);
                return { tag: 'Row', row: slot.rows.get(k) };
            },
        };
    }
    /**
     * @param {string} name
     * @param {Bound<unknown>} lo
     * @param {Bound<unknown>} hi
     * @returns {Input<readonly unknown[]>}
     */
    range(name, lo, hi) {
        const cursor = this.cursor(name, lo, hi);
        /**
         * @type {unknown[]}
         */
        const out = [];
        for (;;) {
            const step = cursor.next();
            if (step.tag === 'Row')
                out.push(step.row);
            else if (step.tag === 'End')
                return input(this, true, Object.freeze(out));
            else
                return input(this, false);
        }
    }
    /**
     * @param {string} name
     * @param {number} n
     * @returns {Input<readonly unknown[]>}
     */
    tail(name, n) {
        const slot = this.slot(name, 'tail');
        if (!Number.isSafeInteger(n) || n < 0)
            throw new RangeError('TailCount');
        const keys = sortedKeys(slot);
        const take = () => input(this, true, Object.freeze(keys.slice(Math.max(0, keys.length - n)).map(k => slot.rows.get(k))));
        if (n === 0 || slot.tail >= n)
            return take();
        const top = slot.cover?.find(s => s.hi === null);
        if (top && (top.lo === '' || keys.length - lowerBound(keys, top.lo) >= n))
            return take();
        return this.miss({ slot: name, tail: n });
    }
    /**
     * @template {QueryShape} Q
     * @returns {Scope<Q>}
     */
    facade() {
        return (/**
         * @type {Scope<Q>}
         */
        ((/**
         * @type {unknown}
         */
        (Object.freeze({
            args: this.args,
            rows: (/**
             * @param {string} slot
             */
            (slot) => this.rows(slot)),
            point: (/**
             * @param {string} slot
             * @param {unknown} key
             */
            (slot, key) => this.point(slot, key)),
            range: (/**
             * @param {string} slot
             * @param {Bound<unknown>} lo
             * @param {Bound<unknown>} hi
             */
            (slot, lo, hi) => this.range(slot, lo, hi)),
            cursor: (/**
             * @param {string} slot
             * @param {Bound<unknown>} lo
             * @param {Bound<unknown>} hi
             */
            (slot, lo, hi) => this.cursor(slot, lo, hi)),
            cell: (/**
             * @param {string} slot
             */
            (slot) => this.cell(slot)),
            tail: (/**
             * @param {string} slot
             * @param {number} n
             */
            (slot, n) => this.tail(slot, n)),
        })))));
    }
}
