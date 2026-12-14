import {applyImage, freezeDecoded, invalidation, key, sameImageValue, slotEdits, subscriptionHandle, subscriptionReader,
  type Change, type Frozen, type ImageChange, type ImageEdits, type ImageSlots, type ImageState, type Proof,
  type RowChange, type Sub, type Subscription} from './image.js';
import {equal} from './bindings.js';
import type {Want} from './protocol/frame.js';
import type {PendingIntent} from './protocol/step.js';
import {fatePositions, type Publication, type Publications} from './publication.js';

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
type Preview = Folded & {readonly project: (projection: Projection) => void};

export type Standing = 'open' | 'decided' | 'withheld';
// One stored intent as the fold sees it: its queue token, its position once it has one, whether it
// has been sent, and whether its success has been delivered.
export interface Folded {
  readonly id: bigint;
  readonly order: bigint;
  readonly queue: bigint;
  position?: bigint;
  sent: boolean;
  decided: boolean;
}

// An intent whose position the image's proof covers is in the image already. Without a proof for
// its queue the image cannot say whether a sent intent is in it, so the intent and every later one
// wait for a Complete. A success with no position is in every image that is current and not due
// when its Fate publishes. Anything else applies over the image.
export function standing(intent: Folded, proof: Proof | undefined, current: boolean, blocked: boolean): Standing | undefined {
  const through = proof?.get(intent.queue);
  if (intent.position !== undefined) {
    if (through === undefined) { if (intent.sent || intent.decided) return 'withheld'; }
    else if (through !== null && intent.position <= through) return;
  } else if (intent.decided && current) return;
  else if (intent.sent && through === undefined) return 'withheld';
  return blocked ? 'withheld' : intent.decided ? 'decided' : 'open';
}

const byOrder = (a: Folded, b: Folded) => a.order < b.order ? -1 : a.order > b.order ? 1 : 0;

/** A tracked handle with the same entry and arguments as `handle`, or `handle` tracked. */
export type Live = <V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(
  handle: Subscription<V, Slots, Keys>) => Subscription<V, Slots, Keys>;
// Registered per transact entry by canonical export key. Synchronous; reads only through `projection`.
export type PreviewFn = (args: any, projection: Projection, live: Live) => void;
export interface SignalOptions {
  readonly previews?: Readonly<Record<string, PreviewFn>>;
  readonly onError?: (error: unknown) => void;
}
// The client surface the adapter reads: the session Caller's intents and their decoded arguments.
export interface PreviewSession extends Publications {
  pending(access: 'arguments'): PendingIntent[];
  decodeIntent(intent: PendingIntent): {key: string; args: unknown} | undefined;
  observeIntents(listener: () => void): () => void;
}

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

// Runs one preview over `layer` and merges its edits into the views `admit` accepts. Returns the
// views it touched.
function applyProjection(preview: Preview, layer: Layer, handles: WeakMap<object, View>, admit: (view: View) => boolean): View[] {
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
    preview.project({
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
  const touched = [...patch.keys()];
  for (const view of touched) if (!admit(view)) patch.delete(view);
  mergeLayer(layer, patch);
  return touched;
}

type View = ImageState & {
  committed: NonNullable<ReturnType<typeof subscriptionReader>>['state'];
  codec: Sub['codec'];
  active: boolean;
  handle: number;
  want?: Want;
  args?: Uint8Array;
  signal?: object;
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

const intentKey = (bytes: Uint8Array) => bytes.reduce((n, byte) => n << 8n | BigInt(byte), 0n);

/** Session adapter. A tracked reader exposes projections while its source reader stays committed.
 * Every unsettled stored intent of an entry in `options.previews`, submitted here or restored from
 * storage, is projected in submission order; any other intent shows only as pending. */
export function signals(session: PreviewSession, {previews: registry = {}, onError}: SignalOptions = {}) {
  const views = new Map<number, View>();
  const handles = new WeakMap<object, View>();
  const previews = new Map<bigint, Preview>();
  // Intents whose preview threw or whose arguments did not decode: they show only as pending.
  const dropped = new Set<bigint>();
  let layer: Layer = new Map();

  const live: Live = handle => {
    if (handles.has(handle)) return handle;
    const source = subscriptionReader(handle)?.state;
    for (const view of views.values()) {
      if (view.signal && source?.want && view.want && view.args && source.args && equal(view.want.identity, source.want.identity) &&
          view.want.args_fp === source.want.args_fp && view.want.result_fp === source.want.result_fp && equal(view.args, source.args)) {
        handle.unsubscribe();
        return view.signal as typeof handle;
      }
    }
    // Inside a running projection: the new view joins this refresh.
    return attach(handle, () => {});
  };

  // Projects each unsettled stored intent of a registered entry from the session's `pending`.
  function collect(): void {
    const unsettled = new Set<bigint>();
    for (const intent of session.pending('arguments')) {
      if (intent.queue.length === 0 || intent.phase.tag === 'Retained') continue;
      const id = intentKey(intent.intent);
      unsettled.add(id);
      const known = previews.get(id), {phase} = intent;
      if (known) {
        if (phase.tag === 'Persisted' || phase.tag === 'Sent') known.position = phase.value;
        known.sent ||= phase.tag === 'Sent' || phase.tag === 'Preparing';
        continue;
      }
      if (dropped.has(id)) continue;
      let decoded;
      try { decoded = session.decodeIntent(intent); }
      catch (error) { dropped.add(id); onError?.(error); continue; }
      const preview = decoded && Object.hasOwn(registry, decoded.key) ? registry[decoded.key] : undefined;
      if (!preview) { dropped.add(id); continue; }
      const {args} = decoded!;
      previews.set(id, {id, project: projection => preview(args, projection, live), order: intent.order,
        queue: intentKey(intent.queue), sent: phase.tag === 'Sent' || phase.tag === 'Preparing', decided: false,
        ...((phase.tag === 'Persisted' || phase.tag === 'Sent') && {position: phase.value})});
    }
    for (const [id, preview] of previews) if (!preview.decided && !unsettled.has(id)) previews.delete(id);
    for (const id of dropped) if (!unsettled.has(id)) dropped.delete(id);
  }

  function refresh(unit?: Publication) {
    collect();
    const next: Layer = new Map();
    const blocked = new Set<View>();
    for (const preview of [...previews.values()].sort(byOrder)) {
      let owed = false;
      const admit = (view: View) => {
        const {image, restored, proof, due} = view.committed, current = !!image && !restored;
        const s = standing(preview, current ? proof : undefined, current && !due, blocked.has(view));
        if (s === 'withheld') blocked.add(view);
        if (s !== undefined && view.committed.active) owed = true;
        return s === 'open' || s === 'decided';
      };
      let touched: View[];
      try { touched = applyProjection(preview, next, handles, admit); }
      catch (error) { previews.delete(preview.id); dropped.add(preview.id); onError?.(error); continue; }
      // A delivered success stays projected until every image it touches includes it.
      if (preview.decided && (!owed || touched.length === 0)) previews.delete(preview.id);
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
    if (unit.tag !== 'Room' && unit.tag !== 'Latest' && unit.fates.length > 0) {
      // A failed intent is still listed, as `Retained`; a succeeded one is not.
      const retained = new Set(session.pending('arguments').filter(intent => intent.phase.tag === 'Retained')
        .map(intent => intentKey(intent.intent)));
      for (const fate of unit.fates) {
        const preview = previews.get(fate.intent);
        if (!preview) continue;
        if (fate.outcome.tag === 'Returned' && !retained.has(fate.intent)) {
          preview.decided = true;
          const at = fatePositions.get(fate);
          if (at !== undefined) preview.position = at;
        } else previews.delete(fate.intent);
      }
    }
    if ((unit.tag === 'Gap' && unit.scopeChanged) || (unit.tag === 'Ended' && unit.handle === undefined)) {
      previews.clear();
      dropped.clear();
    }
    refresh(unit);
  });
  const stopIntents = session.observeIntents(() => refresh());

  function attach<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(sub: Subscription<V, Slots, Keys>,
    receive: (signal: Subscription<V, Slots, Keys>, change: Change<V, Slots>) => void): Subscription<V, Slots, Keys> {
    const reader = subscriptionReader(sub);
    if (!reader || views.has(sub.id)) throw new TypeError('Expected a new session subscription');
    const view: View = {committed: reader.state, codec: reader.codec, active: true, handle: sub.id,
      want: reader.state.want, args: reader.state.args,
      // A projection over a restored image is not current either.
      get restored() { return reader.state.restored; }, notify: change => receive(signal, change as Change<V, Slots>)};
    const signal = subscriptionHandle<V, Slots, Keys>(view, reader.codec, () => {
      sub.unsubscribe();
      views.delete(sub.id);
      view.active = false;
    });
    view.signal = signal;
    views.set(sub.id, view);
    handles.set(signal, view);
    handles.set(sub, view);
    return signal;
  }

  return {
    track<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(sub: Subscription<V, Slots, Keys>,
      receive: (signal: Subscription<V, Slots, Keys>, change: Change<V, Slots>) => void): Subscription<V, Slots, Keys> {
      const signal = attach(sub, receive);
      refresh();
      return signal;
    },
    close() { stop(); stopIntents(); previews.clear(); dropped.clear(); refresh(); },
  };
}
