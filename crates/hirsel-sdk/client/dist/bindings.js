/**
 * @import {Want} from './protocol/frame.js'
 */
/**
 * @param {Uint8Array} a
 * @param {Uint8Array} b
 * @returns {boolean}
 */
export function equal(a, b) {
    if (a === b)
        return true;
    const len = a.length;
    if (len !== b.length)
        return false;
    if (len === 0)
        return true;
    if (a[0] !== b[0] || a[len - 1] !== b[len - 1])
        return false;
    let i = 1;
    const end = len - 4;
    for (; i <= end; i += 4) {
        if (a[i] !== b[i] || a[i + 1] !== b[i + 1] || a[i + 2] !== b[i + 2] || a[i + 3] !== b[i + 3])
            return false;
    }
    for (; i < len - 1; i++)
        if (a[i] !== b[i])
            return false;
    return true;
}
export const copyWant = (/**
 * @param {Want} w
 * @returns {Want}
 */
(w) => ({ identity: new Uint8Array(w.identity), args_fp: w.args_fp, result_fp: w.result_fp,
    recovery: w.recovery.tag === 'Some' ? { tag: 'Some', value: { tag: w.recovery.value.tag } } : { tag: 'None' } }));
/**
 * @param {Want} entry
 * @param {Want} want
 * @returns {boolean}
 */
function matchesWant(entry, want) {
    return entry.result_fp === want.result_fp && (entry.recovery.tag === 'None'
        ? want.recovery.tag === 'None'
        : want.recovery.tag === 'Some' && entry.recovery.value.tag === want.recovery.value.tag)
        && equal(entry.identity, want.identity);
}
/**
 * @param {readonly Want[]} wants
 */
export function indexWants(wants) {
    const byArgs = (/**
     * @type {Map<bigint, number | number[]>}
     */
    (new Map()));
    for (let slot = 0; slot < wants.length; slot++) {
        const fp = wants[slot].args_fp;
        const existing = byArgs.get(fp);
        if (existing === undefined)
            byArgs.set(fp, slot);
        else if (typeof existing === 'number')
            byArgs.set(fp, [existing, slot]);
        else
            existing.push(slot);
    }
    let lastSlot = -1;
    /**
     * @type {Want | undefined}
     */
    let lastEntry;
    // Different entries can have the same argument and result types.
    return (/**
     * @param {Want} want
     * @returns {number | undefined}
     */
    (want) => {
        if (lastEntry !== undefined && lastEntry.args_fp === want.args_fp && matchesWant(lastEntry, want)) {
            return lastSlot;
        }
        const found = byArgs.get(want.args_fp);
        if (found === undefined)
            return undefined;
        if (typeof found === 'number') {
            const entry = wants[found];
            if (matchesWant(entry, want)) {
                lastSlot = found;
                lastEntry = entry;
                return found;
            }
            return undefined;
        }
        for (let i = 0; i < found.length; i++) {
            const slot = found[i], entry = wants[slot];
            if (matchesWant(entry, want)) {
                lastSlot = slot;
                lastEntry = entry;
                return slot;
            }
        }
    });
}
/**
 * @typedef {ReturnType<typeof indexWants>} FindWant
 */
// Resolves the caller's own want objects by reference before the copied index.
/**
 * @param {readonly Want[]} originals
 * @param {FindWant} find
 * @returns {FindWant}
 */
export function aliasWants(originals, find) {
    const slots = (/**
     * @type {Map<Want, number>}
     */
    (new Map()));
    for (let slot = 0; slot < originals.length; slot++)
        if (!slots.has(originals[slot]))
            slots.set(originals[slot], slot);
    const identities = originals.map(want => want.identity), fingerprints = originals.map(want => want.args_fp);
    const results = originals.map(want => want.result_fp), recoveries = originals.map(recoveryOf);
    return (/**
     * @param {Want} want
     * @returns {number | undefined}
     */
    (want) => {
        const slot = slots.get(want);
        if (slot !== undefined && want.identity === identities[slot] && want.args_fp === fingerprints[slot] &&
            want.result_fp === results[slot] && recoveryOf(want) === recoveries[slot])
            return slot;
        return find(want);
    });
}
/**
 * @param {Want} want
 * @returns {string | undefined}
 */
function recoveryOf(want) {
    return want.recovery.tag === 'Some' ? want.recovery.value.tag : undefined;
}
