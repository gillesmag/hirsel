import {admitImage, CorruptState, decodeRecord, decodeState, decodeStored, encodeState, matchesScope, RECOVERY_VERSION, sameCaller,
  type ImageIndex, type Storage, type Installation, type InstallationScope, type Lease, type QueueEdits, type StreamEdits} from './persistence.js';

import {StorageVersion} from './client-api.js';

// The IndexedDB version of this client's database, which holds the three record kinds.
// `images` holds the snapshots.
export const BROWSER_STORAGE_VERSION = 3;
const stores = ['state', 'queue', 'images'] as const;
const intentStores = ['state', 'queue'];

// The database at this client's version, or the version of a stored database it refuses.
function open(name: string): Promise<IDBDatabase | number> {
  const request = indexedDB.open(name, BROWSER_STORAGE_VERSION);
  return new Promise((resolve, reject) => {
    let refused: number | undefined;
    request.onupgradeneeded = event => {
      if (event.oldVersion === 0) {
        for (const store of stores) request.result.createObjectStore(store);
        return;
      }
      refused = event.oldVersion;
      request.transaction!.abort();
    };
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => {
      if (refused !== undefined) resolve(refused);
      // A database of a later version fails the open with VersionError, which names no version.
      else if (request.error?.name === 'VersionError') resolve(storedVersion(name));
      else reject(request.error);
    };
    // Another tab holds an earlier version open and does not close it.
    request.onblocked = event => reject(new StorageVersion(event.oldVersion, BROWSER_STORAGE_VERSION));
  });
}
function storedVersion(name: string): Promise<number> {
  const request = indexedDB.open(name);
  return new Promise((resolve, reject) => {
    request.onsuccess = () => { request.result.close(); resolve(request.result.version); };
    request.onerror = () => reject(request.error);
  });
}
// Deletes the database of `name` with every pending intent, retained failure and image it holds,
// whatever its version. Only the host calls this; opening never deletes a database.
export function eraseBrowserStorage(name = 'hirsel'): Promise<void> {
  const request = indexedDB.deleteDatabase(name);
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve();
    request.onerror = () => reject(request.error);
    request.onblocked = () => reject(new Error('another tab holds the client database open'));
  });
}

export class BrowserStorage implements Storage {
  readonly version = RECOVERY_VERSION;
  readonly durability = 'crash' as const;
  private db?: IDBDatabase;
  constructor(private name = 'hirsel') {}
  async lock(name: string, wait: boolean): Promise<Lease | null> {
    let grant!: (lease: Lease | null) => void;
    let fail!: (error: unknown) => void;
    const acquired = new Promise<Lease | null>((resolve, reject) => { grant = resolve; fail = reject; });
    let release!: () => void;
    const held = new Promise<void>(resolve => { release = resolve; });
    let lost!: () => void;
    const ended = new Promise<void>(resolve => { lost = resolve; });
    const prefix = this.name === 'hirsel' ? 'hirsel-' : `hirsel-${this.name}-`;
    const completed = navigator.locks.request(prefix + name, {mode: 'exclusive', ifAvailable: !wait}, async lock => {
      if (!lock) { grant(null); return; }
      grant({lost: ended, release: async () => { release(); await completed; }});
      await held;
    });
    void completed.then(lost, error => { fail(error); lost(); });
    return acquired;
  }
  private async database(): Promise<IDBDatabase> {
    if (this.db) return this.db;
    // A database of another version is refused before any write and left as it is.
    const opened = await open(this.name);
    if (typeof opened === 'number') throw new StorageVersion(opened, BROWSER_STORAGE_VERSION);
    opened.onversionchange = () => { opened.close(); this.db = undefined; };
    opened.onclose = () => { this.db = undefined; };
    this.db = opened;
    return opened;
  }
  async read(): Promise<Installation | null> {
    const db = await this.database();
    return new Promise((resolve, reject) => {
      const tx = db.transaction(intentStores, 'readonly'), store = tx.objectStore('state'), queue = tx.objectStore('queue');
      const keys = store.getAllKeys(), values = store.getAll();
      const intents = queue.getAllKeys(), stored = queue.getAll();
      tx.oncomplete = () => {
        try {
          if (keys.result.length === 0) { resolve(null); return; }
          const header = values.result[keys.result.indexOf('installation')];
          const directory = values.result[keys.result.indexOf('directory')];
          if (typeof header !== 'string') throw new CorruptState();
          const state = decodeState(header);
          if (!Array.isArray(directory)) throw new CorruptState();
          if (state.directory.length !== 0 || Object.keys(state.streams).length !== 0
              || Object.keys(state.queue).length !== 0) throw new CorruptState();
          state.directory = directory;
          const names = new Set(directory);
          if (names.size !== directory.length) throw new CorruptState();
          for (const [index, name] of keys.result.entries()) {
            if (name === 'installation' || name === 'directory') continue;
            const record = values.result[index];
            if (typeof name !== 'string' || !names.has(name) || typeof record !== 'string') throw new CorruptState();
            state.streams[name] = decodeRecord(record, name);
          }
          for (const [index, key] of intents.result.entries()) {
            const record = stored.result[index];
            if (typeof key !== 'string' || typeof record !== 'string') throw new CorruptState();
            state.queue[key] = decodeStored(record, key);
          }
          resolve(state);
        } catch (error) { reject(error); }
      };
      tx.onabort = () => reject(tx.error ?? new Error('IndexedDB read aborted'));
    });
  }
  async write(state: Installation): Promise<void> {
    const db = await this.database();
    await new Promise<void>((resolve, reject) => {
      const tx = db.transaction(intentStores, 'readwrite', {durability: 'strict'});
      const store = tx.objectStore('state'), queue = tx.objectStore('queue');
      const header = store.get('installation');
      header.onsuccess = () => {
        try {
          if (typeof header.result === 'string') {
            try { decodeState(header.result); }
            catch (error) { if (!(error instanceof CorruptState)) throw error; }
          }
          store.clear();
          queue.clear();
          store.put(encodeState({...state, directory: [], streams: {}, queue: {}}), 'installation');
          store.put(state.directory, 'directory');
          for (const [name, record] of Object.entries(state.streams)) store.put(encodeState(record), name);
          for (const [key, record] of Object.entries(state.queue)) queue.put(encodeState(record), key);
        } catch (error) { reject(error); tx.abort(); }
      };
      tx.oncomplete = () => resolve();
      tx.onabort = () => reject(tx.error ?? new Error('IndexedDB commit aborted'));
    });
  }
  // The stream records and the stored intents of a bind or a settlement commit in one strict
  // transaction over both object stores.
  async patch(scope: InstallationScope, streams: StreamEdits, intents: QueueEdits): Promise<boolean> {
    const db = await this.database();
    return new Promise((resolve, reject) => {
      const tx = db.transaction(intentStores, 'readwrite', {durability: 'strict'});
      const store = tx.objectStore('state'), queue = tx.objectStore('queue');
      const header = store.get('installation');
      const edits = Object.entries(streams).map(([name, record]) => ({name, record, prior: store.get(name)}));
      let remaining = edits.length + 1, committed = false;
      const finish = () => {
        if (--remaining !== 0) return;
        try {
          if (typeof header.result !== 'string' || !matchesScope(decodeState(header.result), scope)) return;
          if (!edits.every(({name, record, prior}) =>
            typeof prior.result === 'string' && sameCaller(decodeRecord(prior.result, name).caller, record.caller))) return;
          for (const {name, record} of edits) store.put(encodeState(record), name);
          for (const [key, record] of Object.entries(intents)) {
            if (record === null) queue.delete(key); else queue.put(encodeState(record), key);
          }
          committed = true;
        } catch (error) { reject(error); tx.abort(); }
      };
      header.onsuccess = finish;
      for (const {prior} of edits) prior.onsuccess = finish;
      tx.oncomplete = () => resolve(committed);
      tx.onabort = () => reject(tx.error ?? new Error('IndexedDB commit aborted'));
    });
  }
  async image(key: string): Promise<Uint8Array | null> {
    const db = await this.database();
    return new Promise((resolve, reject) => {
      const tx = db.transaction(['images'], 'readonly'), request = tx.objectStore('images').get(key);
      tx.oncomplete = () => resolve(request.result instanceof Uint8Array ? request.result : null);
      tx.onabort = () => reject(tx.error ?? new Error('IndexedDB read aborted'));
    });
  }
  // A snapshot is not part of any settlement, so its write takes the default durability. The
  // `index` record holds each snapshot's size and store order; an unreadable one drops them all.
  async putImage(key: string, snapshot: Uint8Array, bytesMax: number): Promise<void> {
    const db = await this.database();
    await new Promise<void>((resolve, reject) => {
      const tx = db.transaction(['images'], 'readwrite'), store = tx.objectStore('images');
      const read = store.get('index');
      read.onsuccess = () => {
        let index = read.result as ImageIndex;
        if (!validIndex(index)) { store.clear(); index = {seq: 0, entries: {}}; }
        const admitted = admitImage(index, key, snapshot.length, bytesMax);
        for (const name of admitted.evict) store.delete(name);
        if (admitted.store) store.put(snapshot, key);
        store.put(index, 'index');
      };
      tx.oncomplete = () => resolve();
      tx.onabort = () => reject(tx.error ?? new Error('IndexedDB commit aborted'));
    });
  }
  async clearImages(): Promise<void> {
    const db = await this.database();
    await new Promise<void>((resolve, reject) => {
      const tx = db.transaction(['images'], 'readwrite', {durability: 'strict'});
      tx.objectStore('images').clear();
      tx.oncomplete = () => resolve();
      tx.onabort = () => reject(tx.error ?? new Error('IndexedDB commit aborted'));
    });
  }
  close(): void { this.db?.close(); this.db = undefined; }
}

const validIndex = (index: ImageIndex | undefined): index is ImageIndex =>
  !!index && typeof index === 'object' && Number.isSafeInteger(index.seq) && !!index.entries
  && typeof index.entries === 'object' && Object.entries(index.entries).every(([key, entry]) => key !== 'index'
    && Array.isArray(entry) && entry.length === 2 && entry.every(Number.isSafeInteger));
