import {encodeState, parseRecoveryValue, type Snapshot} from './persistence.js';

// A half-open key span over encoded Store keys; null is the infinity on its side.
export type Span = readonly [lo: Uint8Array | null, hi: Uint8Array | null];
// What a slot's rows certify. Covered spans make a missing row an exact absence inside them; a
// log may also certify its last `tail` rows. Covered with no span and no tail certifies no key,
// which is not the same claim as Opaque.
export type Cover = {readonly tag: 'Opaque'} | {readonly tag: 'Covered'; readonly spans: readonly Span[]; readonly tail: number | null};
export interface SlotCover { readonly slot: number; readonly cover: Cover }
// The immutable content of a kept image: the rows and what they certify, hashed together.
export interface Content { readonly snapshot: Snapshot; readonly cover: readonly SlotCover[] }
export type Answer = {readonly tag: 'Known'; readonly row: Uint8Array | null} | {readonly tag: 'NeedsData'};

function compare(a: Uint8Array, b: Uint8Array): number {
  const n = Math.min(a.length, b.length);
  for (let i = 0; i < n; i++) if (a[i] !== b[i]) return a[i]! - b[i]!;
  return a.length - b.length;
}
const loBefore = (a: Uint8Array | null, b: Uint8Array | null) => a === null ? b !== null : b !== null && compare(a, b) < 0;
// Whether `lo` starts at or before the end `hi`, so the two spans touch or overlap.
const reaches = (lo: Uint8Array | null, hi: Uint8Array | null) => hi === null || lo === null || compare(lo, hi) <= 0;
const empty = ([lo, hi]: Span) => lo !== null && hi !== null && compare(lo, hi) >= 0;

// On the wire a slot's `Row.key` and its cover spans are data-tree keys: the collection's id, `prefix`
// bytes, then the key the slot's codec encodes (RUNNER-SPEC §3 "Rows", "Coverage"). `slotKey` and
// `slotCover` are the client's one map from that byte space into the codec's.
export function slotKey(key: Uint8Array, prefix: number): Uint8Array {
  if (key.length < prefix) throw new TypeError('Truncated row key');
  return key.subarray(prefix);
}

// A wire boundary in the codec's key space: each span clipped to the slot's collection, with the
// collection's id removed. A slot is one collection, so its id is what a bounded end inside it begins
// with: a low end of at least `prefix` bytes, or a high end longer than that (a high end of exactly
// `prefix` bytes is where a collection starts, such as the next id closing a whole-table span). A bound
// below the collection leaves the span open on that side and one above it leaves it unbounded; a span
// that ends at or before the collection's first key, or starts after its last, certifies none of it.
export function slotCover(cover: Cover, prefix: number): Cover {
  if (cover.tag === 'Opaque' || prefix === 0) return cover;
  const id = (cover.spans.find(([lo]) => lo !== null && lo.length >= prefix)?.[0]
    ?? cover.spans.find(([, hi]) => hi !== null && hi.length > prefix)?.[1])?.subarray(0, prefix);
  // Where a bound's collection lies against the slot's: -1 below, 0 inside, 1 above.
  const side = (bound: Uint8Array) => Math.sign(compare(bound.subarray(0, prefix), id!));
  const spans: Span[] = [];
  for (const [lo, hi] of cover.spans) {
    const low = lo === null ? -1 : id === undefined ? 1 : side(lo);
    const high = hi === null ? 1 : id === undefined ? -1 : hi.length === prefix ? (side(hi) > 0 ? 1 : -1) : side(hi);
    if (low > 0 || high < 0) continue;
    spans.push([low < 0 ? null : lo!.subarray(prefix), high > 0 ? null : hi!.subarray(prefix)]);
  }
  return {tag: 'Covered', spans: normalizeSpans(spans), tail: cover.tail};
}

// Disjoint, sorted, non-touching nonempty spans: one byte form for one certified key set.
export function normalizeSpans(spans: readonly Span[]): Span[] {
  const sorted = spans.filter(span => !empty(span)).sort((a, b) => loBefore(a[0], b[0]) ? -1 : loBefore(b[0], a[0]) ? 1 : 0);
  const out: [Uint8Array | null, Uint8Array | null][] = [];
  for (const [lo, hi] of sorted) {
    const last = out.at(-1);
    if (last && reaches(lo, last[1])) {
      if (last[1] !== null && (hi === null || compare(hi, last[1]) > 0)) last[1] = hi;
    } else out.push([lo, hi]);
  }
  return out;
}

const validKey = (k: unknown) => k === null || k instanceof Uint8Array;
function normalizeCover(cover: Cover): Cover | null {
  if (cover?.tag === 'Opaque') return {tag: 'Opaque'};
  if (cover?.tag !== 'Covered' || !Array.isArray(cover.spans)) return null;
  if (cover.tail !== null && (!Number.isSafeInteger(cover.tail) || cover.tail < 0)) return null;
  if (!cover.spans.every(s => Array.isArray(s) && s.length === 2 && validKey(s[0]) && validKey(s[1]))) return null;
  return {tag: 'Covered', spans: normalizeSpans(cover.spans), tail: cover.tail || null};
}

// The canonical content of a pin, or null when a row's slot has no cover or a cover is malformed.
export function normalizeContent(snapshot: Snapshot, cover: readonly SlotCover[]): Content | null {
  const slots = new Map<number, Cover>();
  for (const entry of cover) {
    const normal = normalizeCover(entry?.cover);
    if (!Number.isSafeInteger(entry?.slot) || entry.slot < 0 || slots.has(entry.slot) || !normal) return null;
    slots.set(entry.slot, normal);
  }
  if (!snapshot.rows.every(row => slots.has(row.slot))) return null;
  return {snapshot, cover: [...slots].sort((a, b) => a[0] - b[0]).map(([slot, c]) => ({slot, cover: c}))};
}

const magic = new TextEncoder().encode('HKC1');
export function encodeContent({snapshot: {value, rows}, cover}: Content): Uint8Array {
  const body = new TextEncoder().encode(encodeState({value, rows: rows.map(({slot, key, value}) => ({slot, key, value})), cover}));
  const out = new Uint8Array(magic.length + body.length);
  out.set(magic); out.set(body, magic.length);
  return out;
}
// Content that is not exactly the canonical encoding of what it holds is corrupt.
export function decodeContent(bytes: Uint8Array): Content | null {
  if (bytes.length < magic.length || magic.some((b, i) => bytes[i] !== b)) return null;
  try {
    const raw = parseRecoveryValue(new TextDecoder().decode(bytes.subarray(magic.length))) as
      {value: Uint8Array; rows: Snapshot['rows']; cover: SlotCover[]};
    if (!(raw?.value instanceof Uint8Array) || !Array.isArray(raw.rows) || !Array.isArray(raw.cover)) return null;
    if (!raw.rows.every(r => Number.isSafeInteger(r?.slot) && r.key instanceof Uint8Array && r.value instanceof Uint8Array)) return null;
    const content = normalizeContent({value: raw.value, rows: raw.rows}, raw.cover);
    if (!content) return null;
    const again = encodeContent(content);
    return again.length === bytes.length && again.every((b, i) => b === bytes[i]) ? content : null;
  } catch { return null; }
}

// A point read of a reopened image. A row present is known. A missing row is a known absence only
// inside a covered span; outside every span, and in an opaque slot, the image cannot answer.
export function lookup({snapshot, cover}: Content, slot: number, key: Uint8Array): Answer {
  const row = snapshot.rows.find(r => r.slot === slot && compare(r.key, key) === 0);
  if (row) return {tag: 'Known', row: row.value};
  const c = cover.find(entry => entry.slot === slot)?.cover;
  if (c?.tag !== 'Covered') return {tag: 'NeedsData'};
  const inside = c.spans.some(([lo, hi]) => (lo === null || compare(lo, key) <= 0) && (hi === null || compare(key, hi) < 0));
  return inside ? {tag: 'Known', row: null} : {tag: 'NeedsData'};
}
