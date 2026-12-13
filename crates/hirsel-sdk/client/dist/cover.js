/**
 * @import {Snapshot} from './persistence.js'
 */
import { encodeState, parseRecoveryValue } from './persistence.js';
/**
 * @typedef {readonly [lo: Uint8Array | null, hi: Uint8Array | null]} Span
 */
/**
 * @typedef {{readonly tag: 'Opaque'} | {readonly tag: 'Covered'; readonly spans: readonly Span[]; readonly tail: number | null}} Cover
 */
/**
 * @typedef {{ readonly slot: number; readonly cover: Cover }} SlotCover
 */
/**
 * @typedef {{ readonly snapshot: Snapshot; readonly cover: readonly SlotCover[] }} Content
 */
/**
 * @typedef {{readonly tag: 'Known'; readonly row: Uint8Array | null} | {readonly tag: 'NeedsData'}} Answer
 */
/**
 * @param {Uint8Array} a
 * @param {Uint8Array} b
 * @returns {number}
 */
function compare(a, b) {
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
const loBefore = (/**
 * @param {Uint8Array | null} a
 * @param {Uint8Array | null} b
 */
(a, b) => a === null ? b !== null : b !== null && compare(a, b) < 0);
// Whether `lo` starts at or before the end `hi`, so the two spans touch or overlap.
const reaches = (/**
 * @param {Uint8Array | null} lo
 * @param {Uint8Array | null} hi
 */
(lo, hi) => hi === null || lo === null || compare(lo, hi) <= 0);
const empty = (/**
 * @param {Span} arg0
 */
([lo, hi]) => lo !== null && hi !== null && compare(lo, hi) >= 0);
// Disjoint, sorted, non-touching nonempty spans: one byte form for one certified key set.
/**
 * @param {readonly Span[]} spans
 * @returns {Span[]}
 */
export function normalizeSpans(spans) {
    const sorted = spans.filter(span => !empty(span)).sort((a, b) => loBefore(a[0], b[0]) ? -1 : loBefore(b[0], a[0]) ? 1 : 0);
    /**
     * @type {[Uint8Array | null, Uint8Array | null][]}
     */
    const out = [];
    for (const [lo, hi] of sorted) {
        const last = out.at(-1);
        if (last && reaches(lo, last[1])) {
            if (last[1] !== null && (hi === null || compare(hi, last[1]) > 0))
                last[1] = hi;
        }
        else
            out.push([lo, hi]);
    }
    return out;
}
const validKey = (/**
 * @param {unknown} k
 */
(k) => k === null || k instanceof Uint8Array);
/**
 * @param {Cover} cover
 * @returns {Cover | null}
 */
function normalizeCover(cover) {
    if (cover?.tag === 'Opaque')
        return { tag: 'Opaque' };
    if (cover?.tag !== 'Covered' || !Array.isArray(cover.spans))
        return null;
    if (cover.tail !== null && (!Number.isSafeInteger(cover.tail) || cover.tail < 0))
        return null;
    if (!cover.spans.every(s => Array.isArray(s) && s.length === 2 && validKey(s[0]) && validKey(s[1])))
        return null;
    return { tag: 'Covered', spans: normalizeSpans(cover.spans), tail: cover.tail || null };
}
// The canonical content of a pin, or null when a row's slot has no cover or a cover is malformed.
/**
 * @param {Snapshot} snapshot
 * @param {readonly SlotCover[]} cover
 * @returns {Content | null}
 */
export function normalizeContent(snapshot, cover) {
    const slots = (/**
     * @type {Map<number, Cover>}
     */
    (new Map()));
    for (const entry of cover) {
        const normal = normalizeCover(entry?.cover);
        if (!Number.isSafeInteger(entry?.slot) || entry.slot < 0 || slots.has(entry.slot) || !normal)
            return null;
        slots.set(entry.slot, normal);
    }
    if (!snapshot.rows.every(row => slots.has(row.slot)))
        return null;
    return { snapshot, cover: [...slots].sort((a, b) => a[0] - b[0]).map(([slot, c]) => ({ slot, cover: c })) };
}
const magic = new TextEncoder().encode('HKC1');
/**
 * @param {Content} arg0
 * @returns {Uint8Array}
 */
export function encodeContent({ snapshot: { value, rows }, cover }) {
    const body = new TextEncoder().encode(encodeState({ value, rows: rows.map(({ slot, key, value }) => ({ slot, key, value })), cover }));
    const out = new Uint8Array(magic.length + body.length);
    out.set(magic);
    out.set(body, magic.length);
    return out;
}
// Content that is not exactly the canonical encoding of what it holds is corrupt.
/**
 * @param {Uint8Array} bytes
 * @returns {Content | null}
 */
export function decodeContent(bytes) {
    if (bytes.length < magic.length || magic.some((b, i) => bytes[i] !== b))
        return null;
    try {
        const raw = (/**
         * @type {{value: Uint8Array; rows: Snapshot['rows']; cover: SlotCover[]}}
         */
        (parseRecoveryValue(new TextDecoder().decode(bytes.subarray(magic.length)))));
        if (!(raw?.value instanceof Uint8Array) || !Array.isArray(raw.rows) || !Array.isArray(raw.cover))
            return null;
        if (!raw.rows.every(r => Number.isSafeInteger(r?.slot) && r.key instanceof Uint8Array && r.value instanceof Uint8Array))
            return null;
        const content = normalizeContent({ value: raw.value, rows: raw.rows }, raw.cover);
        if (!content)
            return null;
        const again = encodeContent(content);
        return again.length === bytes.length && again.every((b, i) => b === bytes[i]) ? content : null;
    }
    catch {
        return null;
    }
}
// A point read of a reopened image. A row present is known. A missing row is a known absence only
// inside a covered span; outside every span, and in an opaque slot, the image cannot answer.
/**
 * @param {Content} arg0
 * @param {number} slot
 * @param {Uint8Array} key
 * @returns {Answer}
 */
export function lookup({ snapshot, cover }, slot, key) {
    const row = snapshot.rows.find(r => r.slot === slot && compare(r.key, key) === 0);
    if (row)
        return { tag: 'Known', row: row.value };
    const c = cover.find(entry => entry.slot === slot)?.cover;
    if (c?.tag !== 'Covered')
        return { tag: 'NeedsData' };
    const inside = c.spans.some(([lo, hi]) => (lo === null || compare(lo, key) <= 0) && (hi === null || compare(key, hi) < 0));
    return inside ? { tag: 'Known', row: null } : { tag: 'NeedsData' };
}
