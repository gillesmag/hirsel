import { equal } from './bindings.js';
export { equal } from './bindings.js';
export const key = (b) => Array.from(b, n => n.toString(16).padStart(2, '0')).join('');
// Groups apply in wire order. A Complete discards the value and rows that earlier groups
// of its sub carried and keeps their events; a later Delta's rows follow the earlier rows.
export function foldGroups(groups) {
    const steps = new Map();
    for (const group of groups) {
        const sub = group.values[0];
        const prior = steps.get(sub);
        if (group.tag === 'Complete') {
            steps.set(sub, { sub, first: !prior || prior.first, replaced: true, value: group.values[1],
                rows: group.values[2], events: prior?.events ?? [] });
            continue;
        }
        const [, value, rows, events] = group.values;
        const bytes = value.tag === 'Some' ? value.value : undefined;
        if (!prior)
            steps.set(sub, { sub, first: false, replaced: false, value: bytes, rows, events });
        else
            steps.set(sub, { ...prior, value: bytes ?? prior.value, rows: [...prior.rows, ...rows],
                events: [...prior.events, ...events] });
    }
    return steps;
}
export const rawSubscription = {
    value: bytes => bytes.slice(),
    slot: slot => slot,
    row: row => ({ ...row, key: row.key.slice(), value: row.value.tag === 'Some'
            ? { tag: 'Some', value: row.value.value.slice() } : { tag: 'None' } }),
    key: (_slot, bytes) => bytes,
    encodeValue: bytes => bytes,
    encodeRow: (slot, key, row) => {
        if (row.slot !== slot || !equal(row.key, key) || row.value.tag !== 'Some')
            throw new TypeError('Invalid projection row');
        const raw = row.value.value.slice();
        return { raw, decoded: rawSubscription.row({ slot, key, value: { tag: 'Some', value: raw } }) };
    },
};
export function freezeDecoded(value) {
    if (value !== null && typeof value === 'object'
        && (Array.isArray(value) || Object.getPrototypeOf(value) === Object.prototype
            || Object.getPrototypeOf(value) === null)) {
        for (const child of Object.values(value))
            freezeDecoded(child);
        Object.freeze(value);
    }
    return value;
}
export function stageImageValue(codec, image, group, replaced, bytes) {
    const value = bytes !== undefined && (!image || !equal(image.value.raw, bytes))
        ? { raw: bytes, decoded: freezeDecoded(codec.value(bytes)) } : undefined;
    const slots = new Map();
    const prefix = codec.keyPrefixBytes ?? 0;
    for (const row of group.rows) {
        const slot = codec.slot(row.slot);
        if (row.key.length < prefix)
            throw new TypeError('Truncated row key');
        const hex = key(row.key.subarray(prefix));
        const before = image?.slots.get(slot)?.entries.get(hex);
        const raw = row.value.tag === 'Some' ? row.value.value : undefined;
        const after = raw && before && equal(before.raw, raw) ? before
            : raw ? { raw, decoded: freezeDecoded(codec.row(row)) } : undefined;
        if (raw === undefined)
            codec.row(row);
        const edits = slotEdits(slots, slot);
        if (before !== after || (replaced && after))
            edits.set(hex, after);
        else
            edits.delete(hex);
    }
    if (replaced && image) {
        for (const [slot, prior] of image.slots) {
            const edits = slotEdits(slots, slot);
            for (const hex of prior.entries.keys()) {
                if (!edits.has(hex))
                    edits.set(hex, undefined);
            }
            for (const [hex, after] of edits) {
                if (prior.entries.get(hex) === after)
                    edits.delete(hex);
            }
        }
    }
    return { id: group.sub, replaced, value, slots };
}
export function applyImage(image, { value, slots }, rows) {
    for (const [slot, edits] of slots) {
        if (edits.size === 0)
            continue;
        const target = image.slots.get(slot) ?? { entries: new Map() };
        for (const [hex, after] of edits) {
            const before = rows && target.entries.get(hex);
            if (after)
                target.entries.set(hex, after);
            else
                target.entries.delete(hex);
            rows?.push(Object.freeze({ slot, key: hex,
                ...(before && { old: before.decoded }), ...(after && { new: after.decoded }) }));
        }
        target.map = target.rows = undefined;
        image.slots.set(slot, target);
    }
    if (value)
        image.value = value;
}
export const sameImageValue = (a, b) => a === b || (a !== undefined && b !== undefined && equal(a.raw, b.raw));
export function slotEdits(slots, slot) {
    let edits = slots.get(slot);
    if (!edits)
        slots.set(slot, edits = new Map());
    return edits;
}
export function commitImage(state, edit) {
    const prior = state.image?.value;
    const value = edit.value && Object.freeze({ ...(prior && { old: prior.decoded }), new: edit.value.decoded });
    const rows = [];
    state.image ??= { value: edit.value, slots: new Map() };
    applyImage(state.image, edit, rows);
    return Object.freeze({ replaced: edit.replaced, ...(value && { value }), rows: Object.freeze(rows) });
}
const emptyRows = Object.freeze([]);
const emptyMap = new Map();
export const invalidation = Object.freeze({ invalidated: true, replaced: false, rows: emptyRows });
const readers = new WeakMap();
export function subscriptionReader(handle) { return readers.get(handle); }
export function subscriptionHandle(sub, codec, unsubscribe) {
    const access = (read) => {
        if (!sub.active)
            return { tag: 'Ended' };
        if (!sub.image)
            return { tag: 'Pending' };
        return { tag: 'Ready', value: read(sub.image) };
    };
    const handle = {
        id: sub.handle ?? 0,
        value: () => access(image => image.value.decoded),
        rows: slot => access(image => {
            const current = image.slots.get(slot);
            if (!current)
                return emptyRows;
            current.rows ??= Object.freeze(Array.from(current.entries.values(), entry => entry.decoded));
            return current.rows;
        }),
        map: slot => access(image => {
            const current = image.slots.get(slot);
            if (!current)
                return emptyMap;
            current.map ??= new Map(Array.from(current.entries, ([hex, entry]) => [hex, entry.decoded]));
            return current.map;
        }),
        get: (slot, typedKey) => access(image => {
            const current = image.slots.get(slot);
            if (!current)
                return undefined;
            const hex = key(codec.key(slot, typedKey));
            return current.entries.get(hex)?.decoded;
        }),
        current: () => sub.active && sub.image !== undefined,
        unsubscribe,
    };
    readers.set(handle, { state: sub, codec });
    return handle;
}
