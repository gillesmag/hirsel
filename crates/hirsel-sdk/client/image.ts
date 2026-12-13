import {equal} from './bindings.js';
export {equal} from './bindings.js';
import type {Frame, Group, GroupEvent, Row as SlotRow, Want} from './protocol/frame.js';
import type {EventFeed} from './event.js';

export type Access<T> = {tag: 'Pending' | 'Ended'} | {tag: 'Ready'; value: T};
export interface SubscriptionControl { readonly id: number; unsubscribe(): void }
export type Frozen<T> = T extends Uint8Array ? Readonly<T>
  : T extends ReadonlyMap<infer K, infer V> ? ReadonlyMap<K, V>
  : T extends object ? {readonly [K in keyof T]: Frozen<T[K]>}
  : T;
export type RowChange<Slots extends object> = {
  [S in keyof Slots]: {readonly slot: S; readonly key: string; readonly old?: Frozen<Slots[S]>; readonly new?: Frozen<Slots[S]>}
}[keyof Slots];
export interface Change<V, Slots extends object> {
  readonly invalidated?: true;
  readonly replaced: boolean;
  readonly value?: {readonly old?: Frozen<V>; readonly new: Frozen<V>};
  readonly rows: readonly RowChange<Slots>[];
}
export interface Subscription<V = Uint8Array, Slots extends object = Record<number, SlotRow>,
  Keys extends Record<keyof Slots, unknown> = Record<keyof Slots, Uint8Array>> extends SubscriptionControl {
  /** @internal Preserves type inference between the packaged and generated declarations. */
  readonly __subscriptionTypes?: {value: V; slots: Slots; keys: Keys};
  value(): Access<Frozen<V>>;
  rows<S extends keyof Slots>(slot: S): Access<readonly Frozen<Slots[S]>[]>;
  map<S extends keyof Slots>(slot: S): Access<ReadonlyMap<string, Frozen<Slots[S]>>>;
  get<S extends keyof Slots>(slot: S, key: Keys[S]): Access<Frozen<Slots[S]> | undefined>;
  current(): boolean;
}
export interface SubscriptionCodec<V, Slots extends object,
  Keys extends Record<keyof Slots, unknown> = Record<keyof Slots, Uint8Array>> {
  value(bytes: Uint8Array): V;
  slot(position: number): keyof Slots;
  row(row: SlotRow): Slots[keyof Slots];
  key<S extends keyof Slots>(slot: S, value: Keys[S]): Uint8Array;
  encodeValue?(value: V): Uint8Array;
  encodeRow?<S extends keyof Slots>(slot: S, key: Uint8Array, row: Slots[S]): {raw: Uint8Array; decoded: Slots[S]};
  keyPrefixBytes?: number;
}
// These options affect one call, from submission until the caller detaches.
// `queue` names the queue of a transact call, 1 through 64 UTF-8 bytes. Without it the call joins the client's default queue.
export interface CallOptions { deadlineMs?: number; signal?: AbortSignal; queue?: string }
export interface Sub extends ImageState {
  want: Want; args: Uint8Array; wireId?: number; handle: number; active: boolean;
  codec: SubscriptionCodec<unknown, ImageSlots, ImageSlots>;
  event?: EventFeed;
  // No image has reached this handle in the session yet, so a snapshot may still be restored.
  restorable?: boolean;
  // The queue progress the image includes, by queue token: through the position, or no decision
  // when null. Absent for an image that proves none, like a restored one.
  proof?: Proof;
  // A Round named the instance due: its proof holds until its next Complete.
  due?: boolean;
}
export type Proof = ReadonlyMap<bigint, bigint | null>;

export const key = (b: Uint8Array) => Array.from(b, n => n.toString(16).padStart(2, '0')).join('');

// `row` is the slot row as received, kept so a snapshot stores it as received.
export type ImageValue = {raw: Uint8Array; decoded: unknown; row?: SlotRow};
interface SlotImage {
  entries: Map<string, ImageValue>;
  map?: ReadonlyMap<string, unknown>;
  rows?: readonly unknown[];
}
export interface Image { value: ImageValue; slots: Map<PropertyKey, SlotImage> }
export type ImageSlots = Record<PropertyKey, unknown>;
export type ImageChange = Change<unknown, ImageSlots>;
type SlotEdits = Map<string, ImageValue | undefined>;
export interface ImageEdits { value?: ImageValue; slots: Map<PropertyKey, SlotEdits> }
// `restored` marks an image read from a snapshot: held but not current until the instance's
// first Complete replaces it (CLIENT-SPEC §6 "Image snapshot").
export interface ImageState { image?: Image; restored?: boolean }
export type BatchFrame = Extract<Frame, {tag: 'Batch'}>;
// One sub's groups in a Batch as a single image step. `first` is false when the sub's
// first group is a Delta, which needs an image to change.
export interface GroupStep {
  sub: number; first: boolean; replaced: boolean; value: Uint8Array | undefined; rows: SlotRow[]; events: GroupEvent[];
}

// Groups apply in wire order. A Complete discards the value and rows that earlier groups
// of its sub carried and keeps their events; a later Delta's rows follow the earlier rows.
export function foldGroups(groups: readonly Group[]): Map<number, GroupStep> {
  const steps = new Map<number, GroupStep>();
  for (const group of groups) {
    const sub = group.values[0];
    const prior = steps.get(sub);
    if (group.tag === 'Complete') {
      steps.set(sub, {sub, first: !prior || prior.first, replaced: true, value: group.values[1],
        rows: group.values[2], events: prior?.events ?? []});
      continue;
    }
    const [, value, rows, events] = group.values;
    const bytes = value.tag === 'Some' ? value.value : undefined;
    if (!prior) steps.set(sub, {sub, first: false, replaced: false, value: bytes, rows, events});
    else steps.set(sub, {...prior, value: bytes ?? prior.value, rows: [...prior.rows, ...rows],
      events: [...prior.events, ...events]});
  }
  return steps;
}

export const rawSubscription: SubscriptionCodec<Uint8Array, Record<number, SlotRow>> = {
  value: bytes => bytes.slice(),
  slot: slot => slot,
  row: row => ({...row, key: row.key.slice(), value: row.value.tag === 'Some'
    ? {tag: 'Some', value: row.value.value.slice()} : {tag: 'None'}}),
  key: (_slot, bytes) => bytes,
  encodeValue: bytes => bytes,
  encodeRow: (slot, key, row) => {
    if (row.slot !== slot || !equal(row.key, key) || row.value.tag !== 'Some') throw new TypeError('Invalid projection row');
    const raw = row.value.value.slice();
    return {raw, decoded: rawSubscription.row({slot, key, value: {tag: 'Some', value: raw}})};
  },
};

export function freezeDecoded(value: unknown): unknown {
  if (value !== null && typeof value === 'object'
      && (Array.isArray(value) || Object.getPrototypeOf(value) === Object.prototype
        || Object.getPrototypeOf(value) === null)) {
    for (const child of Object.values(value)) freezeDecoded(child);
    Object.freeze(value);
  }
  return value;
}

export function stageImageValue(codec: SubscriptionCodec<unknown, ImageSlots, ImageSlots>,
  image: Image | undefined, group: {sub: number; rows: readonly SlotRow[]}, replaced: boolean, bytes: Uint8Array | undefined) {
  const value = bytes !== undefined && (!image || !equal(image.value.raw, bytes))
    ? {raw: bytes, decoded: freezeDecoded(codec.value(bytes))} : undefined;
  const slots = new Map<PropertyKey, SlotEdits>();
  const prefix = codec.keyPrefixBytes ?? 0;
  for (const row of group.rows) {
    const slot = codec.slot(row.slot);
    if (row.key.length < prefix) throw new TypeError('Truncated row key');
    const hex = key(row.key.subarray(prefix));
    const before = image?.slots.get(slot)?.entries.get(hex);
    const raw = row.value.tag === 'Some' ? row.value.value : undefined;
    const after = raw && before && equal(before.raw, raw) ? before
      : raw ? {raw, decoded: freezeDecoded(codec.row(row)), row} : undefined;
    if (raw === undefined) codec.row(row);
    const edits = slotEdits(slots, slot);
    if (before !== after || (replaced && after)) edits.set(hex, after);
    else edits.delete(hex);
  }
  if (replaced && image) {
    for (const [slot, prior] of image.slots) {
      const edits = slotEdits(slots, slot);
      for (const hex of prior.entries.keys()) {
        if (!edits.has(hex)) edits.set(hex, undefined);
      }
      for (const [hex, after] of edits) {
        if (prior.entries.get(hex) === after) edits.delete(hex);
      }
    }
  }
  return {id: group.sub, replaced, value, slots};
}

export function applyImage(image: Image, {value, slots}: ImageEdits, rows?: RowChange<ImageSlots>[]): void {
  for (const [slot, edits] of slots) {
    if (edits.size === 0) continue;
    const target = image.slots.get(slot) ?? {entries: new Map<string, ImageValue>()};
    for (const [hex, after] of edits) {
      const before = rows && target.entries.get(hex);
      if (after) target.entries.set(hex, after);
      else target.entries.delete(hex);
      rows?.push(Object.freeze({slot, key: hex,
        ...(before && {old: before.decoded}), ...(after && {new: after.decoded})}) as RowChange<ImageSlots>);
    }
    target.map = target.rows = undefined;
    image.slots.set(slot, target);
  }
  if (value) image.value = value;
}

export const sameImageValue = (a?: ImageValue, b?: ImageValue) =>
  a === b || (a !== undefined && b !== undefined && equal(a.raw, b.raw));

export function slotEdits(slots: ImageEdits['slots'], slot: PropertyKey): SlotEdits {
  let edits = slots.get(slot);
  if (!edits) slots.set(slot, edits = new Map());
  return edits;
}

export function commitImage(state: ImageState, edit: ReturnType<typeof stageImageValue>): ImageChange {
  const prior = state.image?.value;
  const value = edit.value && Object.freeze({...(prior && {old: prior.decoded}), new: edit.value.decoded});
  const rows: RowChange<ImageSlots>[] = [];
  state.image ??= {value: edit.value!, slots: new Map()};
  applyImage(state.image, edit, rows);
  return Object.freeze({replaced: edit.replaced, ...(value && {value}), rows: Object.freeze(rows)});
}

const emptyRows: readonly never[] = Object.freeze([]);
const emptyMap: ReadonlyMap<string, never> = new Map<string, never>();
export const invalidation: ImageChange = Object.freeze({invalidated: true, replaced: false, rows: emptyRows});

type ReaderState = ImageState & {active: boolean; handle?: number; want?: Want; args?: Uint8Array; proof?: Proof; due?: boolean};
const readers = new WeakMap<object, {state: ReaderState; codec: Sub['codec']}>();
export function subscriptionReader(handle: object) { return readers.get(handle); }

export function subscriptionHandle<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(
  sub: ReaderState,
  codec: SubscriptionCodec<unknown, ImageSlots, ImageSlots>,
  unsubscribe: () => void,
): Subscription<V, Slots, Keys> {
  const access = <T>(read: (value: NonNullable<ImageState['image']>) => T): Access<T> => {
    if (!sub.active) return {tag: 'Ended'};
    if (!sub.image) return {tag: 'Pending'};
    return {tag: 'Ready', value: read(sub.image)};
  };
  const handle: Subscription<V, Slots, Keys> = {
    id: sub.handle ?? 0,
    value: () => access(image => image.value.decoded as Frozen<V>),
    rows: slot => access(image => {
      const current = image.slots.get(slot);
      if (!current) return emptyRows;
      current.rows ??= Object.freeze(Array.from(current.entries.values(), entry => entry.decoded));
      return current.rows as readonly Frozen<Slots[typeof slot]>[];
    }),
    map: slot => access(image => {
      const current = image.slots.get(slot);
      if (!current) return emptyMap;
      current.map ??= new Map(Array.from(current.entries, ([hex, entry]) => [hex, entry.decoded]));
      return current.map as ReadonlyMap<string, Frozen<Slots[typeof slot]>>;
    }),
    get: (slot, typedKey) => access(image => {
      const current = image.slots.get(slot);
      if (!current) return undefined;
      const hex = key(codec.key(slot, typedKey));
      return current.entries.get(hex)?.decoded as Frozen<Slots[typeof slot]> | undefined;
    }),
    current: () => sub.active && sub.image !== undefined && !sub.restored,
    unsubscribe,
  };
  readers.set(handle, {state: sub, codec});
  return handle;
}
