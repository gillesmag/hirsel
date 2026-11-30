import { CorruptState, decodeRecord, decodeState, encodeState, matchesScope, sameCaller } from './persistence.js';
export class BrowserStorage {
    name;
    durability = 'crash';
    db;
    constructor(name = 'hirsel') {
        this.name = name;
    }
    async lock(name, wait) {
        let grant;
        let fail;
        const acquired = new Promise((resolve, reject) => { grant = resolve; fail = reject; });
        let release;
        const held = new Promise(resolve => { release = resolve; });
        let lost;
        const ended = new Promise(resolve => { lost = resolve; });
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
    async database() {
        if (this.db)
            return this.db;
        const request = indexedDB.open(this.name, 2);
        const db = await new Promise((resolve, reject) => {
            request.onupgradeneeded = event => {
                if (event.oldVersion !== 0) {
                    reject(new Error('Unsupported browser client storage version'));
                    request.transaction.abort();
                    return;
                }
                request.result.createObjectStore('state');
            };
            request.onsuccess = () => resolve(request.result);
            request.onerror = () => reject(request.error);
            request.onblocked = () => reject(new Error('IndexedDB blocked'));
        });
        db.onversionchange = () => { db.close(); this.db = undefined; };
        db.onclose = () => { this.db = undefined; };
        this.db = db;
        return db;
    }
    async read() {
        const db = await this.database();
        return new Promise((resolve, reject) => {
            const tx = db.transaction('state', 'readonly'), store = tx.objectStore('state');
            const keys = store.getAllKeys(), values = store.getAll();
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
                    if (state.directory.length !== 0 || Object.keys(state.streams).length !== 0)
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
                    resolve(state);
                }
                catch (error) {
                    reject(error);
                }
            };
            tx.onabort = () => reject(tx.error ?? new Error('IndexedDB read aborted'));
        });
    }
    async write(state) {
        const db = await this.database();
        await new Promise((resolve, reject) => {
            const tx = db.transaction('state', 'readwrite', { durability: 'strict' });
            const store = tx.objectStore('state');
            store.clear();
            store.put(encodeState({ ...state, directory: [], streams: {} }), 'installation');
            store.put(state.directory, 'directory');
            for (const [name, record] of Object.entries(state.streams))
                store.put(encodeState(record), name);
            tx.oncomplete = () => resolve();
            tx.onabort = () => reject(tx.error ?? new Error('IndexedDB commit aborted'));
        });
    }
    async patch(scope, streams) {
        const db = await this.database();
        return new Promise((resolve, reject) => {
            const tx = db.transaction('state', 'readwrite', { durability: 'strict' }), store = tx.objectStore('state');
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
    close() { this.db?.close(); this.db = undefined; }
}
