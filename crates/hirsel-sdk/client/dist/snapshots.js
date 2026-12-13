/**
 * @import {Image, Sub} from './image.js'
 */
/**
 * @import {Authority} from './kept.js'
 */
import { KeptImages } from './kept.js';
/**
 * @import {Caller, Snapshot, Storage} from './persistence.js'
 */
import { decodeSnapshot, encodeSnapshot, imageKey, sameCaller } from './persistence.js';
// The client's image snapshots (CLIENT-SPEC §6 "Image snapshot"): a handle's committed image is
// written after the publication that changed it, read back when a new handle subscribes, and all
// are deleted before another principal's data is exposed. Writes and deletions run in one chain
// apart from the session's work, so no publication waits for a snapshot, and a deletion runs after
// every write that started before it.
export class Snapshots {
    storage;
    bytesMax;
    caller;
    stored;
    /**
     * @type {Promise<void>}
     */
    chain = Promise.resolve();
    dirty = (/**
     * @type {Set<Sub>}
     */
    (new Set()));
    flushing = false;
    // Counts deletions, so a read that a deletion overtook restores nothing.
    deletions = 0;
    keys = (/**
     * @type {WeakMap<Sub, { caller: Caller; key: Promise<string>; }>}
     */
    (new WeakMap()));
    /**
     * @type {KeptImages}
     */
    kept;
    /**
     * @param {Storage} storage
     * @param {number} bytesMax
     * @param {() => Caller | null} caller
     * @param {(sub: Sub) => boolean} stored
     * @param {() => Authority} authority
     */
    constructor(storage, bytesMax, caller, stored, authority) {
        this.storage = storage;
        this.bytesMax = bytesMax;
        this.caller = caller;
        this.stored = stored;
        this.kept = new KeptImages(storage, bytesMax, authority);
    }
    /**
     * @param {Sub} sub
     * @param {Caller} caller
     * @returns {Promise<string>}
     */
    key(sub, caller) {
        const known = this.keys.get(sub);
        if (known && sameCaller(known.caller, caller))
            return known.key;
        const key = imageKey(caller, sub.want, sub.args);
        this.keys.set(sub, { caller, key });
        return key;
    }
    /** The snapshot of a new handle under the last bound Caller, and a check that it may still be shown. */
    /**
     * @param {Sub} sub
     * @returns {Promise<{snapshot: Snapshot; valid: () => boolean} | undefined>}
     */
    async read(sub) {
        const caller = this.caller(), deletions = this.deletions;
        if (!caller || !this.stored(sub))
            return;
        const key = await this.key(sub, caller);
        const bytes = await this.storage.image(key);
        const snapshot = bytes && decodeSnapshot(bytes, key);
        if (!snapshot)
            return;
        return { snapshot, valid: () => deletions === this.deletions && sameCaller(caller, this.caller()) };
    }
    /** Called after a publication: each handle's image is written once, by the latest write to start. */
    /**
     * @param {Iterable<Sub>} subs
     * @returns {void}
     */
    published(subs) {
        for (const sub of subs)
            if (this.stored(sub))
                this.dirty.add(sub);
        if (this.flushing || this.dirty.size === 0)
            return;
        this.flushing = true;
        this.chain = this.chain.then(() => this.flush());
    }
    /**
     * @returns {Promise<void>}
     */
    async flush() {
        for (const sub of this.dirty) {
            this.dirty.delete(sub);
            const caller = this.caller();
            // A restored image is already the stored one.
            if (!caller || !sub.active || !sub.image || sub.restored)
                continue;
            const snapshot = take(sub.image);
            const key = await this.key(sub, caller);
            // A snapshot is not part of any settlement: a failed write leaves the handle unstored.
            if (snapshot)
                await this.storage.putImage(key, encodeSnapshot(key, snapshot), this.bytesMax).catch(() => { });
        }
        this.flushing = false;
    }
    /** Deletes every snapshot of the installation once the writes already started are done. Kept
     * records become tombstones, and no pin staged before this call can commit after it. */
    /**
     * @returns {Promise<void>}
     */
    clear() {
        this.deletions++;
        this.dirty.clear();
        const revoked = this.kept.revoke();
        const done = this.chain.then(() => revoked).then(() => this.storage.clearImages());
        this.chain = done.catch(() => { });
        return done;
    }
}
/**
 * @param {Image} image
 * @returns {Snapshot | undefined}
 */
function take(image) {
    /**
     * @type {Snapshot['rows'][number][]}
     */
    const rows = [];
    for (const { entries } of image.slots.values()) {
        for (const { raw, row } of entries.values()) {
            if (!row)
                return;
            rows.push({ slot: row.slot, key: row.key, value: raw });
        }
    }
    return { value: image.value.raw, rows };
}
