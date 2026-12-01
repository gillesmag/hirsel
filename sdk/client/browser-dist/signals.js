/**
 * @import {Change, Frozen, ImageChange, ImageEdits, ImageSlots, ImageState, RowChange, Sub, Subscription} from './image.js'
 */
import { applyImage, freezeDecoded, invalidation, key, sameImageValue, slotEdits, subscriptionHandle, subscriptionReader } from './image.js';
/**
 * @import {PendingCall, Publication, Publications} from './publication.js'
 */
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
 * @typedef {{
  project?: (projection: Projection) => void;
  domainError?: () => boolean;
  touches: Set<View>;
  last: Layer;
}} Preview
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
/**
 * @param {Preview} preview
 * @param {Layer} layer
 * @param {WeakMap<object, View>} handles
 * @returns {void}
 */
function applyProjection(preview, layer, handles) {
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
        (/**
         * @type {(projection: Projection) => void}
         */
        (preview.project))({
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
    preview.touches = new Set([...preview.touches].filter(sub => sub.committed.active && !sub.committed.image));
    for (const sub of patch.keys())
        preview.touches.add(sub);
    preview.last = patch;
    mergeLayer(layer, patch);
}
/**
 * @typedef {ImageState & {
  committed: NonNullable<ReturnType<typeof subscriptionReader>>['state'];
  codec: Sub['codec'];
  active: boolean;
  handle: number;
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
/** Session adapter. A tracked reader exposes projections while its source reader stays committed. */
/**
 * @param {Publications} session
 * @param {(error: unknown) => void} [onError]
 */
export function signals(session, onError) {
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
    /**
     * @type {Layer}
     */
    let layer = new Map();
    /**
     * @param {Publication} [unit]
     */
    function refresh(unit) {
        /**
         * @type {Layer}
         */
        const next = new Map();
        const inOrder = [...previews].sort(([a], [b]) => a < b ? -1 : a === b ? 0 : 1);
        for (const [id, preview] of inOrder) {
            if (!preview.project) {
                if ([...preview.touches].every(view => !view.active || view.committed.image))
                    previews.delete(id);
                else
                    mergeLayer(next, preview.last);
            }
            else {
                try {
                    applyProjection(preview, next, handles);
                }
                catch (error) {
                    previews.delete(id);
                    onError?.(error);
                }
            }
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
        if (unit.tag !== 'Room') {
            for (const fate of unit.fates) {
                const preview = previews.get(fate.intent);
                if (!preview)
                    continue;
                if (fate.outcome.tag === 'Returned' && !preview.domainError?.()) {
                    // The committed call is gone. Only the reconciliation edits and touched handles survive.
                    previews.set(fate.intent, { touches: preview.touches, last: preview.last });
                }
                else
                    previews.delete(fate.intent);
            }
        }
        if ((unit.tag === 'Gap' && unit.scopeChanged) || (unit.tag === 'Ended' && unit.handle === undefined))
            previews.clear();
        refresh(unit);
    });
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
            const reader = subscriptionReader(sub);
            if (!reader || views.has(sub.id))
                throw new TypeError('Expected a new session subscription');
            // A projection over a restored image is not current either.
            /**
             * @type {View}
             */
            const view = { committed: reader.state, codec: reader.codec, active: true, handle: sub.id,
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
            views.set(sub.id, view);
            handles.set(signal, view);
            handles.set(sub, view);
            refresh();
            return signal;
        },
        /**
         * @template T
         * @param {PendingCall<T>} call
         * @param {(projection: Projection) => void} project
         * @returns {PendingCall<T>}
         */
        preview(call, project) {
            if (previews.has(call.intent))
                throw new TypeError('Intent already has a projection');
            previews.set(call.intent, { project, domainError: call.domainError, touches: new Set(), last: new Map() });
            refresh();
            void call.catch(() => { if (previews.delete(call.intent))
                refresh(); });
            return call;
        },
        close() { stop(); previews.clear(); refresh(); },
    };
}
