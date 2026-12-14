/**
 * @import {Change, Frozen, ImageChange, ImageEdits, ImageSlots, ImageState, Proof, RowChange, Sub, Subscription} from './image.js'
 */
import { applyImage, freezeDecoded, invalidation, key, sameImageValue, slotEdits, subscriptionHandle, subscriptionReader } from './image.js';
import { equal } from './bindings.js';
/**
 * @import {Want} from './protocol/frame.js'
 */
/**
 * @import {PendingIntent} from './protocol/step.js'
 */
/**
 * @import {Publication, Publications} from './publication.js'
 */
import { fatePositions } from './publication.js';
/**
 * @typedef {{ get<V, Slots extends object, Keys extends Record<keyof Slots, unknown>, S extends keyof Slots>(
    sub: Subscription<V, Slots, Keys>, slot: S, key: NoInfer<Keys[S]>): Frozen<Slots[S]> | undefined; put<V, Slots extends object, Keys extends Record<keyof Slots, unknown>, S extends keyof Slots>(
    sub: Subscription<V, Slots, Keys>, slot: S, key: NoInfer<Keys[S]>, row: NoInfer<Slots[S]>): void; delete<V, Slots extends object, Keys extends Record<keyof Slots, unknown>, S extends keyof Slots>(
    sub: Subscription<V, Slots, Keys>, slot: S, key: NoInfer<Keys[S]>): void; value<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(
    sub: Subscription<V, Slots, Keys>, value: NoInfer<V>): void }} Projection
 */
/**
 * @typedef {Map<View, ImageEdits>} Layer
 */
/**
 * @typedef {Folded & {readonly project: (projection: Projection) => void}} Preview
 */
/**
 * @typedef {'open' | 'decided' | 'withheld'} Standing
 */
/**
 * @typedef {{ readonly id: bigint; readonly order: bigint; readonly queue: bigint; position?: bigint; sent: boolean; decided: boolean }} Folded
 */
// An intent whose position the image's proof covers is in the image already. Without a proof for
// its queue the image cannot say whether a sent intent is in it, so the intent and every later one
// wait for a Complete. A success with no position is in every image that is current and not due
// when its Fate publishes. Anything else applies over the image.
/**
 * @param {Folded} intent
 * @param {Proof | undefined} proof
 * @param {boolean} current
 * @param {boolean} blocked
 * @returns {Standing | undefined}
 */
export function standing(intent, proof, current, blocked) {
    const through = proof?.get(intent.queue);
    if (intent.position !== undefined) {
        if (through === undefined) {
            if (intent.sent || intent.decided)
                return 'withheld';
        }
        else if (through !== null && intent.position <= through)
            return;
    }
    else if (intent.decided && current)
        return;
    else if (intent.sent && through === undefined)
        return 'withheld';
    return blocked ? 'withheld' : intent.decided ? 'decided' : 'open';
}
const byOrder = (/**
 * @param {Folded} a
 * @param {Folded} b
 */
(a, b) => a.order < b.order ? -1 : a.order > b.order ? 1 : 0);
/**
 * @typedef {<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(
  handle: Subscription<V, Slots, Keys>) => Subscription<V, Slots, Keys>} Live
 */
/**
 * @typedef {(args: any, projection: Projection, live: Live) => void} PreviewFn
 */
/**
 * @typedef {{ readonly previews?: Readonly<Record<string, PreviewFn>>; readonly onError?: (error: unknown) => void }} SignalOptions
 */
/**
 * @typedef {Publications & { pending(access: 'arguments'): PendingIntent[]; decodeIntent(intent: PendingIntent): {key: string; args: unknown} | undefined; observeIntents(listener: () => void): () => void }} PreviewSession
 */
/**
 * @param {Layer} layer
 * @param {View} sub
 * @returns {ImageEdits}
 */
function imageEdits(layer, sub) {
    let edits = layer.get(sub);
    if (!edits)
        layer.set(sub, edits = { slots: new Map() });
    return edits;
}
/**
 * @param {Layer} layer
 * @param {Layer} patch
 * @returns {void}
 */
function mergeLayer(layer, patch) {
    for (const [sub, edits] of patch) {
        const combined = imageEdits(layer, sub);
        if (edits.value)
            combined.value = edits.value;
        for (const [slot, next] of edits.slots) {
            const current = slotEdits(combined.slots, slot);
            for (const [hex, row] of next)
                current.set(hex, row);
        }
    }
}
// Runs one preview over `layer` and merges its edits into the views `admit` accepts. Returns the
// views it touched.
/**
 * @param {Preview} preview
 * @param {Layer} layer
 * @param {WeakMap<object, View>} handles
 * @param {(view: View) => boolean} admit
 * @returns {View[]}
 */
function applyProjection(preview, layer, handles, admit) {
    const refuse = (/**
     * @param {string} message
     */
    (message) => new TypeError(message));
    /**
     * @type {Layer}
     */
    const patch = new Map();
    let open = true;
    const find = (/**
     * @param {object} handle
     */
    (handle) => {
        if (!open)
            throw refuse('ProjectionExpired');
        const sub = handles.get(handle);
        if (!sub)
            throw refuse('ForeignSubscription');
        return sub.committed.active ? sub : undefined;
    });
    try {
        preview.project({
            get: (handle, slot, typedKey) => {
                const sub = find(handle);
                if (!sub)
                    return undefined;
                const hex = key(sub.codec.key(slot, typedKey));
                for (const pending of [patch, layer]) {
                    const entries = pending.get(sub)?.slots.get(slot);
                    if (entries?.has(hex))
                        return (/**
                         * @type {never}
                         */
                        (entries.get(hex)?.decoded));
                }
                return (/**
                 * @type {never}
                 */
                (sub.committed.image?.slots.get(slot)?.entries.get(hex)?.decoded));
            },
            put: (handle, slot, typedKey, row) => {
                const sub = find(handle);
                if (!sub)
                    return;
                const encoded = sub.codec.key(slot, typedKey);
                if (!sub.codec.encodeRow)
                    throw refuse('ProjectionRowEncoderRequired');
                const { raw, decoded } = sub.codec.encodeRow(slot, encoded, row);
                slotEdits(imageEdits(patch, sub).slots, slot).set(key(encoded), { raw, decoded: freezeDecoded(decoded) });
            },
            delete: (handle, slot, typedKey) => {
                const sub = find(handle);
                if (!sub)
                    return;
                const hex = key(sub.codec.key(slot, typedKey));
                slotEdits(imageEdits(patch, sub).slots, slot).set(hex, undefined);
            },
            value: (handle, value) => {
                const sub = find(handle);
                if (!sub)
                    return;
                if (!sub.codec.encodeValue)
                    throw refuse('ProjectionValueEncoderRequired');
                const raw = sub.codec.encodeValue(value).slice();
                imageEdits(patch, sub).value = { raw, decoded: freezeDecoded(sub.codec.value(raw)) };
            },
        });
    }
    finally {
        open = false;
    }
    const touched = [...patch.keys()];
    for (const view of touched)
        if (!admit(view))
            patch.delete(view);
    mergeLayer(layer, patch);
    return touched;
}
/**
 * @typedef {ImageState & {
  committed: NonNullable<ReturnType<typeof subscriptionReader>>['state'];
  codec: Sub['codec'];
  active: boolean;
  handle: number;
  want?: Want;
  args?: Uint8Array;
  signal?: object;
  notify(change: ImageChange): void;
}} View
 */
/**
 * @param {View} view
 * @param {ImageEdits} [previous]
 * @param {ImageEdits} [next]
 * @returns {ImageChange | undefined}
 */
function reconcile(view, previous, next, replaced = false) {
    const { image, committed: { image: committed } } = view;
    if (!committed) {
        view.image = undefined;
        if (image)
            return invalidation;
        return;
    }
    const value = next?.value ?? committed.value;
    /**
     * @type {ImageEdits}
     */
    const edits = { slots: new Map() };
    const slots = new Set([...image?.slots.keys() ?? [], ...committed.slots.keys(), ...previous?.slots.keys() ?? [], ...next?.slots.keys() ?? []]);
    for (const slot of slots) {
        const base = committed.slots.get(slot)?.entries;
        const prior = image?.slots.get(slot)?.entries;
        const pending = next?.slots.get(slot);
        const keys = new Set([...prior?.keys() ?? [], ...base?.keys() ?? [], ...pending?.keys() ?? []]);
        for (const hex of keys) {
            const after = pending?.has(hex) ? pending.get(hex) : base?.get(hex);
            if (!sameImageValue(prior?.get(hex), after))
                slotEdits(edits.slots, slot).set(hex, after);
        }
    }
    const changedValue = !sameImageValue(image?.value, value);
    /**
     * @type {RowChange<ImageSlots>[]}
     */
    const rows = [];
    view.image = image ?? { value, slots: new Map() };
    if (changedValue)
        edits.value = value;
    applyImage(view.image, edits, rows);
    if (!changedValue && rows.length === 0)
        return;
    return Object.freeze({ replaced,
        ...(changedValue && { value: Object.freeze({ ...(image && { old: image.value.decoded }), new: value.decoded }) }),
        rows: Object.freeze(rows) });
}
const intentKey = (/**
 * @param {Uint8Array} bytes
 */
(bytes) => bytes.reduce((n, byte) => n << 8n | BigInt(byte), 0n));
/** Session adapter. A tracked reader exposes projections while its source reader stays committed.
 * Every unsettled stored intent of an entry in `options.previews`, submitted here or restored from
 * storage, is projected in submission order; any other intent shows only as pending. */
/**
 * @param {PreviewSession} session
 * @param {SignalOptions} [arg1]
 */
export function signals(session, { previews: registry = {}, onError } = {}) {
    const views = (/**
     * @type {Map<number, View>}
     */
    (new Map()));
    const handles = (/**
     * @type {WeakMap<object, View>}
     */
    (new WeakMap()));
    const previews = (/**
     * @type {Map<bigint, Preview>}
     */
    (new Map()));
    // Intents whose preview threw or whose arguments did not decode: they show only as pending.
    const dropped = (/**
     * @type {Set<bigint>}
     */
    (new Set()));
    /**
     * @type {Layer}
     */
    let layer = new Map();
    /**
     * @type {Live}
     */
    const live = handle => {
        if (handles.has(handle))
            return handle;
        const source = subscriptionReader(handle)?.state;
        for (const view of views.values()) {
            if (view.signal && source?.want && view.want && view.args && source.args && equal(view.want.identity, source.want.identity) &&
                view.want.args_fp === source.want.args_fp && view.want.result_fp === source.want.result_fp && equal(view.args, source.args)) {
                handle.unsubscribe();
                return (/**
                 * @type {typeof handle}
                 */
                (view.signal));
            }
        }
        // Inside a running projection: the new view joins this refresh.
        return attach(handle, () => { });
    };
    // Projects each unsettled stored intent of a registered entry from the session's `pending`.
    /**
     * @returns {void}
     */
    function collect() {
        const unsettled = (/**
         * @type {Set<bigint>}
         */
        (new Set()));
        for (const intent of session.pending('arguments')) {
            if (intent.queue.length === 0 || intent.phase.tag === 'Retained')
                continue;
            const id = intentKey(intent.intent);
            unsettled.add(id);
            const known = previews.get(id), { phase } = intent;
            if (known) {
                if (phase.tag === 'Persisted' || phase.tag === 'Sent')
                    known.position = phase.value;
                known.sent ||= phase.tag === 'Sent' || phase.tag === 'Preparing';
                continue;
            }
            if (dropped.has(id))
                continue;
            let decoded;
            try {
                decoded = session.decodeIntent(intent);
            }
            catch (error) {
                dropped.add(id);
                onError?.(error);
                continue;
            }
            const preview = decoded && Object.hasOwn(registry, decoded.key) ? registry[decoded.key] : undefined;
            if (!preview) {
                dropped.add(id);
                continue;
            }
            const { args } = (/**
             * @type {{ key: string; args: unknown; }}
             */
            (decoded));
            previews.set(id, { id, project: projection => preview(args, projection, live), order: intent.order,
                queue: intentKey(intent.queue), sent: phase.tag === 'Sent' || phase.tag === 'Preparing', decided: false,
                ...((phase.tag === 'Persisted' || phase.tag === 'Sent') && { position: phase.value }) });
        }
        for (const [id, preview] of previews)
            if (!preview.decided && !unsettled.has(id))
                previews.delete(id);
        for (const id of dropped)
            if (!unsettled.has(id))
                dropped.delete(id);
    }
    /**
     * @param {Publication} [unit]
     */
    function refresh(unit) {
        collect();
        /**
         * @type {Layer}
         */
        const next = new Map();
        const blocked = (/**
         * @type {Set<View>}
         */
        (new Set()));
        for (const preview of [...previews.values()].sort(byOrder)) {
            let owed = false;
            const admit = (/**
             * @param {View} view
             */
            (view) => {
                const { image, restored, proof, due } = view.committed, current = !!image && !restored;
                const s = standing(preview, current ? proof : undefined, current && !due, blocked.has(view));
                if (s === 'withheld')
                    blocked.add(view);
                if (s !== undefined && view.committed.active)
                    owed = true;
                return s === 'open' || s === 'decided';
            });
            /**
             * @type {View[]}
             */
            let touched;
            try {
                touched = applyProjection(preview, next, handles, admit);
            }
            catch (error) {
                previews.delete(preview.id);
                dropped.add(preview.id);
                onError?.(error);
                continue;
            }
            // A delivered success stays projected until every image it touches includes it.
            if (preview.decided && (!owed || touched.length === 0))
                previews.delete(preview.id);
        }
        /**
         * @type {{view: View; change: ImageChange}[]}
         */
        const notifications = [];
        for (const [id, view] of views) {
            view.active = view.committed.active;
            const replaced = unit?.tag === 'Batch' && unit.content.some(row => row.handle === id && row.change.replaced);
            const change = reconcile(view, layer.get(view), next.get(view), replaced);
            if (change)
                notifications.push({ view, change });
            if (!view.active)
                views.delete(id);
        }
        layer = next;
        for (const { view, change } of notifications)
            view.notify(change);
    }
    const stop = session.observe(unit => {
        if (unit.tag !== 'Room' && unit.tag !== 'Latest' && unit.fates.length > 0) {
            // A failed intent is still listed, as `Retained`; a succeeded one is not.
            const retained = new Set(session.pending('arguments').filter(intent => intent.phase.tag === 'Retained')
                .map(intent => intentKey(intent.intent)));
            for (const fate of unit.fates) {
                const preview = previews.get(fate.intent);
                if (!preview)
                    continue;
                if (fate.outcome.tag === 'Returned' && !retained.has(fate.intent)) {
                    preview.decided = true;
                    const at = fatePositions.get(fate);
                    if (at !== undefined)
                        preview.position = at;
                }
                else
                    previews.delete(fate.intent);
            }
        }
        if ((unit.tag === 'Gap' && unit.scopeChanged) || (unit.tag === 'Ended' && unit.handle === undefined)) {
            previews.clear();
            dropped.clear();
        }
        refresh(unit);
    });
    const stopIntents = session.observeIntents(() => refresh());
    /**
     * @template V
     * @template {object} Slots
     * @template {Record<keyof Slots, unknown>} Keys
     * @param {Subscription<V, Slots, Keys>} sub
     * @param {(signal: Subscription<V, Slots, Keys>, change: Change<V, Slots>) => void} receive
     * @returns {Subscription<V, Slots, Keys>}
     */
    function attach(sub, receive) {
        const reader = subscriptionReader(sub);
        if (!reader || views.has(sub.id))
            throw new TypeError('Expected a new session subscription');
        /**
         * @type {View}
         */
        const view = { committed: reader.state, codec: reader.codec, active: true, handle: sub.id,
            want: reader.state.want, args: reader.state.args,
            // A projection over a restored image is not current either.
            get restored() { return reader.state.restored; }, notify: change => receive(signal, (/**
             * @type {Change<V, Slots>}
             */
            (change))) };
        const signal = (/**
         * @type {typeof subscriptionHandle<V, Slots, Keys>}
         */
        (subscriptionHandle))(view, reader.codec, () => {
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
        /**
         * @template V
         * @template {object} Slots
         * @template {Record<keyof Slots, unknown>} Keys
         * @param {Subscription<V, Slots, Keys>} sub
         * @param {(signal: Subscription<V, Slots, Keys>, change: Change<V, Slots>) => void} receive
         * @returns {Subscription<V, Slots, Keys>}
         */
        track(sub, receive) {
            const signal = attach(sub, receive);
            refresh();
            return signal;
        },
        close() { stop(); stopIntents(); previews.clear(); dropped.clear(); refresh(); },
    };
}
