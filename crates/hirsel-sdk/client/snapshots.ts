import type {Image, Sub} from './image.js';
import {KeptImages, type Authority} from './kept.js';
import {decodeSnapshot, encodeSnapshot, imageKey, sameCaller, type Caller, type Snapshot, type Storage} from './persistence.js';

// The client's image snapshots (CLIENT-SPEC §6 "Image snapshot"): a handle's committed image is
// written after the publication that changed it, read back when a new handle subscribes, and all
// are deleted before another principal's data is exposed. Writes and deletions run in one chain
// apart from the session's work, so no publication waits for a snapshot, and a deletion runs after
// every write that started before it.
export class Snapshots {
  private chain: Promise<void> = Promise.resolve();
  private readonly dirty = new Set<Sub>();
  private flushing = false;
  // Counts deletions, so a read that a deletion overtook restores nothing.
  private deletions = 0;
  private readonly keys = new WeakMap<Sub, {caller: Caller; key: Promise<string>}>();
  readonly kept: KeptImages;

  constructor(private readonly storage: Storage, private readonly bytesMax: number,
    private readonly caller: () => Caller | null, private readonly stored: (sub: Sub) => boolean, authority: () => Authority) {
    this.kept = new KeptImages(storage, bytesMax, authority);
  }

  private key(sub: Sub, caller: Caller): Promise<string> {
    const known = this.keys.get(sub);
    if (known && sameCaller(known.caller, caller)) return known.key;
    const key = imageKey(caller, sub.want, sub.args);
    this.keys.set(sub, {caller, key});
    return key;
  }

  /** The snapshot of a new handle under the last bound Caller, and a check that it may still be shown. */
  async read(sub: Sub): Promise<{snapshot: Snapshot; valid: () => boolean} | undefined> {
    const caller = this.caller(), deletions = this.deletions;
    if (!caller || !this.stored(sub)) return;
    const key = await this.key(sub, caller);
    const bytes = await this.storage.image(key);
    const snapshot = bytes && decodeSnapshot(bytes, key);
    if (!snapshot) return;
    return {snapshot, valid: () => deletions === this.deletions && sameCaller(caller, this.caller())};
  }

  /** Called after a publication: each handle's image is written once, by the latest write to start. */
  published(subs: Iterable<Sub>): void {
    for (const sub of subs) if (this.stored(sub)) this.dirty.add(sub);
    if (this.flushing || this.dirty.size === 0) return;
    this.flushing = true;
    this.chain = this.chain.then(() => this.flush());
  }

  private async flush(): Promise<void> {
    for (const sub of this.dirty) {
      this.dirty.delete(sub);
      const caller = this.caller();
      // A restored image is already the stored one.
      if (!caller || !sub.active || !sub.image || sub.restored) continue;
      const snapshot = take(sub.image);
      const key = await this.key(sub, caller);
      // A snapshot is not part of any settlement: a failed write leaves the handle unstored.
      if (snapshot) await this.storage.putImage(key, encodeSnapshot(key, snapshot), this.bytesMax).catch(() => {});
    }
    this.flushing = false;
  }

  /** Deletes every snapshot of the installation once the writes already started are done. Kept
   * records become tombstones, and no pin staged before this call can commit after it. */
  clear(): Promise<void> {
    this.deletions++;
    this.dirty.clear();
    const revoked = this.kept.revoke();
    const done = this.chain.then(() => revoked).then(() => this.storage.clearImages());
    this.chain = done.catch(() => {});
    return done;
  }
}

function take(image: Image): Snapshot | undefined {
  const rows: Snapshot['rows'][number][] = [];
  for (const {entries} of image.slots.values()) {
    for (const {raw, row} of entries.values()) {
      if (!row) return;
      rows.push({slot: row.slot, key: row.key, value: raw});
    }
  }
  return {value: image.value.raw, rows};
}
