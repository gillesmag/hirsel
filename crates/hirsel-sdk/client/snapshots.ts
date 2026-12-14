import type {Image, Sub} from './image.js';
import {KeptImages, type Artifact, type Authority, type Basis, type PinRequest, type PinResult, type Progress} from './kept.js';
import type {Cover, SlotCover} from './cover.js';
import {decodeSnapshot, encodeSnapshot, imageKey, sameCaller, type Caller, type Snapshot, type Storage} from './persistence.js';

// What a pin is bound to: the verified code this host boots offline, and the Store position the
// session's images stand at, or undefined while no published version is current.
export interface Offline {
  readonly release: readonly Artifact[];
  basis(): Basis | undefined;
}
export interface Found { snapshot: Snapshot; cover?: ReadonlyMap<number, Cover>; valid: () => boolean }

// The client's image snapshots (CLIENT-SPEC §6 "Image snapshot"): a handle's committed image is
// written after the publication that changed it, read back when a new handle subscribes, and all
// are deleted before another principal's data is exposed. Writes and deletions run in one chain
// apart from the session's work, so no publication waits for a snapshot, and a deletion runs after
// every write that started before it.
//
// A pinned interest's kept record is refreshed under the same pin after each publication that
// changes its image, and a kept record is preferred on reopen: a record that exists but fails its
// checks reopens nothing, never the ordinary snapshot beside it.
export class Snapshots {
  private chain: Promise<void> = Promise.resolve();
  private readonly dirty = new Set<Sub>();
  private flushing = false;
  // Counts deletions, so a read that a deletion overtook restores nothing.
  private deletions = 0;
  private readonly keys = new WeakMap<Sub, {caller: Caller; key: Promise<string>}>();
  // The pin each interest refreshes, from an explicit pin or a kept reopen.
  private pins = new WeakMap<Sub, {pin: bigint; maxBytes: number}>();
  readonly kept: KeptImages;

  constructor(private readonly storage: Storage, private readonly bytesMax: number,
    private readonly caller: () => Caller | null, private readonly stored: (sub: Sub) => boolean, authority: () => Authority,
    private readonly offline: Offline) {
    this.kept = new KeptImages(storage, bytesMax, authority);
  }

  private key(sub: Sub, caller: Caller): Promise<string> {
    const known = this.keys.get(sub);
    if (known && sameCaller(known.caller, caller)) return known.key;
    const key = imageKey(caller, sub.want, sub.args);
    this.keys.set(sub, {caller, key});
    return key;
  }

  /** The image a handle reopens with under the last bound Caller, and a check that it may still be
   * shown. Only a pinned interest's kept record answers when `kept` is set. */
  async read(sub: Sub, kept = false): Promise<Found | undefined> {
    const caller = this.caller(), deletions = this.deletions, epoch = this.kept.epoch;
    if (!caller || !this.stored(sub) || (kept && !this.pins.has(sub))) return;
    const valid = () => deletions === this.deletions && epoch === this.kept.epoch && sameCaller(caller, this.caller());
    const key = await this.key(sub, caller);
    const held = await this.kept.held(key, caller);
    if (held === 'other') return;
    if (held !== null) {
      const found = await this.kept.open(key, caller, this.offline.release.map(a => a.ref), await this.storage.read());
      if (found.tag !== 'Saved') return;
      if (!this.pins.has(sub)) this.pins.set(sub, {pin: found.pin, maxBytes: found.maxBytes});
      return {snapshot: found.snapshot, cover: new Map(found.cover.map(c => [c.slot, c.cover])), valid};
    }
    if (kept) return;
    const bytes = await this.storage.image(key);
    const snapshot = bytes && decodeSnapshot(bytes, key);
    if (!snapshot) return;
    return {snapshot, valid};
  }

  /** Pins the interest's current image: a stored record of the same key keeps its pin identity.
   * It runs in the snapshot chain and takes the image it finds there, so a refresh of the same
   * record neither races it nor follows it with an older image. */
  pin(sub: Sub, maxBytes: number | null): Promise<PinResult> {
    const done = this.chain.then(() => this.commit(sub, maxBytes));
    this.chain = done.then(() => {}, () => {});
    return done;
  }
  private async commit(sub: Sub, maxBytes: number | null): Promise<PinResult> {
    const caller = this.caller(), staged = this.stage(sub, this.stored(sub) ? maxBytes : null);
    const request = await staged(caller, caller ? await this.key(sub, caller) : '');
    const held = caller && !request.needs.length ? await this.kept.held(request.key, caller) : null;
    const result = held === null || held === 'other' ? await this.kept.pin(request) : await this.kept.refresh(request, held, true);
    if (result.tag !== 'Ready') return result;
    this.pins.set(sub, {pin: result.pin, maxBytes: request.maxBytes!});
    return {...result, unpin: async () => {
      const removed = await result.unpin();
      if (removed && this.pins.get(sub)?.pin === result.pin) this.pins.delete(sub);
      return removed;
    }};
  }

  // The request for the image the interest holds now. The image, cover and basis are read in this
  // turn, so they name one published version; the queue proofs resolve against the installation.
  // Unmet needs make the host answer its own refusals first and then Incomplete.
  private stage(sub: Sub, maxBytes: number | null): (caller: Caller | null, key: string) => Promise<PinRequest> {
    const snapshot = sub.image && !sub.restored ? take(sub.image) : undefined, basis = this.offline.basis();
    const needs = [...snapshot ? [] : ['image'], ...sub.restored ? ['complete'] : [], ...sub.due ? ['due'] : [],
      ...basis ? [] : ['basis']];
    const cover = snapshot ? covers(snapshot, sub.cover) : [], proof = sub.proof;
    return async (caller, key) => ({
      key, caller: caller!, snapshot: snapshot ?? {value: new Uint8Array(), rows: []}, cover, basis: basis!,
      progress: caller && !needs.length ? await this.progress(caller, proof) : [],
      release: this.offline.release, maxBytes, needs: caller ? needs : [...needs, 'binding'],
    });
  }

  // Each proved queue position under the stream record that runs that queue now. A token with no
  // such record is left out, so the reopen counts its queue as behind.
  private async progress(caller: Caller, proof: Sub['proof']): Promise<Progress[]> {
    if (!proof?.size) return [];
    const state = await this.storage.read(), out: Progress[] = [];
    for (const [token, through] of proof) {
      const record = state && Object.values(state.streams).find(r =>
        r.ordered?.token === token && r.id && !r.retired && sameCaller(r.caller, caller));
      if (record) out.push({through, proof: {caller, history: record.ordered!.history, generation: state.generation,
        token, stream: record.id!}});
    }
    return out;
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
      const pinned = this.pins.get(sub), staged = pinned && this.stage(sub, pinned.maxBytes);
      const snapshot = take(sub.image);
      const key = await this.key(sub, caller);
      // A snapshot is not part of any settlement: a failed write leaves the handle unstored.
      if (snapshot) await this.storage.putImage(key, encodeSnapshot(key, snapshot), this.bytesMax).catch(() => {});
      if (!staged) continue;
      const request = await staged(caller, key);
      if (request.needs.length) continue;
      const result = await this.kept.refresh(request, pinned.pin, true).catch(() => undefined);
      if (result?.tag === 'Refused' && (result.reason === 'Stale' || result.reason === 'Revoked')
        && this.pins.get(sub) === pinned) this.pins.delete(sub);
    }
    this.flushing = false;
  }

  /** Deletes every snapshot of the installation once the writes already started are done. Kept
   * records become tombstones, and no pin staged before this call can commit after it. */
  clear(): Promise<void> {
    this.deletions++;
    this.dirty.clear();
    this.pins = new WeakMap();
    const revoked = this.kept.revoke();
    const done = this.chain.then(() => revoked).then(() => this.storage.clearImages());
    this.chain = done.catch(() => {});
    return done;
  }
}

// Every slot with rows has a cover; one the interest has no boundary for certifies nothing.
function covers(snapshot: Snapshot, cover: ReadonlyMap<number, Cover> | undefined): SlotCover[] {
  const slots = new Set([...cover?.keys() ?? [], ...snapshot.rows.map(r => r.slot)]);
  return [...slots].map(slot => ({slot, cover: cover?.get(slot) ?? {tag: 'Opaque'}}));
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
