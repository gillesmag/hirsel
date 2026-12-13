import {key as hex} from './image.js';

export type Bound<K> = {readonly tag: 'Unbounded'} | {readonly tag: 'Included' | 'Excluded'; readonly key: K};
export type Span = {readonly lo: Bound<Uint8Array>; readonly hi: Bound<Uint8Array>};
export type Coverage = {readonly tag: 'Opaque'} | {readonly tag: 'Covered'; readonly spans: readonly Span[]; readonly tail?: number};
export type SlotKind = 'table' | 'seqtable' | 'log' | 'groups' | 'cell';
export type Demand =
  | {readonly slot: string; readonly lo: Bound<Uint8Array>; readonly hi: Bound<Uint8Array>}
  | {readonly slot: string; readonly tail: number};

export interface SlotShape {
  readonly row: unknown; readonly key: unknown; readonly kind: SlotKind; readonly disclosed: boolean;
}
export interface QueryShape {
  readonly args: unknown;
  readonly slots: {readonly [name: string]: SlotShape};
}
export type SlotName<Q extends QueryShape> = keyof Q['slots'] & string;
export type RowOf<Q extends QueryShape, S extends SlotName<Q>> = Q['slots'][S]['row'];
export type KeyOf<Q extends QueryShape, S extends SlotName<Q>> = Q['slots'][S]['key'];
type Where<Q extends QueryShape, P> = {[S in SlotName<Q>]: Q['slots'][S] extends P ? S : never}[SlotName<Q>];
export type PointSlot<Q extends QueryShape> = Where<Q, {kind: 'table' | 'seqtable' | 'log' | 'groups'; disclosed: true}>;
export type RangeSlot<Q extends QueryShape> = PointSlot<Q>;
export type CellSlot<Q extends QueryShape> = Where<Q, {kind: 'cell'; disclosed: true}>;
export type LogSlot<Q extends QueryShape> = Where<Q, {kind: 'log'; disclosed: true}>;
export type KeyedSlot<Q extends QueryShape> = Where<Q, {kind: 'table' | 'seqtable' | 'log' | 'groups'}>;

const inputBrand: unique symbol = Symbol();
export interface Input<T> {
  readonly [inputBrand]: T;
  map<U>(fn: (input: T) => U): Input<U>;
}
export type Step<R> = {readonly tag: 'Row'; readonly row: R} | {readonly tag: 'End'} | {readonly tag: 'NeedsData'};
export interface Cursor<R> { next(): Step<R> }

export interface Scope<Q extends QueryShape> {
  readonly args: Q['args'];
  rows<S extends SlotName<Q>>(slot: S): Input<readonly RowOf<Q, S>[]>;
  point<S extends PointSlot<Q>>(slot: S, key: KeyOf<Q, S>): Input<RowOf<Q, S> | undefined>;
  range<S extends RangeSlot<Q>>(slot: S, lo: Bound<KeyOf<Q, S>>, hi: Bound<KeyOf<Q, S>>): Input<readonly RowOf<Q, S>[]>;
  cursor<S extends RangeSlot<Q>>(slot: S, lo: Bound<KeyOf<Q, S>>, hi: Bound<KeyOf<Q, S>>): Cursor<RowOf<Q, S>>;
  cell<S extends CellSlot<Q>>(slot: S): Input<RowOf<Q, S> | undefined>;
  tail<S extends LogSlot<Q>>(slot: S, n: number): Input<readonly RowOf<Q, S>[]>;
}

export interface SlotDescriptor { readonly name: string; readonly kind: SlotKind; readonly disclosed: boolean }
export interface LocalCodec {
  key(slot: string, key: unknown): Uint8Array;
  row(slot: string, key: Uint8Array, row: unknown): unknown;
}

// A cut is a position between ordered keys, as lowercase hex of encoded key bytes, whose
// string order is byte order. '' is below every key; null is above every key.
type Cut = string | null;
interface Interval { readonly lo: string; readonly hi: Cut; readonly after: Bound<Uint8Array> }
export interface SlotState {
  readonly name: string;
  readonly kind: SlotKind;
  readonly disclosed: boolean;
  readonly rows: ReadonlyMap<string, unknown>;
  readonly cover?: readonly Interval[];
  readonly tail: number;
  sorted?: readonly string[];
  list?: readonly unknown[];
}
export type Frame = ReadonlyMap<string, SlotState>;

const below = (a: Cut, b: Cut) => b === null ? a !== null : a !== null && a < b;
const lowCut = (b: Bound<Uint8Array>): string =>
  b.tag === 'Unbounded' ? '' : b.tag === 'Included' ? hex(b.key) : hex(b.key) + '00';
const highCut = (b: Bound<Uint8Array>): Cut =>
  b.tag === 'Unbounded' ? null : b.tag === 'Included' ? hex(b.key) + '00' : hex(b.key);
const bytesOf = (key: string) => Uint8Array.from(key.match(/../g) ?? [], pair => parseInt(pair, 16));
const excluded = (key: string): Bound<Uint8Array> => ({tag: 'Excluded', key: bytesOf(key)});
const afterBound = (b: Bound<Uint8Array>): Bound<Uint8Array> =>
  b.tag === 'Unbounded' ? b : {tag: b.tag === 'Included' ? 'Excluded' : 'Included', key: b.key};

export function normalize(spans: readonly Span[]): readonly Interval[] {
  const open = spans.map(s => ({lo: lowCut(s.lo), hi: highCut(s.hi), after: afterBound(s.hi)})).filter(s => below(s.lo, s.hi))
    .sort((a, b) => a.lo < b.lo ? -1 : a.lo > b.lo ? 1 : 0);
  const merged: {lo: string; hi: Cut; after: Bound<Uint8Array>}[] = [];
  for (const span of open) {
    const last = merged[merged.length - 1];
    if (last && !below(last.hi, span.lo)) {
      if (below(last.hi, span.hi)) { last.hi = span.hi; last.after = span.after; }
    } else merged.push({...span});
  }
  return Object.freeze(merged.map(s => Object.freeze(s)));
}

function covered(slot: SlotState, lo: string, hi: Cut): boolean {
  if (!below(lo, hi)) return true;
  return slot.cover?.some(s => s.lo <= lo && !below(s.hi, hi)) ?? false;
}

export function contains(slot: SlotState, key: string): boolean {
  return slot.rows.has(key) || covered(slot, key, key + '00');
}

function sortedKeys(slot: SlotState): readonly string[] {
  return slot.sorted ??= Object.freeze([...slot.rows.keys()].sort());
}

function lowerBound(keys: readonly string[], cut: string): number {
  let lo = 0, hi = keys.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (keys[mid] < cut) lo = mid + 1; else hi = mid;
  }
  return lo;
}

export function frame(slots: readonly SlotDescriptor[], image: ReadonlyMap<string, ReadonlyMap<string, unknown>>,
  coverage: Readonly<Record<string, Coverage>>): Frame {
  const out = new Map<string, SlotState>();
  for (const {name, kind, disclosed} of slots) {
    const cover = coverage[name] ?? {tag: 'Opaque'};
    if (cover.tag === 'Covered' && !disclosed) throw new TypeError(`CoverageOnOpaqueSlot ${name}`);
    const tail = cover.tag === 'Covered' ? cover.tail ?? 0 : 0;
    if (tail !== 0 && (kind !== 'log' || !Number.isSafeInteger(tail) || tail < 0)) throw new TypeError(`InvalidTail ${name}`);
    out.set(name, {name, kind, disclosed, rows: image.get(name) ?? new Map(), tail,
      ...(cover.tag === 'Covered' && {cover: kind === 'cell' && cover.spans.length > 0
        ? normalize([{lo: {tag: 'Unbounded'}, hi: {tag: 'Unbounded'}}]) : normalize(cover.spans)})});
  }
  for (const name of image.keys()) if (!out.has(name)) throw new TypeError(`UnknownSlot ${name}`);
  for (const name of Object.keys(coverage)) if (!out.has(name)) throw new TypeError(`UnknownSlot ${name}`);
  return out;
}

export interface Edit { readonly slot: string; readonly key: string; readonly row: unknown }
export function applyEdits(base: Frame, edits: readonly Edit[]): Frame {
  if (edits.length === 0) return base;
  const out = new Map(base);
  const rows = new Map<string, Map<string, unknown>>();
  for (const {slot, key, row} of edits) {
    let target = rows.get(slot);
    if (!target) rows.set(slot, target = new Map(base.get(slot)!.rows));
    if (row === undefined) target.delete(key); else target.set(key, row);
  }
  for (const [slot, target] of rows) {
    const {sorted: _sorted, list: _list, ...prior} = base.get(slot)!;
    out.set(slot, {...prior, rows: target});
  }
  return out;
}

const inputs = new WeakMap<object, {readonly scope: ReadScope; readonly known: boolean; readonly value: unknown}>();
function input<T>(scope: ReadScope, known: boolean, value?: T): Input<T> {
  const made = Object.freeze({
    map<U>(fn: (value: T) => U): Input<U> {
      scope.check();
      return known ? input(scope, true, fn(value as T)) : input<U>(scope, false);
    },
  }) as unknown as Input<T>;
  inputs.set(made, {scope, known, value});
  return made;
}

export function inputOf(scope: ReadScope, value: unknown): {known: boolean; value: unknown} {
  const state = typeof value === 'object' && value !== null ? inputs.get(value) : undefined;
  if (!state) throw new TypeError('ExpectedInput');
  if (state.scope !== scope) throw new TypeError('ForeignInput');
  return state;
}

type Inputs<T extends readonly unknown[]> = {readonly [I in keyof T]: Input<T[I]>};
export function all<const T extends readonly unknown[]>(...parts: Inputs<T>): Input<T> {
  if (parts.length === 0) throw new TypeError('EmptyProduct');
  const scope = inputs.get(parts[0])?.scope;
  if (!scope) throw new TypeError('ExpectedInput');
  scope.check();
  const states = parts.map(part => inputOf(scope, part));
  return states.every(s => s.known) ? input(scope, true, Object.freeze(states.map(s => s.value)) as unknown as T)
    : input<T>(scope, false);
}
export const both = <A, B>(a: Input<A>, b: Input<B>): Input<readonly [A, B]> => all(a, b);

export class ReadScope {
  open = true;
  readonly demands: Demand[] = [];
  readonly touched = new Set<string>();
  constructor(readonly frame: Frame, readonly codec: LocalCodec, readonly args: unknown) {}

  check() { if (!this.open) throw new TypeError('EscapedInput'); }

  slot(name: string, use: 'rows' | 'point' | 'range' | 'cell' | 'tail'): SlotState {
    this.check();
    const slot = this.frame.get(name);
    if (!slot) throw new TypeError(`UnknownSlot ${name}`);
    if (use !== 'rows' && !slot.disclosed) throw new TypeError(`SlotNotDisclosed ${name}`);
    const fits = use === 'rows' || (use === 'cell' ? slot.kind === 'cell' : use === 'tail' ? slot.kind === 'log' : slot.kind !== 'cell');
    if (!fits) throw new TypeError(`WrongSlotKind ${name}`);
    this.touched.add(name);
    return slot;
  }

  miss<T>(demand: Demand): Input<T> {
    this.demands.push(Object.freeze(demand));
    return input<T>(this, false);
  }

  rows(name: string): Input<readonly unknown[]> {
    const slot = this.slot(name, 'rows');
    slot.list ??= Object.freeze(sortedKeys(slot).map(k => slot.rows.get(k)));
    return input(this, true, slot.list);
  }

  point(name: string, key: unknown): Input<unknown> {
    const slot = this.slot(name, 'point');
    const k = hex(this.codec.key(name, key));
    if (slot.rows.has(k)) return input(this, true, slot.rows.get(k));
    if (covered(slot, k, k + '00')) return input(this, true, undefined);
    return this.miss({slot: name, lo: {tag: 'Included', key: bytesOf(k)}, hi: {tag: 'Included', key: bytesOf(k)}});
  }

  cell(name: string): Input<unknown> {
    const slot = this.slot(name, 'cell');
    const first = sortedKeys(slot)[0];
    if (first !== undefined) return input(this, true, slot.rows.get(first));
    if (covered(slot, '', null)) return input(this, true, undefined);
    return this.miss({slot: name, lo: {tag: 'Unbounded'}, hi: {tag: 'Unbounded'}});
  }

  encodeBound(name: string, bound: Bound<unknown>): Bound<Uint8Array> {
    return bound.tag === 'Unbounded' ? bound : {tag: bound.tag, key: this.codec.key(name, bound.key)};
  }

  cursor(name: string, lo: Bound<unknown>, hi: Bound<unknown>): Cursor<unknown> {
    const slot = this.slot(name, 'range');
    const until = this.encodeBound(name, hi);
    const end = highCut(until);
    const keys = sortedKeys(slot);
    let from = this.encodeBound(name, lo);
    let at = lowCut(from);
    let index = lowerBound(keys, at);
    let last: Step<unknown> | undefined;
    if (!below(at, end)) last = {tag: 'End'};
    return {
      next: () => {
        this.check();
        if (last) return last;
        const k = index < keys.length && below(keys[index], end) ? keys[index] : undefined;
        const gap = k ?? end;
        if (!covered(slot, at, gap)) {
          const known = slot.cover?.find(s => s.lo <= at && below(at, s.hi));
          this.demands.push(Object.freeze({slot: name, lo: known ? known.after : from,
            hi: k === undefined ? until : excluded(k)}));
          return last = {tag: 'NeedsData'};
        }
        if (k === undefined) return last = {tag: 'End'};
        index++;
        at = k + '00';
        from = excluded(k);
        return {tag: 'Row', row: slot.rows.get(k)};
      },
    };
  }

  range(name: string, lo: Bound<unknown>, hi: Bound<unknown>): Input<readonly unknown[]> {
    const cursor = this.cursor(name, lo, hi);
    const out: unknown[] = [];
    for (;;) {
      const step = cursor.next();
      if (step.tag === 'Row') out.push(step.row);
      else if (step.tag === 'End') return input(this, true, Object.freeze(out));
      else return input(this, false);
    }
  }

  tail(name: string, n: number): Input<readonly unknown[]> {
    const slot = this.slot(name, 'tail');
    if (!Number.isSafeInteger(n) || n < 0) throw new RangeError('TailCount');
    const keys = sortedKeys(slot);
    const take = () => input(this, true, Object.freeze(keys.slice(Math.max(0, keys.length - n)).map(k => slot.rows.get(k))));
    if (n === 0 || slot.tail >= n) return take();
    const top = slot.cover?.find(s => s.hi === null);
    if (top && (top.lo === '' || keys.length - lowerBound(keys, top.lo) >= n)) return take();
    return this.miss({slot: name, tail: n});
  }

  facade<Q extends QueryShape>(): Scope<Q> {
    return Object.freeze({
      args: this.args,
      rows: (slot: string) => this.rows(slot),
      point: (slot: string, key: unknown) => this.point(slot, key),
      range: (slot: string, lo: Bound<unknown>, hi: Bound<unknown>) => this.range(slot, lo, hi),
      cursor: (slot: string, lo: Bound<unknown>, hi: Bound<unknown>) => this.cursor(slot, lo, hi),
      cell: (slot: string) => this.cell(slot),
      tail: (slot: string, n: number) => this.tail(slot, n),
    }) as unknown as Scope<Q>;
  }
}
