import type {Caller, StreamId} from './protocol/frame.js';
import {CorruptState, encodeState, parseRecoveryValue, randomGeneration, sameCaller, u64,
  validCaller, type Installation, type Lease, type Snapshot, type Storage} from './persistence.js';
import {equal} from './image.js';
import {decodeContent, encodeContent, normalizeContent, type SlotCover} from './cover.js';

// The queue a saved prefix belongs to. A prefix of one queue never answers for another.
export interface QueueProof {
  readonly caller: Caller; readonly history: {readonly hi: bigint; readonly lo: bigint};
  readonly generation: bigint; readonly token: bigint; readonly stream: StreamId;
}
// `through` is null for Through(None): every decision before position zero.
export interface Progress { readonly proof: QueueProof; readonly through: bigint | null }
export interface Basis {
  readonly deployment: Uint8Array; readonly history: {readonly hi: bigint; readonly lo: bigint};
  readonly branch: number; readonly version: bigint;
}
export interface CodeRef { readonly name: string; readonly digest: Uint8Array; readonly bytes: number }
export interface Artifact { readonly ref: CodeRef; readonly bytes: Uint8Array }
export type KeptState = 'eligible' | 'suspended' | 'revoked';
// One image record with its keep bit set. The header names its content by digest, so a
// progress-only refresh rewrites the header alone. A revoked header holds no content.
export interface KeptHeader {
  readonly key: string; readonly caller: Caller; readonly pin: bigint; readonly generation: bigint;
  readonly state: KeptState; readonly basis: Basis | null; readonly release: readonly CodeRef[];
  readonly content: {readonly digest: Uint8Array; readonly bytes: number} | null;
  readonly progress: readonly Progress[]; readonly maxBytes: number;
}

// The strict primitives a crash-durable host supplies. Content and code are immutable and named
// by SHA-256, and `put*` returns once the bytes are durable. `swap` replaces the header under `key`
// only when the stored header bytes still equal `expect` (null: none stored), and returns once the
// replacement or deletion is durable. Code lives in a cache of its own bound.
export interface KeptDriver {
  readonly codeBytesMax: number;
  header(key: string): Promise<Uint8Array | null>;
  headers(): Promise<Array<[key: string, bytes: Uint8Array]>>;
  putContent(digest: Uint8Array, bytes: Uint8Array): Promise<void>;
  content(digest: Uint8Array): Promise<Uint8Array | null>;
  contents(): Promise<Map<string, number>>;
  putCode(digest: Uint8Array, bytes: Uint8Array): Promise<void>;
  code(digest: Uint8Array): Promise<Uint8Array | null>;
  codes(): Promise<Map<string, number>>;
  swap(key: string, expect: Uint8Array | null, next: Uint8Array | null): Promise<boolean>;
  // Evicts the least recently stored ordinary snapshots until they hold at most `keep` bytes.
  evictOrdinary(keep: number): Promise<void>;
  deleteContent(digest: string): Promise<void>;
  deleteCode(digest: string): Promise<void>;
  policy(caller: Caller): Promise<OfflinePolicy>;
  setPolicy(caller: Caller, policy: OfflinePolicy): Promise<void>;
}
export type OfflinePolicy = 'allow' | 'locked';

export type PinResult =
  | {tag: 'Ready'; basis: Basis; bytes: number; pin: bigint; unpin: () => Promise<boolean>}
  | {tag: 'Incomplete'; needs: readonly string[]}
  | {tag: 'Capacity'; required: number; available: number}
  | {tag: 'Unsupported'; capability: 'durable-storage' | 'offline-release'}
  | {tag: 'Refused'; reason: string};
// Through holds only while the installation still runs the very queue the proof names.
export type Attestation = {tag: 'Through'; through: bigint | null} | {tag: 'Unattested'};
export interface Restored { readonly proof: QueueProof; readonly through: bigint | null; readonly attestation: Attestation }
export type OpenResult =
  | {tag: 'Saved'; basis: Basis; snapshot: Snapshot; cover: readonly SlotCover[]; progress: readonly Restored[];
     pin: bigint; maxBytes: number; historical: boolean}
  | {tag: 'Unsupported'; capability: 'durable-storage' | 'offline-release'}
  | {tag: 'Refused'; reason: string};

// What the client hands over for a pin: a verified committed image at one basis.
export interface PinRequest {
  readonly key: string; readonly caller: Caller; readonly snapshot: Snapshot; readonly cover: readonly SlotCover[];
  readonly basis: Basis; readonly progress: readonly Progress[]; readonly release: readonly Artifact[];
  // The query's Pinnable max_bytes, or null when its declaration forbids a durable pin.
  readonly maxBytes: number | null; readonly needs: readonly string[];
}
// The authority a commit rechecks under the installation lease.
export interface Authority { readonly caller: Caller | null; readonly generation: bigint }

const magic = [0x48, 0x53, 0x4b, 0x31]; // HSK1
const hex = (bytes: Uint8Array) => Array.from(bytes, n => n.toString(16).padStart(2, '0')).join('');
export const digestHex = hex;
export async function sha256(bytes: Uint8Array): Promise<Uint8Array> {
  return new Uint8Array(await crypto.subtle.digest('SHA-256', bytes.slice()));
}

export async function encodeHeader(header: KeptHeader): Promise<Uint8Array> {
  const payload = new TextEncoder().encode(encodeState(header));
  const out = new Uint8Array(36 + payload.length);
  out.set(magic); out.set(await sha256(payload), 4); out.set(payload, 36);
  return out;
}
// A header that fails its checksum or its shape is corrupt, never a usable claim.
export async function decodeHeader(bytes: Uint8Array, key: string): Promise<KeptHeader> {
  if (bytes.length < 36 || magic.some((b, i) => bytes[i] !== b)) throw new CorruptState('kept header');
  const payload = bytes.subarray(36);
  if (!equal(await sha256(payload), bytes.subarray(4, 36))) throw new CorruptState('kept header checksum');
  const h = parseRecoveryValue(new TextDecoder().decode(payload)) as KeptHeader;
  if (!validHeader(h, key)) throw new CorruptState('kept header');
  return h;
}
const digest32 = (d: unknown) => d instanceof Uint8Array && d.length === 32;
const count = (n: unknown) => Number.isSafeInteger(n) && (n as number) >= 0;
const token = (n: unknown) => typeof n === 'bigint' && n >= 0n && n < 1n << 128n;
function validHeader(h: KeptHeader, key: string): boolean {
  if (!h || h.key !== key || !validCaller(h.caller) || !token(h.pin) || !u64(h.generation) || !count(h.maxBytes)
      || !['eligible', 'suspended', 'revoked'].includes(h.state) || !Array.isArray(h.release) || !Array.isArray(h.progress)) return false;
  if (h.state === 'revoked') return h.content === null && h.basis === null && h.release.length === 0 && h.progress.length === 0;
  const b = h.basis;
  return !!b && digest32(b.deployment) && u64(b.history?.hi) && u64(b.history?.lo) && count(b.branch) && u64(b.version)
    && !!h.content && digest32(h.content.digest) && count(h.content.bytes) && h.release.length > 0
    && h.release.every(r => typeof r?.name === 'string' && digest32(r.digest) && count(r.bytes))
    && h.progress.every(p => !!p?.proof && validCaller(p.proof.caller) && sameCaller(p.proof.caller, h.caller)
      && u64(p.proof.history?.hi) && u64(p.proof.history?.lo) && token(p.proof.generation) && token(p.proof.token)
      && u64(p.proof.stream?.t) && u64(p.proof.stream?.n) && (p.through === null || u64(p.through)));
}

const sameRelease = (a: readonly CodeRef[], b: readonly CodeRef[]) => a.length === b.length
  && a.every((r, i) => r.name === b[i].name && r.bytes === b[i].bytes && equal(r.digest, b[i].digest));
const proofName = ({history, generation, token, stream}: QueueProof) =>
  `${history.hi}.${history.lo}.${generation}.${token}.${stream.t}.${stream.n}`;

// Kept images of one installation. Content is staged outside the
// installation lease; ownership, scope and generation are rechecked under it before the strict
// pointer swap. A revocation or a suspension is counted before it awaits anything, so a commit
// staged before it can never land after it, and an open waits for it to be durable.
export class KeptImages {
  private revocations = 0;
  private suspensions = 0;
  private invalidating: Promise<void> = Promise.resolve();
  constructor(private readonly storage: Storage, private readonly bytesMax: number,
    private readonly authority: () => Authority | null) {}

  // Moves on every revocation and suspension: a reopen read before a move is never shown after it.
  get epoch(): number { return this.revocations + this.suspensions; }

  private get driver(): KeptDriver | undefined {
    return this.storage.durability === 'crash' ? this.storage.kept : undefined;
  }

  /** The pin a stored record of `key` holds for `caller`, null when none is stored, or 'other' for a
   * record this client cannot claim: corrupt, revoked or another account's. */
  async held(key: string, caller: Caller): Promise<bigint | null | 'other'> {
    const driver = this.driver;
    if (!driver) return null;
    const {header: h} = await this.read(driver, key);
    if (!h) return null;
    return h !== 'corrupt' && h.state !== 'revoked' && sameCaller(h.caller, caller) ? h.pin : 'other';
  }

  pin(request: PinRequest): Promise<PinResult> { return this.store(request, undefined); }
  // An automatic refresh keeps the pin identity, and identical content rewrites the header only.
  // A suspended pin takes a refresh only from a new authorized Complete.
  refresh(request: PinRequest, pin: bigint, complete: boolean): Promise<PinResult> {
    return this.store(request, {pin, complete});
  }

  private async store(request: PinRequest, refresh: {pin: bigint; complete: boolean} | undefined): Promise<PinResult> {
    const driver = this.driver;
    if (!driver) return {tag: 'Unsupported', capability: 'durable-storage'};
    if (request.release.length === 0 || driver.codeBytesMax <= 0) return {tag: 'Unsupported', capability: 'offline-release'};
    if (request.maxBytes === null) return {tag: 'Refused', reason: 'NotPinnable'};
    if (request.needs.length) return {tag: 'Incomplete', needs: request.needs};
    const revocations = this.revocations, suspensions = this.suspensions, scope = this.authority();
    if (!scope?.caller || !sameCaller(scope.caller, request.caller)) return {tag: 'Refused', reason: 'Caller'};
    const content = normalizeContent(request.snapshot, request.cover);
    if (!content) return {tag: 'Refused', reason: 'Cover'};
    const blob = encodeContent(content);
    if (blob.length > request.maxBytes) return {tag: 'Capacity', required: blob.length, available: request.maxBytes};
    const digest = await sha256(blob);
    for (const {ref, bytes} of request.release) {
      if (bytes.length !== ref.bytes || !equal(await sha256(bytes), ref.digest)) return {tag: 'Refused', reason: 'CodeDigest'};
    }
    const {raw, header: old} = await this.read(driver, request.key);
    // A record this client cannot read is refused, never replaced: only an explicit removal or a
    // revocation deletes it.
    if (old === 'corrupt') return {tag: 'Refused', reason: 'Corrupt'};
    if (refresh && (!old || old.pin !== refresh.pin || old.state === 'revoked')) return {tag: 'Refused', reason: 'Stale'};
    // Only a refresh from a new authorized Complete makes a suspended record eligible again.
    if (old?.state === 'suspended' && !refresh?.complete) return {tag: 'Refused', reason: 'Suspended'};
    const prior = old ?? undefined;
    const next: KeptHeader = {
      key: request.key, caller: request.caller, pin: refresh ? refresh.pin : randomGeneration(),
      generation: prior ? prior.generation + 1n : 0n, state: 'eligible', basis: request.basis,
      release: request.release.map(a => a.ref), content: {digest, bytes: blob.length},
      progress: request.progress, maxBytes: request.maxBytes,
    };
    // A header this client could not read back is never written.
    if (!validHeader(next, request.key)) return {tag: 'Refused', reason: 'Basis'};
    const header = await encodeHeader(next);
    const staged = await this.room(driver, digest, blob.length, header.length, request.release);
    if ('tag' in staged) return staged;
    // Immutable code and content are durable before any header can name them.
    for (const {ref, bytes} of request.release) if (!await driver.code(ref.digest)) await driver.putCode(ref.digest, bytes);
    if (!staged.shared) await driver.putContent(digest, blob);
    let swapped = false;
    const refused = await this.leased(true, async () => {
      const state = await this.storage.read(), now = this.authority();
      if (revocations !== this.revocations || !state || state.generation !== scope.generation
          || !sameCaller(state.caller, request.caller) || !now?.caller || !sameCaller(now.caller, request.caller)) {
        return {tag: 'Refused', reason: 'Revoked'} as const;
      }
      if (suspensions !== this.suspensions) return {tag: 'Refused', reason: 'Suspended'} as const;
      const room = await this.room(driver, digest, blob.length, header.length, request.release);
      if ('tag' in room) return room;
      // A collection between staging and this lease may have deleted the staged bytes.
      const codes = await driver.codes();
      for (const {ref, bytes} of request.release) if (!codes.has(hex(ref.digest))) await driver.putCode(ref.digest, bytes);
      if (!(await driver.contents()).has(hex(digest))) await driver.putContent(digest, blob);
      await driver.evictOrdinary(this.bytesMax - room.peak);
      swapped = await driver.swap(request.key, raw, header);
    }).finally(() => this.collect(driver));
    if (refused) return refused;
    if (!swapped) return {tag: 'Refused', reason: 'Stale'};
    const pin = next.pin;
    return {tag: 'Ready', basis: request.basis, bytes: blob.length, pin, unpin: () => this.unpin(request.key, pin)};
  }

  // Kept records change under their own lease. A commit also holds the installation lease, taken
  // first, so it sees the Caller and generation another process may have changed.
  private async leased<T>(install: boolean, work: () => Promise<T>): Promise<T> {
    const outer = install ? await this.storage.lock('install', true) as Lease : undefined;
    try {
      const lease = await this.storage.lock('kept', true) as Lease;
      try { return await work(); } finally { await lease.release(); }
    } finally { await outer?.release(); }
  }

  private async read(driver: KeptDriver, key: string): Promise<{raw: Uint8Array | null; header: KeptHeader | null | 'corrupt'}> {
    const raw = await driver.header(key);
    if (!raw) return {raw, header: null};
    try { return {raw, header: await decodeHeader(raw, key)}; }
    catch (error) { if (error instanceof CorruptState) return {raw, header: 'corrupt'}; throw error; }
  }

  // Every header and each distinct content blob a header names, charged once.
  private async usage(driver: KeptDriver): Promise<{bytes: number; content: Set<string>; code: Set<string>}> {
    const content = new Set<string>(), code = new Set<string>();
    let bytes = 0;
    for (const [key, raw] of await driver.headers()) {
      bytes += raw.length;
      const h = await decodeHeader(raw, key).catch(() => null);
      const d = h?.content && hex(h.content.digest);
      if (d && !content.has(d)) { content.add(d); bytes += h!.content!.bytes; }
      for (const r of h?.release ?? []) code.add(hex(r.digest));
    }
    return {bytes, content, code};
  }

  // Capacity at the peak, with both generations and the new bytes present. Ordinary snapshots
  // are evictable; a promised pin never is. Code is bounded by its own cache limit.
  private async room(driver: KeptDriver, digest: Uint8Array, blob: number, header: number,
    release: readonly Artifact[]): Promise<{peak: number; shared: boolean} | PinResult> {
    const use = await this.usage(driver), shared = use.content.has(hex(digest));
    const fresh = header + (shared ? 0 : blob);
    if (use.bytes + fresh > this.bytesMax) return {tag: 'Capacity', required: fresh, available: Math.max(0, this.bytesMax - use.bytes)};
    const codes = await driver.codes();
    let code = 0, needed = 0;
    for (const d of use.code) code += codes.get(d) ?? 0;
    for (const {ref} of release) {
      if (use.code.has(hex(ref.digest))) continue;
      use.code.add(hex(ref.digest)); needed += ref.bytes;
    }
    if (code + needed > driver.codeBytesMax) return {tag: 'Capacity', required: needed, available: Math.max(0, driver.codeBytesMax - code)};
    return {peak: use.bytes + fresh, shared};
  }

  // Deletes content and code no header names. It runs after every swap, so a crash between a
  // swap and its collection leaves only unreferenced bytes for the next one.
  async collect(driver = this.driver): Promise<void> {
    if (driver) await this.leased(false, () => this.sweep(driver));
  }
  private async sweep(driver: KeptDriver): Promise<void> {
    const content = new Set<string>(), code = new Set<string>();
    for (const [key, raw] of await driver.headers()) {
      const h = await decodeHeader(raw, key).catch(() => null);
      // A corrupt header could name anything; keep every blob until it is resolved.
      if (!h) return;
      if (h.content) content.add(hex(h.content.digest));
      for (const r of h.release) code.add(hex(r.digest));
    }
    for (const name of (await driver.contents()).keys()) if (!content.has(name)) await driver.deleteContent(name);
    for (const name of (await driver.codes()).keys()) if (!code.has(name)) await driver.deleteCode(name);
  }

  // Releases the pin `pin` names, and nothing else: a newer pin of the same key keeps its record.
  async unpin(key: string, pin: bigint): Promise<boolean> {
    const driver = this.driver;
    if (!driver) return false;
    const removed = await this.leased(false, async () => {
      const {raw, header: h} = await this.read(driver, key);
      return !!h && h !== 'corrupt' && h.pin === pin && h.state !== 'revoked' && await driver.swap(key, raw, null);
    });
    if (removed) await this.collect(driver);
    return removed;
  }

  // A server Reset, an ambiguous invalidation or lost history: every eligible pin of `caller` is
  // durably suspended before the invalidation is published, so no later transport loss reopens it.
  suspend(caller: Caller | null): Promise<void> {
    this.suspensions++;
    const driver = this.driver;
    if (!driver || !caller) return Promise.resolve();
    return this.invalidate(() => this.rewrite(driver,
      h => sameCaller(h.caller, caller) && h.state === 'eligible' ? {...h, state: 'suspended'} : undefined, 'keep'));
  }

  private invalidate(work: () => Promise<void>): Promise<void> {
    const done = this.invalidating.then(work);
    this.invalidating = done.catch(() => {});
    return done;
  }

  // An account change, Unbound, BindingRevoked or a scope withdrawal: every kept record becomes a
  // tombstone before this resolves. The count moves first, so a staged commit cannot follow it.
  revoke(): Promise<void> {
    this.revocations++;
    const driver = this.driver;
    if (!driver) return Promise.resolve();
    return this.invalidate(async () => {
      await this.rewrite(driver, h => h.state === 'revoked' ? undefined : {
        key: h.key, caller: h.caller, pin: h.pin, generation: h.generation + 1n, state: 'revoked', basis: null,
        release: [], content: null, progress: [], maxBytes: h.maxBytes,
      }, 'delete');
      await this.collect(driver);
    });
  }

  // A header this client cannot read is kept as it is, except by a revocation: no record of an
  // unknown account may outlive one.
  private rewrite(driver: KeptDriver, change: (h: KeptHeader) => KeptHeader | undefined, unreadable: 'keep' | 'delete'): Promise<void> {
    return this.leased(false, async () => {
      for (const [key, bytes] of await driver.headers()) {
        const h = await decodeHeader(bytes, key).catch(() => null);
        const next = h ? change(h) : unreadable === 'delete' ? null : undefined;
        if (next !== undefined) await driver.swap(key, bytes, next && await encodeHeader(next));
      }
    });
  }

  // The device policy for reopening `caller`'s kept images offline. Locking keeps the records;
  // removal deletes them strictly.
  async setOffline(caller: Caller, policy: OfflinePolicy): Promise<void> {
    await this.driver?.setPolicy(caller, policy);
  }
  async remove(caller: Caller): Promise<void> {
    const driver = this.driver;
    if (!driver) return;
    await this.leased(false, async () => {
      for (const [key, bytes] of await driver.headers()) {
        const h = await decodeHeader(bytes, key).catch(() => null);
        if (h && sameCaller(h.caller, caller)) await driver.swap(key, bytes, null);
      }
    });
    await this.collect(driver);
  }

  async list(caller: Caller): Promise<KeptHeader[]> {
    const driver = this.driver, out: KeptHeader[] = [];
    for (const [key, bytes] of await driver?.headers() ?? []) {
      const h = await decodeHeader(bytes, key).catch(() => null);
      if (h && sameCaller(h.caller, caller) && h.state !== 'revoked') out.push(h);
    }
    return out;
  }

  // Cold offline open: the verified code of `release` and the saved data must both match, and the
  // device policy must permit this Caller. Nothing is written. `state` supplies the settled
  // cursors: a saved prefix behind one of them is historical.
  async open(key: string, caller: Caller, release: readonly CodeRef[], state: Installation | null): Promise<OpenResult> {
    const driver = this.driver;
    if (!driver) return {tag: 'Unsupported', capability: 'durable-storage'};
    if (driver.codeBytesMax <= 0) return {tag: 'Unsupported', capability: 'offline-release'};
    // A suspension or revocation already started is durable before anything is read.
    await this.invalidating;
    if (await driver.policy(caller) !== 'allow') return {tag: 'Refused', reason: 'Policy'};
    const {header: h} = await this.read(driver, key);
    if (!h) return {tag: 'Refused', reason: 'NotKept'};
    if (h === 'corrupt') return {tag: 'Refused', reason: 'Corrupt'};
    if (!sameCaller(h.caller, caller) || !state?.caller || !sameCaller(state.caller, caller)) return {tag: 'Refused', reason: 'Caller'};
    if (h.state !== 'eligible') return {tag: 'Refused', reason: h.state === 'revoked' ? 'Revoked' : 'Suspended'};
    if (!sameRelease(h.release, release)) return {tag: 'Refused', reason: 'Release'};
    for (const ref of h.release) {
      const code = await driver.code(ref.digest);
      if (!code) return {tag: 'Refused', reason: 'CodeMissing'};
      if (code.length !== ref.bytes || !equal(await sha256(code), ref.digest)) return {tag: 'Refused', reason: 'CodeCorrupt'};
    }
    const blob = await driver.content(h.content!.digest);
    if (!blob) return {tag: 'Refused', reason: 'DataMissing'};
    if (blob.length !== h.content!.bytes || !equal(await sha256(blob), h.content!.digest)) return {tag: 'Refused', reason: 'DataCorrupt'};
    const content = decodeContent(blob);
    if (!content) return {tag: 'Refused', reason: 'DataCorrupt'};
    const progress = h.progress.map(p => restore(p, state));
    const historical = progress.some(p => p.attestation.tag === 'Unattested') || behind(h, caller, state);
    return {tag: 'Saved', basis: h.basis!, snapshot: content.snapshot, cover: content.cover, progress, pin: h.pin, maxBytes: h.maxBytes, historical};
  }
}

// A saved prefix is attested only by the same Caller, history, generation, token and stream.
function restore(p: Progress, state: Installation): Restored {
  const record = Object.values(state.streams).find(r => r.id?.t === p.proof.stream.t && r.id?.n === p.proof.stream.n);
  const q = record?.ordered;
  const same = !!q && !!record && sameCaller(record.caller, p.proof.caller) && state.generation === p.proof.generation
    && q.history.hi === p.proof.history.hi && q.history.lo === p.proof.history.lo && q.token === p.proof.token;
  return {proof: p.proof, through: p.through, attestation: same ? {tag: 'Through', through: p.through} : {tag: 'Unattested'}};
}

// Only a settled Some(p) of this Caller's queues creates a catch-up obligation; a saved prefix
// that is missing or behind it makes the image historical.
function behind(h: KeptHeader, caller: Caller, state: Installation): boolean {
  const saved = new Map(h.progress.map(p => [proofName(p.proof), p.through]));
  for (const record of Object.values(state.streams)) {
    const q = record.ordered;
    if (!q || q.settled === undefined || !record.id || !sameCaller(record.caller, caller)) continue;
    const through = saved.get(proofName({caller, history: q.history, generation: state.generation, token: q.token, stream: record.id}));
    if (through === undefined || through === null || through < q.settled) return true;
  }
  return false;
}
