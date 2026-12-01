import {applyImage, freezeDecoded, invalidation, key, sameImageValue, slotEdits, subscriptionHandle, subscriptionReader,
  type Change, type Frozen, type ImageChange, type ImageEdits, type ImageSlots, type ImageState, type RowChange,
  type Sub, type Subscription} from './image.js';
import type {PendingCall, Publication, Publications} from './publication.js';

export interface Projection {
  get<V, Slots extends object, Keys extends Record<keyof Slots, unknown>, S extends keyof Slots>(
    sub: Subscription<V, Slots, Keys>, slot: S, key: NoInfer<Keys[S]>): Frozen<Slots[S]> | undefined;
  put<V, Slots extends object, Keys extends Record<keyof Slots, unknown>, S extends keyof Slots>(
    sub: Subscription<V, Slots, Keys>, slot: S, key: NoInfer<Keys[S]>, row: NoInfer<Slots[S]>): void;
  delete<V, Slots extends object, Keys extends Record<keyof Slots, unknown>, S extends keyof Slots>(
    sub: Subscription<V, Slots, Keys>, slot: S, key: NoInfer<Keys[S]>): void;
  value<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(
    sub: Subscription<V, Slots, Keys>, value: NoInfer<V>): void;
}
type Layer = Map<View, ImageEdits>;
type Preview = {
  project?: (projection: Projection) => void;
  domainError?: () => boolean;
  touches: Set<View>;
  last: Layer;
};

function imageEdits(layer: Layer, sub: View): ImageEdits {
  let edits = layer.get(sub);
  if (!edits) layer.set(sub, edits = {slots: new Map()});
  return edits;
}

function mergeLayer(layer: Layer, patch: Layer): void {
  for (const [sub, edits] of patch) {
    const combined = imageEdits(layer, sub);
    if (edits.value) combined.value = edits.value;
    for (const [slot, next] of edits.slots) {
      const current = slotEdits(combined.slots, slot);
      for (const [hex, row] of next) current.set(hex, row);
    }
  }
}

function applyProjection(preview: Preview, layer: Layer, handles: WeakMap<object, View>): void {
  const refuse = (message: string) => new TypeError(message);
  const patch: Layer = new Map();
  let open = true;
  const find = (handle: object) => {
    if (!open) throw refuse('ProjectionExpired');
    const sub = handles.get(handle);
    if (!sub) throw refuse('ForeignSubscription');
    return sub.committed.active ? sub : undefined;
  };
  try {
    preview.project!({
      get: (handle, slot, typedKey) => {
        const sub = find(handle);
        if (!sub) return undefined;
        const hex = key(sub.codec.key(slot, typedKey));
        for (const pending of [patch, layer]) {
          const entries = pending.get(sub)?.slots.get(slot);
          if (entries?.has(hex)) return entries.get(hex)?.decoded as never;
        }
        return sub.committed.image?.slots.get(slot)?.entries.get(hex)?.decoded as never;
      },
      put: (handle, slot, typedKey, row) => {
        const sub = find(handle);
        if (!sub) return;
        const encoded = sub.codec.key(slot, typedKey);
        if (!sub.codec.encodeRow) throw refuse('ProjectionRowEncoderRequired');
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
        if (!sub.codec.encodeValue) throw refuse('ProjectionValueEncoderRequired');
        const raw = sub.codec.encodeValue(value).slice();
        imageEdits(patch, sub).value = {raw, decoded: freezeDecoded(sub.codec.value(raw))};
      },
    });
  } finally {
    open = false;
  }
  preview.touches = new Set([...preview.touches].filter(sub => sub.committed.active && !sub.committed.image));
  for (const sub of patch.keys()) preview.touches.add(sub);
  preview.last = patch;
  mergeLayer(layer, patch);
}

type View = ImageState & {
  committed: NonNullable<ReturnType<typeof subscriptionReader>>['state'];
  codec: Sub['codec'];
  active: boolean;
  handle: number;
  notify(change: ImageChange): void;
};

function reconcile(view: View, previous?: ImageEdits, next?: ImageEdits, replaced = false): ImageChange | undefined {
  const {image, committed: {image: committed}} = view;
  if (!committed) {
    view.image = undefined;
    if (image) return invalidation;
    return;
  }
  const value = next?.value ?? committed.value;
  const edits: ImageEdits = {slots: new Map()};
  const slots = new Set([...image?.slots.keys() ?? [], ...committed.slots.keys(), ...previous?.slots.keys() ?? [], ...next?.slots.keys() ?? []]);
  for (const slot of slots) {
    const base = committed.slots.get(slot)?.entries;
    const prior = image?.slots.get(slot)?.entries;
    const pending = next?.slots.get(slot);
    const keys = new Set([...prior?.keys() ?? [], ...base?.keys() ?? [], ...pending?.keys() ?? []]);
    for (const hex of keys) {
      const after = pending?.has(hex) ? pending.get(hex) : base?.get(hex);
      if (!sameImageValue(prior?.get(hex), after)) slotEdits(edits.slots, slot).set(hex, after);
    }
  }
  const changedValue = !sameImageValue(image?.value, value);
  const rows: RowChange<ImageSlots>[] = [];
  view.image = image ?? {value, slots: new Map()};
  if (changedValue) edits.value = value;
  applyImage(view.image, edits, rows);
  if (!changedValue && rows.length === 0) return;
  return Object.freeze({replaced,
    ...(changedValue && {value: Object.freeze({...(image && {old: image.value.decoded}), new: value.decoded})}),
    rows: Object.freeze(rows)});
}

/** Session adapter. A tracked reader exposes projections while its source reader stays committed. */
export function signals(session: Publications, onError?: (error: unknown) => void) {
  const views = new Map<number, View>();
  const handles = new WeakMap<object, View>();
  const previews = new Map<bigint, Preview>();
  let layer: Layer = new Map();

  function refresh(unit?: Publication) {
    const next: Layer = new Map();
    const inOrder = [...previews].sort(([a], [b]) => a < b ? -1 : a === b ? 0 : 1);
    for (const [id, preview] of inOrder) {
      if (!preview.project) {
        if ([...preview.touches].every(view => !view.active || view.committed.image)) previews.delete(id);
        else mergeLayer(next, preview.last);
      } else {
        try { applyProjection(preview, next, handles); }
        catch (error) { previews.delete(id); onError?.(error); }
      }
    }
    const notifications: {view: View; change: ImageChange}[] = [];
    for (const [id, view] of views) {
      view.active = view.committed.active;
      const replaced = unit?.tag === 'Batch' && unit.content.some(row => row.handle === id && row.change.replaced);
      const change = reconcile(view, layer.get(view), next.get(view), replaced);
      if (change) notifications.push({view, change});
      if (!view.active) views.delete(id);
    }
    layer = next;
    for (const {view, change} of notifications) view.notify(change);
  }

  const stop = session.observe(unit => {
    if (unit.tag !== 'Room') {
      for (const fate of unit.fates) {
        const preview = previews.get(fate.intent);
        if (!preview) continue;
        if (fate.outcome.tag === 'Returned' && !preview.domainError?.()) {
          // The committed call is gone. Only the reconciliation edits and touched handles survive.
          previews.set(fate.intent, {touches: preview.touches, last: preview.last});
        } else previews.delete(fate.intent);
      }
    }
    if ((unit.tag === 'Gap' && unit.scopeChanged) || (unit.tag === 'Ended' && unit.handle === undefined)) previews.clear();
    refresh(unit);
  });

  return {
    track<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(sub: Subscription<V, Slots, Keys>,
      receive: (signal: Subscription<V, Slots, Keys>, change: Change<V, Slots>) => void): Subscription<V, Slots, Keys> {
      const reader = subscriptionReader(sub);
      if (!reader || views.has(sub.id)) throw new TypeError('Expected a new session subscription');
      // A projection over a restored image is not current either.
      const view: View = {committed: reader.state, codec: reader.codec, active: true, handle: sub.id,
        get restored() { return reader.state.restored; }, notify: change => receive(signal, change as Change<V, Slots>)};
      const signal = subscriptionHandle<V, Slots, Keys>(view, reader.codec, () => {
        sub.unsubscribe();
        views.delete(sub.id);
        view.active = false;
      });
      views.set(sub.id, view);
      handles.set(signal, view);
      handles.set(sub, view);
      refresh();
      return signal;
    },
    preview<T>(call: PendingCall<T>, project: (projection: Projection) => void): PendingCall<T> {
      if (previews.has(call.intent)) throw new TypeError('Intent already has a projection');
      previews.set(call.intent, {project, domainError: call.domainError, touches: new Set(), last: new Map()});
      refresh();
      void call.catch(() => { if (previews.delete(call.intent)) refresh(); });
      return call;
    },
    close() { stop(); previews.clear(); refresh(); },
  };
}
