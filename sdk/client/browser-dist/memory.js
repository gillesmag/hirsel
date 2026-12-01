/**
 * @import {Installation, InstallationScope, Lease, QueueEdits, Storage, StreamEdits} from './persistence.js'
 */
import { applyQueue, matchesRecords, matchesScope, RECOVERY_VERSION } from './persistence.js';
/**
 * @typedef {{ held: boolean; queue: Array<() => void> }} LockCell
 */
/**
 * @implements {Storage}
 */
export class MemoryStorage {
    version = RECOVERY_VERSION;
    /**
     * @type {Installation | null}
     */
    installation = null;
    locks = (/**
     * @type {Map<string, LockCell>}
     */
    (new Map()));
    /**
     * @param {string} name
     * @param {boolean} wait
     * @returns {Promise<Lease | null>}
     */
    async lock(name, wait) {
        const existing = this.locks.get(name);
        const cell = existing ?? { held: false, queue: [] };
        if (!existing)
            this.locks.set(name, cell);
        if (!cell.held) {
            cell.held = true;
            return this.lease(name, cell);
        }
        if (!wait)
            return null;
        return new Promise(resolve => cell.queue.push(() => resolve(this.lease(name, cell))));
    }
    /**
     * @param {string} name
     * @param {LockCell} cell
     * @returns {Lease}
     */
    lease(name, cell) {
        /**
         * @type {() => void}
         */
        let end = (/**
         * @type {() => void}
         */
        ((/**
         * @type {unknown}
         */
        (undefined))));
        const lost = (/**
         * @type {Promise<void>}
         */
        (new Promise(resolve => { end = resolve; })));
        let released = false;
        return {
            lost,
            release: async () => {
                if (released)
                    return;
                released = true;
                end();
                const next = cell.queue.shift();
                if (next)
                    next();
                else {
                    cell.held = false;
                    this.locks.delete(name);
                }
            },
        };
    }
    /**
     * @returns {Promise<Installation | null>}
     */
    async read() {
        return structuredClone(this.installation);
    }
    /**
     * @param {Installation} state
     * @returns {Promise<void>}
     */
    async write(state) {
        this.installation = structuredClone(state);
    }
    /**
     * @param {InstallationScope} scope
     * @param {StreamEdits} streams
     * @param {QueueEdits} queue
     * @returns {Promise<boolean>}
     */
    async patch(scope, streams, queue) {
        const state = this.installation;
        if (!state || !matchesScope(state, scope) || !matchesRecords(state, streams))
            return false;
        for (const [name, record] of Object.entries(streams)) {
            state.streams[name] = { ...record, ...(record.pending && { pending: { ...record.pending } }) };
        }
        applyQueue(state.queue, structuredClone(queue));
        return true;
    }
}
