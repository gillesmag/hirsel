import {identity} from '/sdk/board/entries.js';
import {openPlace} from '/sdk/board/place.js';
import {StorageVersion} from '/sdk/client/live.js';
import {MemoryStorage} from '/sdk/client/memory.js';
import {eraseBrowserStorage} from '/sdk/client/durable-browser.js';
import {Frame} from '/sdk/client/protocol/frame.js';

export const digest = Uint8Array.from(identity.digest).toHex();
const endpoint = '/hirsel';
const database = 'hirsel:' + new URL(endpoint, location.href).href + ':' + identity.n_place;

export async function connect({withhold = false, holdCredential = false, freshReader = false} = {}) {
  const credential = Promise.withResolvers();
  if (!holdCredential) credential.resolve();
  const cut = Promise.withResolvers(), attempts = [], fates = [];
  const offline = Promise.withResolvers();
  let cutSocket = false;
  const place = await openPlace(endpoint, {
    profile: 'dev',
    credential: async () => {
      await credential.promise;
      if (cutSocket) await offline.promise;
      return new TextEncoder().encode('0'.repeat(32));
    },
    ...(freshReader ? {storage: new MemoryStorage(), crashDurable: false} : {}),
    socket(url, protocols) {
      const ws = new WebSocket(url, protocols);
      ws.binaryType = 'arraybuffer';
      const owners = new Map();
      const position = row => {
        const owner = owners.get(row.handle);
        if (!owner || owner.epoch !== row.epoch) throw new Error('row outside placed queue');
        return {stream: owner.stream, p: row.position};
      };
      const socket = {
        send(data) {
          const frame = Frame.decode(new Uint8Array(data));
          if (frame.tag === 'Call') {
            for (const {tag, values: [, item]} of frame.values[0]) {
              if (tag !== 'NumberedStart') throw new Error('expected a numbered reload call');
              attempts.push({...position(item), arg: Array.from(item.arg)});
            }
          }
          ws.send(data);
        },
        close: (code, reason) => ws.close(code, reason),
      };
      ws.onopen = event => socket.onopen?.(event);
      ws.onerror = event => socket.onerror?.(event);
      ws.onclose = event => socket.onclose?.(event);
      ws.onmessage = event => {
        const frame = Frame.decode(new Uint8Array(event.data));
        if (frame.tag === 'QueueReady') {
          const [stream, epoch, status] = frame.values;
          if (status.tag === 'Owned') owners.set(status.values[0], {stream, epoch});
        }
        if (withhold) {
          const done = frame.tag === 'Batch' ? frame.values[6] : frame.tag === 'Reset' ? frame.values[5] : [];
          if (done.length) {
            cutSocket = true;
            ws.close();
            cut.resolve(done.map(row => {
              if (row.result.tag !== 'Decided') throw new Error('expected a committed queue position');
              return {...position(row), outcome: plainOutcome(row.result.value)};
            }));
            return;
          }
        }
        socket.onmessage?.(event);
      };
      return socket;
    },
    onPublication(unit) {
      for (const {intent, outcome} of unit.fates ?? []) {
        fates.push({intent: intentHex(intent), outcome: plainOutcome(outcome)});
      }
    },
  });
  const image = place.subscribeDecoded.modules.main.entries.snapshot(7);
  return {
    place, attempts, fates, cut: cut.promise, image, release: credential.resolve,
    async enqueue(key) {
      const call = place.call.modules.main.entries.bump(key, {queue: 'reload'});
      void call.catch(() => {});
      if (!call.stored) throw new Error('call has no durable admission receipt');
      await call.stored;
      return intentHex(call.intent);
    },
    pending: () => place.pending('arguments').map(({intent, arguments: args, phase}) =>
      ({intent: intent.toHex(), args: Array.from(args), phase: phase.tag})),
    async rows(generation, throughKey) {
      const ready = Promise.withResolvers();
      const check = () => {
        const value = image.value();
        if (value.tag === 'Ended') ready.reject(new Error('query ended'));
        if (!image.current() || value.tag !== 'Ready' || value.value !== generation) return;
        const rows = image.rows('effects');
        if (throughKey === undefined || rows.value.some(({key}) => key === throughKey)) ready.resolve(rows);
      };
      const stop = place.observe(check);
      try {
        check();
        return await ready.promise;
      } finally {
        stop();
      }
    },
  };
}

const intentHex = value => value.toString(16).padStart(32, '0');
const plainOutcome = outcome => outcome.tag === 'Returned'
  ? {tag: 'Returned', value: Array.from(outcome.value)} : outcome;

export async function blockedVersion() {
  try {
    const client = await connect();
    await client.place.close();
    return {accepted: true};
  } catch (error) {
    return {typed: error instanceof StorageVersion, code: error.code, found: error.found, current: error.current};
  }
}

export const erase = () => eraseBrowserStorage(database);

function result(request) {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

export async function dump(held) {
  const db = held ?? await result(indexedDB.open(database));
  try {
    const names = Array.from(db.objectStoreNames);
    const tx = db.transaction(names, 'readonly');
    const entries = await Promise.all(names.map(async name => {
      const store = tx.objectStore(name);
      const [keys, values] = await Promise.all([result(store.getAllKeys()), result(store.getAll())]);
      return [name, keys.map((key, index) => [key, values[index]])];
    }));
    return {version: db.version, stores: Object.fromEntries(entries)};
  } finally {
    if (!held) db.close();
  }
}

export async function seedOlder(stores) {
  await result(indexedDB.deleteDatabase(database));
  const open = indexedDB.open(database, 2);
  open.onupgradeneeded = () => {
    for (const [name, entries] of Object.entries(stores)) {
      const store = open.result.createObjectStore(name);
      for (const [key, value] of entries) store.put(value, key);
    }
  };
  return result(open);
}
