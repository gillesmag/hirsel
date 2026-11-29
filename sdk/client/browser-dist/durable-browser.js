import { CorruptState, encodeState, decodeState } from './persistence.js';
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
        const request = indexedDB.open(this.name, 1);
        request.onupgradeneeded = () => request.result.createObjectStore('state');
        const db = await new Promise((resolve, reject) => {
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
            const tx = db.transaction('state', 'readonly'), request = tx.objectStore('state').get('installation');
            tx.oncomplete = () => {
                try {
                    if (request.result === undefined)
                        resolve(null);
                    else if (typeof request.result !== 'string')
                        reject(new CorruptState());
                    else
                        resolve(decodeState(request.result));
                }
                catch (error) {
                    reject(error);
                }
            };
            tx.onabort = () => reject(tx.error ?? new Error('IndexedDB read aborted'));
        });
    }
    async write(state) {
        const encoded = encodeState(state), db = await this.database();
        await new Promise((resolve, reject) => {
            const tx = db.transaction('state', 'readwrite', { durability: 'strict' });
            tx.objectStore('state').put(encoded, 'installation');
            tx.oncomplete = () => resolve();
            tx.onabort = () => reject(tx.error ?? new Error('IndexedDB commit aborted'));
        });
    }
    close() { this.db?.close(); this.db = undefined; }
}
