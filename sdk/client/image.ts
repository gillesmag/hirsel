import type {Frame, Group, GroupEvent, SlotRow, SubscriptionEnd, Want} from './wire.js';
import type {EventFeed} from './event.js';

export type Access<T> = {tag: 'Pending' | 'Ended'} | {tag: 'Ready'; value: T};
export interface SubscriptionControl { unsubscribe(): void }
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
export interface Draft {
  get<V, Slots extends object, Keys extends Record<keyof Slots, unknown>, S extends keyof Slots>(
    sub: Subscription<V, Slots, Keys>, slot: S, key: NoInfer<Keys[S]>): Frozen<Slots[S]> | undefined;
  put<V, Slots extends object, Keys extends Record<keyof Slots, unknown>, S extends keyof Slots>(
    sub: Subscription<V, Slots, Keys>, slot: S, key: NoInfer<Keys[S]>, row: NoInfer<Slots[S]>): void;
  delete<V, Slots extends object, Keys extends Record<keyof Slots, unknown>, S extends keyof Slots>(
    sub: Subscription<V, Slots, Keys>, slot: S, key: NoInfer<Keys[S]>): void;
  value<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(
    sub: Subscription<V, Slots, Keys>, value: NoInfer<V>): void;
}
// `deadlineMs` bounds this call alone, from submission; `signal` cancels this call alone.
export interface CallOptions { optimistic?: (draft: Draft) => void; deadlineMs?: number; signal?: AbortSignal }
export interface Sub extends ImageState {
  want: Want; args: Uint8Array; id?: number; active: boolean;
  codec: SubscriptionCodec<unknown, ImageSlots, ImageSlots>;
  notify: (change: ImageChange) => void;
  onEnd?: (reason: SubscriptionEnd) => void;
  event?: EventFeed;
}

export type Layer = Map<Sub, ImageEdits>;
export interface Overlay { run: NonNullable<CallOptions['optimistic']>; writes: Set<Sub>; done: boolean }

export function imageEdits(layer: Layer, sub: Sub): ImageEdits {
  let edits = layer.get(sub);
  if (!edits) layer.set(sub, edits = {slots: new Map()});
  return edits;
}

export function mergeLayer(layer: Layer, patch: Layer): void {
  for (const [sub, edits] of patch) {
    const combined = imageEdits(layer, sub);
    if (edits.value) combined.value = edits.value;
    for (const [slot, next] of edits.slots) {
      const current = slotEdits(combined.slots, slot);
      for (const [hex, row] of next) current.set(hex, row);
    }
  }
}

export function equal(a: Uint8Array, b: Uint8Array): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}
export const key = (b: Uint8Array) => Array.from(b, n => n.toString(16).padStart(2, '0')).join('');

type ImageValue = {raw: Uint8Array; decoded: unknown};
interface SlotImage {
  entries: Map<string, ImageValue>;
  map?: ReadonlyMap<string, unknown>;
  rows?: readonly unknown[];
}
interface Image { value: ImageValue; slots: Map<PropertyKey, SlotImage> }
export type ImageSlots = Record<PropertyKey, unknown>;
export type ImageChange = Change<unknown, ImageSlots>;
type SlotEdits = Map<string, ImageValue | undefined>;
export interface ImageEdits { value?: ImageValue; slots: Map<PropertyKey, SlotEdits> }
export interface ImageState { server?: Image; image?: Image }
export type BatchFrame = Extract<Frame, {tag: 'Batch'}>;
type Notify = (callback: () => void) => void;
export interface StagedBatch {
  staged: Map<Sub, ReturnType<typeof stageImageValue>>;
  dispatch(publish: (notify?: Notify) => void, onBatch: () => void): void;
}

function publishBatch(publish: () => void, onBatch: () => void): void {
  publish();
  onBatch();
}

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

export function stagePlainBatch(subscriptions: Iterable<Sub>, frame: BatchFrame): StagedBatch | undefined {
  const steps = foldGroups(frame.values[1]);
  const staged: StagedBatch['staged'] = new Map();
  for (const sub of subscriptions) {
    if (sub.id === undefined) continue;
    const step = steps.get(sub.id);
    if (!step) continue;
    if ((!step.first && !sub.server) || step.events.length !== 0) return undefined;
    staged.set(sub, stageImageValue(sub.codec, sub.server, step, step.replaced, step.value));
  }
  return {staged, dispatch: publishBatch};
}

export function applyBatchImages(staged: StagedBatch['staged']): void {
  for (const [sub, edit] of staged) {
    if (sub.id !== edit.id) { staged.delete(sub); continue; }
    sub.server ??= {value: edit.value!, slots: new Map()};
    applyImage(sub.server, edit);
  }
}

export const rawSubscription: SubscriptionCodec<Uint8Array, Record<number, SlotRow>> = {
  value: bytes => bytes.slice(),
  slot: slot => slot,
  row: row => ({...row, key: row.key.slice(), value: row.value.tag === 'Some'
    ? {tag: 'Some', value: row.value.value.slice()} : {tag: 'None'}}),
  key: (_slot, bytes) => bytes,
  encodeValue: bytes => bytes,
  encodeRow: (slot, key, row) => {
    if (row.slot !== slot || !equal(row.key, key) || row.value.tag !== 'Some') throw new TypeError('Invalid Draft row');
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
      : raw ? {raw, decoded: freezeDecoded(codec.row(row))} : undefined;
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

const sameImageValue = (a?: ImageValue, b?: ImageValue) =>
  a === b || (a !== undefined && b !== undefined && equal(a.raw, b.raw));

export function slotEdits(slots: ImageEdits['slots'], slot: PropertyKey): SlotEdits {
  let edits = slots.get(slot);
  if (!edits) slots.set(slot, edits = new Map());
  return edits;
}

export function commitVisible(sub: ImageState, serverEdit?: ReturnType<typeof stageImageValue>,
  prior?: ImageEdits, next?: ImageEdits): ImageChange | undefined {
  const {image, server} = sub;
  if (!server) return;
  const value = next?.value ?? server.value;
  const edits: ImageEdits = {slots: new Map()};
  // Only server edits and old or new optimistic writes can change the visible image.
  const slots = new Set([...serverEdit?.slots.keys() ?? [], ...prior?.slots.keys() ?? [], ...next?.slots.keys() ?? []]);
  for (const slot of slots) {
    const base = server.slots.get(slot);
    const oldSlot = image?.slots.get(slot);
    const nextEntries = next?.slots.get(slot);
    const keys = new Set([...prior?.slots.get(slot)?.keys() ?? [],
      ...serverEdit?.slots.get(slot)?.keys() ?? [], ...nextEntries?.keys() ?? []]);
    for (const hex of keys) {
      const after = nextEntries?.has(hex) ? nextEntries.get(hex) : base?.entries.get(hex);
      if (!sameImageValue(oldSlot?.entries.get(hex), after)) slotEdits(edits.slots, slot).set(hex, after);
    }
  }
  const changedValue = !sameImageValue(image?.value, value);
  const rows: RowChange<ImageSlots>[] = [];
  sub.image = image ?? {value, slots: new Map()};
  const changeValue = changedValue && Object.freeze({...(image && {old: image.value.decoded}), new: value.decoded});
  if (changedValue) edits.value = value;
  applyImage(sub.image, edits, rows);
  if (!changedValue && !rows.length) return;
  return Object.freeze({replaced: serverEdit?.replaced ?? false,
    ...(changeValue && {value: changeValue}), rows: Object.freeze(rows)});
}

const emptyRows: readonly never[] = Object.freeze([]);
const emptyMap: ReadonlyMap<string, never> = new Map<string, never>();
export const invalidation: ImageChange = Object.freeze({invalidated: true, replaced: false, rows: emptyRows});

export function subscriptionHandle<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(
  sub: ImageState & {active: boolean},
  codec: SubscriptionCodec<unknown, ImageSlots, ImageSlots>,
  unsubscribe: () => void,
): Subscription<V, Slots, Keys> {
  const access = <T>(read: (value: NonNullable<ImageState['image']>) => T): Access<T> => {
    if (!sub.active) return {tag: 'Ended'};
    if (!sub.image) return {tag: 'Pending'};
    return {tag: 'Ready', value: read(sub.image)};
  };
  const handle: Subscription<V, Slots, Keys> = {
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
    current: () => sub.server !== undefined,
    unsubscribe,
  };
  return handle;
}
// Runs one optimistic recipe over the server image and earlier overlays, merging its writes into layer.
export function runOverlay(overlay: Overlay, layer: Layer, handles: WeakMap<object, Sub>, refuse: (code: string) => Error): void {
  const patch: Layer = new Map();
  let open = true;
  const find = (handle: object) => {
    if (!open) throw refuse('DraftExpired');
    const sub = handles.get(handle);
    if (!sub) throw refuse('ForeignSubscription');
    return sub.active ? sub : undefined;
  };
  try {
    overlay.run({
      get: (handle, slot, typedKey) => {
        const sub = find(handle);
        if (!sub) return undefined;
        const hex = key(sub.codec.key(slot, typedKey));
        for (const pending of [patch, layer]) {
          const entries = pending.get(sub)?.slots.get(slot);
          if (entries?.has(hex)) return entries.get(hex)?.decoded as never;
        }
        return sub.server?.slots.get(slot)?.entries.get(hex)?.decoded as never;
      },
      put: (handle, slot, typedKey, row) => {
        const sub = find(handle);
        if (!sub) return;
        const encoded = sub.codec.key(slot, typedKey);
        if (!sub.codec.encodeRow) throw refuse('DraftRowEncoderRequired');
        const {raw, decoded} = sub.codec.encodeRow(slot, encoded, row);
        slotEdits(imageEdits(patch, sub).slots, slot).set(key(encoded), {raw, decoded: freezeDecoded(decoded)});
      },
      delete: (handle, slot, typedKey) => {
        const sub = find(handle);
        if (!sub) return;
        const hex = key(sub.codec.key(slot, typedKey));
        slotEdits(imageEdits(patch, sub).slots, slot).set(hex, undefined);
      },
      value: (handle, value) => {
        const sub = find(handle);
        if (!sub) return;
        if (!sub.codec.encodeValue) throw refuse('DraftValueEncoderRequired');
        const raw = sub.codec.encodeValue(value).slice();
        imageEdits(patch, sub).value = {raw, decoded: freezeDecoded(sub.codec.value(raw))};
      },
    });
  } finally {
    open = false;
  }
  overlay.writes = new Set([...overlay.writes].filter(sub => sub.active && !sub.server));
  for (const sub of patch.keys()) overlay.writes.add(sub);
  mergeLayer(layer, patch);
}
