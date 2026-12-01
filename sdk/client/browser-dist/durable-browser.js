/**
 * @import {ImageIndex, Storage, Installation, InstallationScope, Lease, QueueEdits, StreamEdits} from './persistence.js'
 */
import { admitImage, CorruptState, decodeRecord, decodeState, decodeStored, encodeState, matchesScope, RECOVERY_VERSION, sameCaller } from './persistence.js';
// The three record kinds of the version 3 database. `images` holds the snapshots.
const stores = (/**
 * @type {const}
 */
(['state', 'queue', 'images']));
const intentStores = ['state', 'queue'];
/**
 * @implements {Storage}
 */
export class BrowserStorage {
    name;
    version = RECOVERY_VERSION;
    durability = (/**
     * @type {const}
     */
    ('crash'));
    /**
     * @type {(IDBDatabase) | undefined}
     */
    db;
    constructor(name = 'hirsel') {
        this.name = name;
    }
    /**
     * @param {string} name
     * @param {boolean} wait
     * @returns {Promise<Lease | null>}
     */
    async lock(name, wait) {
        /**
         * @type {(lease: Lease | null) => void}
         */
        let grant = (/**
         * @type {(lease: Lease | null) => void}
         */
        ((/**
         * @type {unknown}
         */
        (undefined))));
        /**
         * @type {(error: unknown) => void}
         */
        let fail = (/**
         * @type {(error: unknown) => void}
         */
        ((/**
         * @type {unknown}
         */
        (undefined))));
        const acquired = (/**
         * @type {Promise<Lease | null>}
         */
        (new Promise((resolve, reject) => { grant = resolve; fail = reject; })));
        /**
         * @type {() => void}
         */
        let release = (/**
         * @type {() => void}
         */
        ((/**
         * @type {unknown}
         */
        (undefined))));
        const held = (/**
         * @type {Promise<void>}
         */
        (new Promise(resolve => { release = resolve; })));
        /**
         * @type {() => void}
         */
        let lost = (/**
         * @type {() => void}
         */
        ((/**
         * @type {unknown}
         */
        (undefined))));
        const ended = (/**
         * @type {Promise<void>}
         */
        (new Promise(resolve => { lost = resolve; })));
        const prefix = this.name === 'hirsel' ? 'hirsel-' : `hirsel-${this.name}-`;
        const completed = navigator.locks.request(prefix + name, { mode: 'exclusive', ifAvailable: !wait }, async (lock) => {
            if (!lock) {
                grant(null);
                return;
            }
            grant({ lost: ended, release: async () => { release(); await completed; } });
            await held;
        });
        void completed.then(lost, error => { fail(error); lost(); });
        return acquired;
    }
    /**
     * @returns {Promise<IDBDatabase>}
     */
    async database() {
        if (this.db)
            return this.db;
        const request = indexedDB.open(this.name, 3);
        const db = await (/**
         * @type {Promise<IDBDatabase>}
         */
        (new Promise((resolve, reject) => {
            request.onupgradeneeded = event => {
                // No record moves from another version: a version 2 database is refused as it stands.
                if (event.oldVersion !== 0) {
                    reject(new Error('Unsupported browser client storage version'));
                    (/**
                     * @type {IDBTransaction}
                     */
                    (request.transaction)).abort();
                    return;
                }
                for (const store of stores)
                    request.result.createObjectStore(store);
            };
            request.onsuccess = () => resolve(request.result);
            // A database of a later version fails the open with VersionError.
            request.onerror = () => reject(request.error?.name === 'VersionError'
                ? new Error('Unsupported browser client storage version') : request.error);
            request.onblocked = () => reject(new Error('IndexedDB blocked'));
        })));
        db.onversionchange = () => { db.close(); this.db = undefined; };
        db.onclose = () => { this.db = undefined; };
        this.db = db;
        return db;
    }
    /**
     * @returns {Promise<Installation | null>}
     */
    async read() {
        const db = await this.database();
        return new Promise((resolve, reject) => {
            const tx = db.transaction(intentStores, 'readonly'), store = tx.objectStore('state'), queue = tx.objectStore('queue');
            const keys = store.getAllKeys(), values = store.getAll();
            const intents = queue.getAllKeys(), stored = queue.getAll();
            tx.oncomplete = () => {
                try {
                    if (keys.result.length === 0) {
                        resolve(null);
                        return;
                    }
                    const header = values.result[keys.result.indexOf('installation')];
                    const directory = values.result[keys.result.indexOf('directory')];
                    if (typeof header !== 'string' || !Array.isArray(directory))
                        throw new CorruptState();
                    const state = decodeState(header);
                    if (state.directory.length !== 0 || Object.keys(state.streams).length !== 0
                        || Object.keys(state.queue).length !== 0)
                        throw new CorruptState();
                    state.directory = directory;
                    const names = new Set(directory);
                    if (names.size !== directory.length)
                        throw new CorruptState();
                    for (const [index, name] of keys.result.entries()) {
                        if (name === 'installation' || name === 'directory')
                            continue;
                        const record = values.result[index];
                        if (typeof name !== 'string' || !names.has(name) || typeof record !== 'string')
                            throw new CorruptState();
                        state.streams[name] = decodeRecord(record, name);
                    }
                    for (const [index, key] of intents.result.entries()) {
                        const record = stored.result[index];
                        if (typeof key !== 'string' || typeof record !== 'string')
                            throw new CorruptState();
                        state.queue[key] = decodeStored(record, key);
                    }
                    resolve(state);
                }
                catch (error) {
                    reject(error);
                }
            };
            tx.onabort = () => reject(tx.error ?? new Error('IndexedDB read aborted'));
        });
    }
    /**
     * @param {Installation} state
     * @returns {Promise<void>}
     */
    async write(state) {
        const db = await this.database();
        await (/**
         * @type {Promise<void>}
         */
        (new Promise((resolve, reject) => {
            const tx = db.transaction(intentStores, 'readwrite', { durability: 'strict' });
            const store = tx.objectStore('state'), queue = tx.objectStore('queue');
            store.clear();
            queue.clear();
            store.put(encodeState({ ...state, directory: [], streams: {}, queue: {} }), 'installation');
            store.put(state.directory, 'directory');
            for (const [name, record] of Object.entries(state.streams))
                store.put(encodeState(record), name);
            for (const [key, record] of Object.entries(state.queue))
                queue.put(encodeState(record), key);
            tx.oncomplete = () => resolve();
            tx.onabort = () => reject(tx.error ?? new Error('IndexedDB commit aborted'));
        })));
    }
    // The stream records and the stored intents of a bind or a settlement commit in one strict
    // transaction over both object stores.
    /**
     * @param {InstallationScope} scope
     * @param {StreamEdits} streams
     * @param {QueueEdits} intents
     * @returns {Promise<boolean>}
     */
    async patch(scope, streams, intents) {
        const db = await this.database();
        return new Promise((resolve, reject) => {
            const tx = db.transaction(intentStores, 'readwrite', { durability: 'strict' });
            const store = tx.objectStore('state'), queue = tx.objectStore('queue');
            const header = store.get('installation');
            const edits = Object.entries(streams).map(([name, record]) => ({ name, record, prior: store.get(name) }));
            let remaining = edits.length + 1, committed = false;
            const finish = () => {
                if (--remaining !== 0)
                    return;
                try {
                    if (typeof header.result !== 'string' || !matchesScope(decodeState(header.result), scope))
                        return;
                    if (!edits.every(({ name, record, prior }) => typeof prior.result === 'string' && sameCaller(decodeRecord(prior.result, name).caller, record.caller)))
                        return;
                    for (const { name, record } of edits)
                        store.put(encodeState(record), name);
                    for (const [key, record] of Object.entries(intents)) {
                        if (record === null)
                            queue.delete(key);
                        else
                            queue.put(encodeState(record), key);
                    }
                    committed = true;
                }
                catch (error) {
                    reject(error);
                    tx.abort();
                }
            };
            header.onsuccess = finish;
            for (const { prior } of edits)
                prior.onsuccess = finish;
            tx.oncomplete = () => resolve(committed);
            tx.onabort = () => reject(tx.error ?? new Error('IndexedDB commit aborted'));
        });
    }
    /**
     * @param {string} key
     * @returns {Promise<Uint8Array | null>}
     */
    async image(key) {
        const db = await this.database();
        return new Promise((resolve, reject) => {
            const tx = db.transaction(['images'], 'readonly'), request = tx.objectStore('images').get(key);
            tx.oncomplete = () => resolve(request.result instanceof Uint8Array ? request.result : null);
            tx.onabort = () => reject(tx.error ?? new Error('IndexedDB read aborted'));
        });
    }
    // A snapshot is not part of any settlement, so its write takes the default durability. The
    // `index` record holds each snapshot's size and store order; an unreadable one drops them all.
    /**
     * @param {string} key
     * @param {Uint8Array} snapshot
     * @param {number} bytesMax
     * @returns {Promise<void>}
     */
    async putImage(key, snapshot, bytesMax) {
        const db = await this.database();
        await (/**
         * @type {Promise<void>}
         */
        (new Promise((resolve, reject) => {
            const tx = db.transaction(['images'], 'readwrite'), store = tx.objectStore('images');
            const read = store.get('index');
            read.onsuccess = () => {
                let index = (/**
                 * @type {ImageIndex}
                 */
                (read.result));
                if (!validIndex(index)) {
                    store.clear();
                    index = { seq: 0, entries: {} };
                }
                const admitted = admitImage(index, key, snapshot.length, bytesMax);
                for (const name of admitted.evict)
                    store.delete(name);
                if (admitted.store)
                    store.put(snapshot, key);
                store.put(index, 'index');
            };
            tx.oncomplete = () => resolve();
            tx.onabort = () => reject(tx.error ?? new Error('IndexedDB commit aborted'));
        })));
    }
    /**
     * @returns {Promise<void>}
     */
    async clearImages() {
        const db = await this.database();
        await (/**
         * @type {Promise<void>}
         */
        (new Promise((resolve, reject) => {
            const tx = db.transaction(['images'], 'readwrite', { durability: 'strict' });
            tx.objectStore('images').clear();
            tx.oncomplete = () => resolve();
            tx.onabort = () => reject(tx.error ?? new Error('IndexedDB commit aborted'));
        })));
    }
    /**
     * @returns {void}
     */
    close() { this.db?.close(); this.db = undefined; }
}
const validIndex = (/**
 * @param {ImageIndex | undefined} index
 * @returns {index is ImageIndex}
 */
(index) => !!index && typeof index === 'object' && Number.isSafeInteger(index.seq) && !!index.entries
    && typeof index.entries === 'object' && Object.entries(index.entries).every(([key, entry]) => key !== 'index'
    && Array.isArray(entry) && entry.length === 2 && entry.every(Number.isSafeInteger)));
