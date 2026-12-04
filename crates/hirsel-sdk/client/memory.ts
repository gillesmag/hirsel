import {admitImage, applyQueue, matchesRecords, matchesScope, RECOVERY_VERSION, type Installation, type InstallationScope,
  type ImageIndex, type Lease, type QueueEdits, type Storage, type StreamEdits} from './persistence.js';

interface LockCell { held: boolean; queue: Array<() => void> }

export class MemoryStorage implements Storage {
  readonly version = RECOVERY_VERSION;
  private installation: Installation | null = null;
  private readonly locks = new Map<string, LockCell>();
  private readonly images = new Map<string, Uint8Array>();
  private index: ImageIndex = {seq: 0, entries: {}};

  async lock(name: string, wait: boolean): Promise<Lease | null> {
    const existing = this.locks.get(name);
    const cell = existing ?? {held: false, queue: []};
    if (!existing) this.locks.set(name, cell);
    if (!cell.held) {
      cell.held = true;
      return this.lease(name, cell);
    }
    if (!wait) return null;
    return new Promise(resolve => cell.queue.push(() => resolve(this.lease(name, cell))));
  }

  private lease(name: string, cell: LockCell): Lease {
    let end!: () => void;
    const lost = new Promise<void>(resolve => { end = resolve; });
    let released = false;
    return {
      lost,
      release: async () => {
        if (released) return;
        released = true;
        end();
        const next = cell.queue.shift();
        if (next) next();
        else {
          cell.held = false;
          this.locks.delete(name);
        }
      },
    };
  }

  async read(): Promise<Installation | null> {
    return structuredClone(this.installation);
  }

  async write(state: Installation): Promise<void> {
    this.installation = structuredClone(state);
  }

  async patch(scope: InstallationScope, streams: StreamEdits, queue: QueueEdits): Promise<boolean> {
    const state = this.installation;
    if (!state || !matchesScope(state, scope) || !matchesRecords(state, streams)) return false;
    for (const [name, record] of Object.entries(streams)) {
      state.streams[name] = {...record, ...(record.pending && {pending: {...record.pending}})};
    }
    applyQueue(state.queue, structuredClone(queue));
    return true;
  }

  async image(key: string): Promise<Uint8Array | null> {
    return this.images.get(key)?.slice() ?? null;
  }

  async putImage(key: string, snapshot: Uint8Array, bytesMax: number): Promise<void> {
    const {store, evict} = admitImage(this.index, key, snapshot.length, bytesMax);
    for (const name of evict) this.images.delete(name);
    if (store) this.images.set(key, snapshot.slice());
  }

  async clearImages(): Promise<void> {
    this.images.clear();
    this.index = {seq: 0, entries: {}};
  }
}
