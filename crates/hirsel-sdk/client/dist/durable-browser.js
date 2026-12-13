/**
 * @import {ImageIndex, Storage, Installation, InstallationScope, Lease, QueueEdits, StreamEdits} from './persistence.js'
 */
import { admitImage, CorruptState, decodeRecord, decodeState, decodeStored, encodeState, matchesScope, RECOVERY_VERSION, sameCaller } from './persistence.js';
import { StorageVersion } from './client-api.js';
// The IndexedDB version of this client's database, which holds the three record kinds.
// `images` holds the snapshots.
export const BROWSER_STORAGE_VERSION = 3;
const stores = (/**
 * @type {const}
 */
(['state', 'queue', 'images']));
const intentStores = ['state', 'queue'];
// The database at this client's version, or the version of a stored database it refuses.
/**
 * @param {string} name
 * @returns {Promise<IDBDatabase | number>}
 */
function open(name) {
    const request = indexedDB.open(name, BROWSER_STORAGE_VERSION);
    return new Promise((resolve, reject) => {
        /**
         * @type {number | undefined}
         */
        let refused;
        request.onupgradeneeded = event => {
            if (event.oldVersion === 0) {
                for (const store of stores)
                    request.result.createObjectStore(store);
                return;
            }
            refused = event.oldVersion;
            (/**
             * @type {IDBTransaction}
             */
            (request.transaction)).abort();
        };
        request.onsuccess = () => resolve(request.result);
        request.onerror = () => {
            if (refused !== undefined)
                resolve(refused);
            // A database of a later version fails the open with VersionError, which names no version.
            else if (request.error?.name === 'VersionError')
                resolve(storedVersion(name));
            else
                reject(request.error);
        };
        // Another tab holds an earlier version open and does not close it.
        request.onblocked = event => reject(new StorageVersion(event.oldVersion, BROWSER_STORAGE_VERSION));
    });
}
/**
 * @param {string} name
 * @returns {Promise<number>}
 */
function storedVersion(name) {
    const request = indexedDB.open(name);
    return new Promise((resolve, reject) => {
        request.onsuccess = () => { request.result.close(); resolve(request.result.version); };
        request.onerror = () => reject(request.error);
    });
}
// Deletes the database of `name` with every pending intent, retained failure and image it holds,
// whatever its version. Only the host calls this; opening never deletes a database.
/**
 * @returns {Promise<void>}
 */
export function eraseBrowserStorage(name = 'hirsel') {
    const request = indexedDB.deleteDatabase(name);
    return new Promise((resolve, reject) => {
        request.onsuccess = () => resolve();
        request.onerror = () => reject(request.error);
        request.onblocked = () => reject(new Error('another tab holds the client database open'));
    });
}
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
        // A database of another version is refused before any write and left as it is.
        const opened = await open(this.name);
        if (typeof opened === 'number')
            throw new StorageVersion(opened, BROWSER_STORAGE_VERSION);
        opened.onversionchange = () => { opened.close(); this.db = undefined; };
        opened.onclose = () => { this.db = undefined; };
        this.db = opened;
        return opened;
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
                    if (typeof header !== 'string')
                        throw new CorruptState();
                    const state = decodeState(header);
                    if (!Array.isArray(directory))
                        throw new CorruptState();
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
            const header = store.get('installation');
            header.onsuccess = () => {
                try {
                    if (typeof header.result === 'string') {
                        try {
                            decodeState(header.result);
                        }
                        catch (error) {
                            if (!(error instanceof CorruptState))
                                throw error;
                        }
                    }
                    store.clear();
                    queue.clear();
                    store.put(encodeState({ ...state, directory: [], streams: {}, queue: {} }), 'installation');
                    store.put(state.directory, 'directory');
                    for (const [name, record] of Object.entries(state.streams))
                        store.put(encodeState(record), name);
                    for (const [key, record] of Object.entries(state.queue))
                        queue.put(encodeState(record), key);
                }
                catch (error) {
                    reject(error);
                    tx.abort();
                }
            };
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
