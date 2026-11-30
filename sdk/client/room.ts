import type {Clock} from './browser.js';
import type {Caller} from './persistence.js';
import type {Subscription} from './image.js';
import type {Frame, Part, RoomFullReason, Row as SlotRow} from './protocol/frame.js';
import type {Option} from './protocol/codec.js';

export type {RoomFullReason} from './protocol/frame.js';
export type PeerId = number;
export interface ValueCodec<T> { encode(value: T): Uint8Array; decode(bytes: Uint8Array): T }
// A room's State and Message codecs and the bounds runner.room registered.
export interface RoomCodec<S, M> {
  state: ValueCodec<S>; message: ValueCodec<M>; peers: number; spokes: number; stateMax: number; messageMax: number;
}
export interface RoomPeer<S> { readonly caller: Caller; readonly state: S | undefined }
export interface RoomPlayout<S> {
  tick(state: S): number | bigint;
  rate: number;
  minDelayUs: number;
}
// `pastUs` is how far the playout clock stands past the newest state (0 inside history),
// so a caller can extrapolate from `after`. Past the 250 ms horizon the sample is `stale`.
export interface RoomSample<S> {
  readonly before: S; readonly after: S; readonly fraction: number; readonly pastUs: number; readonly stale: boolean;
}

const history = 64;
const maxDelayUs = 250_000;
type Timed<S> = {tick: number; mediaUs: number; state: S};

// The playout delay covers one publication interval plus the arrival jitter, as NetEq's does:
// its buffer span counts the newest packet's duration on top of the arrival-delay quantile it
// targets (webrtc modules/audio_coding/neteq/packet_buffer.cc, PacketBuffer::GetSpanSamples).
// Jitter is the nearest-rank 95th percentile transit above the least, rounded up to the end of
// its millisecond; the interval is the lower median gap between retained states' media times.
function delayUs(transits: readonly number[], states: readonly Timed<unknown>[], minDelayUs: number): number {
  const sorted = [...transits].sort((a, b) => a - b);
  const spread = sorted[Math.ceil(sorted.length * 0.95) - 1] - sorted[0];
  const gaps = states.slice(1).map((s, i) => s.mediaUs - states[i].mediaUs).sort((a, b) => a - b);
  const interval = gaps.length ? gaps[Math.ceil(gaps.length / 2) - 1] : 0;
  return Math.min(maxDelayUs, Math.max(minDelayUs, (Math.floor(spread / 1000) + 1) * 1000 + interval));
}

class PeerPlayout<S> {
  private states: Timed<S>[] = [];
  private transits: number[] = [];
  private originUs = 0;
  private cursor?: {now: number; media: number};

  observe(tick: number, state: S, arrivalUs: number, rate: number, minDelayUs: number): void {
    if (this.states.length && tick < this.states[0].tick) {
      this.states = [];
      this.transits = [];
      this.cursor = undefined;
    }
    const mediaUs = Math.floor(tick * 1_000_000 / rate);
    const point = {tick, mediaUs, state};
    const i = this.states.findIndex(s => s.tick >= tick);
    if (i >= 0) {
      if (this.states[i].tick === tick) this.states[i] = point;
      else this.states.splice(i, 0, point);
      if (this.states.length > history) this.states.shift();
      return;
    }
    this.states.push(point);
    if (this.states.length > history) this.states.shift();
    this.transits.push(arrivalUs - mediaUs);
    if (this.transits.length > history) this.transits.shift();
    this.originUs = Math.min(...this.transits) + delayUs(this.transits, this.states, minDelayUs);
  }

  // The clock runs on through a dry spell, so a gap never adds its length to the delay.
  sample(nowUs: number): RoomSample<S> {
    const now = Math.max(nowUs, this.cursor?.now ?? nowUs);
    let at = now - this.originUs;
    if (this.cursor) {
      const elapsed = now - this.cursor.now;
      const step = Math.floor(elapsed / 10);
      const nominal = this.cursor.media + elapsed;
      at = Math.max(nominal - step, Math.min(at, nominal + step));
    }
    this.cursor = {now, media: at};
    const newest = this.states[this.states.length - 1];
    if (at > newest.mediaUs) {
      const pastUs = at - newest.mediaUs;
      return {before: newest.state, after: newest.state, fraction: 0, pastUs, stale: pastUs > maxDelayUs};
    }
    let previous = this.states[0];
    for (const next of this.states) {
      if (at <= previous.mediaUs) break;
      if (at < next.mediaUs) return {before: previous.state, after: next.state,
        fraction: (at - previous.mediaUs) / (next.mediaUs - previous.mediaUs), pastUs: 0, stale: false};
      previous = next;
    }
    return {before: previous.state, after: previous.state, fraction: 0, pastUs: 0, stale: false};
  }
}
// One change to peers(). `renewed` marks a new roster life (incarnation): every earlier
// peer is in `left` and peer ids start again. `selfChanged` marks a change to this
// membership's peer id. `revision` is the room's after this change, or undefined while
// the roster image is not yet complete.
export interface RoomPeersChange {
  readonly incarnation: string; readonly revision: bigint | undefined; readonly renewed: boolean;
  readonly selfChanged: boolean;
  readonly joined: readonly PeerId[]; readonly left: readonly PeerId[]; readonly set: readonly PeerId[];
}
export interface RoomHandlers<S, M> {
  onPeers?: (peers: ReadonlyMap<PeerId, RoomPeer<S>>, change: RoomPeersChange) => void;
  // Every change to this membership's peer id, including undefined when a session end,
  // a Denied grant, a full room or a membership image without an admission clears it.
  // `previous` is the id it replaces.
  onSeat?: (self: PeerId | undefined, previous: PeerId | undefined) => void;
  onMessage?: (from: PeerId, message: M, direct: boolean) => void;
  /** Runs before any onMessage callback for the same Part. */
  onGap?: (dropped: number) => void;
  onLost?: (dropped: number) => void;
  onFull?: (reason: RoomFullReason) => void;
}
export interface LiveRoom<S, M, V = Uint8Array, Slots extends object = Record<number, SlotRow>,
  Keys extends Record<keyof Slots, unknown> = Record<keyof Slots, Uint8Array>> extends Subscription<V, Slots, Keys> {
  // This membership's peer id; undefined while waiting, full or reconnecting.
  readonly self: PeerId | undefined;
  readonly full: boolean;
  // The roster's life, 32 hex digits of its 16 bytes; (incarnation, peer) names one admission.
  readonly incarnation: string | undefined;
  // The membership revision at which peers() is complete; undefined while an image is partial.
  readonly revision: bigint | undefined;
  playout(options: RoomPlayout<S>): void;
  sample(peer: PeerId, nowUs: number): RoomSample<S> | undefined;
  peers(): ReadonlyMap<PeerId, RoomPeer<S>>;
  set(state: S | undefined): void;
  send(message: M, to?: PeerId): void;
  leave(): void;
}

// A session's room send credit (RUNNER-SPEC §4 "Send credit"): the `Send` frames it may
// write, and those it has written. Both begin again with each session.
export class SendCredit {
  private total = 0n;
  private sent = 0n;
  raise(total: bigint): void { if (total > this.total) this.total = total; }
  take(): boolean {
    if (this.sent >= this.total) return false;
    this.sent += 1n;
    return true;
  }
  reset(): void { this.total = this.sent = 0n; }
}

// What a room borrows from its client's session.
export interface LiveLink {
  ready(): boolean;
  backlog(): number;
  pacing: RoomPacing;
  write(frame: Frame): void;
  clock: Pick<Clock, 'set' | 'clear' | 'monotonicUs'>;
}
export type Decoded = [states: [number, unknown, number | undefined][], msgs: [number, unknown, boolean][]];

// The 16 incarnation bytes, in order, from the two little-endian words that carry them.
export function incarnationHex([low, high]: [bigint, bigint]): string {
  let hex = '';
  for (const word of [low, high]) for (let i = 0n; i < 64n; i += 8n) hex += ((word >> i) & 0xffn).toString(16).padStart(2, '0');
  return hex;
}

export interface RoomPacing { readonly checkMs: number; readonly threshold: number }

export class RoomMember {
  self?: number;
  full = false;
  incarnation?: string;
  revision?: bigint;
  readonly peers = new Map<number, RoomPeer<unknown>>();
  private options?: RoomPlayout<unknown>;
  private readonly tracks = new Map<PeerId, PeerPlayout<unknown>>();
  // Peers a new membership's image has not yet shown; absent at its snapshot means left.
  private unconfirmed?: Set<number>;
  // The newest set() value, and whether this membership has not been sent it.
  private stored?: Option<Uint8Array>;
  private owed = false;
  // Only a Join membership may set a state; a Spoke's or Watch's Set is dropped by the server.
  private join = false;
  private timer?: unknown;
  constructor(private readonly codec: RoomCodec<unknown, unknown>,
    private readonly handlers: RoomHandlers<unknown, unknown>,
    private readonly link: LiveLink, private readonly sub: {readonly wireId?: number; readonly handle: number; readonly active: boolean},
    private readonly credit: SendCredit) {}

  // Throws when a state or message does not decode; nothing is applied then.
  decode(part: Part): Decoded {
    const states: Decoded[0] = part.states.map(([peer, raw]) => {
      const state = raw.tag === 'Some' ? this.codec.state.decode(raw.value) : undefined;
      if (!this.options || state === undefined) return [peer, state, undefined];
      const tick = Number(this.options.tick(state));
      if (!Number.isInteger(tick) || tick < 0 || tick > 0xffff_ffff) {
        throw new RangeError('room playout tick must be a u32');
      }
      return [peer, state, tick];
    });
    return [states, part.msgs.map(([from, direct, raw]) => [from, this.codec.message.decode(raw), direct])];
  }
  // Joined, then states, then messages, then left (one Part, in order). A Part from
  // another incarnation replaces the roster. A `Complete` Part on the same incarnation
  // starts a new membership's image: a peer it shows continues, and one it has not shown
  // by the Part with `snapshot` set has left.
  apply(part: Part, [states, msgs]: Decoded): void {
    const joined: number[] = [], set = new Set<number>(), left: number[] = [];
    let renewed = false;
    const before = this.revision, seatBefore = this.self;
    const fullReason = part.kind.tag === 'Waiting' ? part.kind.value : undefined;
    if (part.kind.tag === 'Complete') {
      const you = part.kind.value;
      this.self = you.tag === 'Some' ? you.value : undefined;
      this.full = false;
      if (you.tag === 'Some') this.owed = this.stored !== undefined;
    }
    if (!fullReason) {
      const incarnation = incarnationHex(part.incarnation);
      if (incarnation !== this.incarnation) {
        renewed = true;
        left.push(...this.peers.keys());
        this.peers.clear();
        this.unconfirmed = undefined;
        this.incarnation = incarnation;
        this.revision = undefined;
      } else if (part.kind.tag === 'Complete') {
        this.unconfirmed = new Set(this.peers.keys());
        this.revision = undefined;
      }
    }
    if (renewed || fullReason) this.tracks.clear();
    const arrivalUs = this.options && states.length
      ? (this.link.clock.monotonicUs?.() ?? Math.floor(performance.now() * 1000)) : 0;
    for (const [peer, caller] of part.joined) {
      // A continued peer is shown again with its current state, so the old one is dropped.
      this.tracks.delete(peer);
      const known = this.peers.get(peer);
      this.unconfirmed?.delete(peer);
      this.peers.set(peer, {caller, state: undefined});
      if (!known) joined.push(peer); else if (known.state !== undefined) set.add(peer);
    }
    for (const [peer, state, tick] of states) {
      const known = this.peers.get(peer);
      if (!known) continue;
      this.peers.set(peer, {caller: known.caller, state});
      set.add(peer);
      if (!this.options || tick === undefined) { this.tracks.delete(peer); continue; }
      const track = this.tracks.get(peer) ?? new PeerPlayout();
      track.observe(tick, state, arrivalUs, this.options.rate, this.options.minDelayUs);
      this.tracks.set(peer, track);
    }
    if (part.gap > 0 && this.sub.active) this.handlers.onGap?.(part.gap);
    for (const [from, message, direct] of msgs) {
      if (!this.sub.active) return;
      this.handlers.onMessage?.(from, message, direct);
    }
    for (const peer of part.left) if (this.peers.delete(peer)) { left.push(peer); set.delete(peer); }
    if (part.snapshot && !fullReason) {
      for (const peer of this.unconfirmed ?? []) { this.peers.delete(peer); left.push(peer); set.delete(peer); }
      this.unconfirmed = undefined;
      this.revision = part.revision;
    }
    for (const peer of left) if (!this.peers.has(peer)) this.tracks.delete(peer);
    if (fullReason) { this.full = true; this.self = undefined; }
    if (!this.sub.active) return;
    const selfChanged = seatBefore !== this.self;
    if (selfChanged) this.handlers.onSeat?.(this.self, seatBefore);
    if (selfChanged || renewed || joined.length || set.size || left.length || this.revision !== before) {
      this.handlers.onPeers?.(this.peers, {incarnation: this.incarnation!, revision: this.revision, renewed, selfChanged, joined, left, set: [...set]});
    }
    if (part.lost > 0) this.handlers.onLost?.(part.lost);
    if (fullReason) this.handlers.onFull?.(fullReason);
    this.flush();
  }
  // A lost membership drops its roster. The latest local state can be sent again
  // when a new membership is admitted.
  end(): void { this.clearMembership()?.(); }
  // The committed Grant value: a stored state is sent once a Join membership holds a seat.
  regrant(join: boolean): void {
    this.join = join;
    this.flush();
  }

  clearMembership(): (() => void) | undefined {
    const seatBefore = this.self;
    this.self = undefined; this.full = false;
    this.peers.clear(); this.unconfirmed = undefined; this.incarnation = undefined; this.revision = undefined;
    this.owed = this.stored !== undefined;
    this.drop();
    const handler = this.handlers.onSeat;
    if (seatBefore !== undefined && handler) return () => handler.call(this.handlers, undefined, seatBefore);
  }
  playout(options: RoomPlayout<unknown>): void {
    const {rate, minDelayUs} = options;
    if (!Number.isInteger(rate) || rate < 1 || rate > 1_000_000 ||
        !Number.isInteger(minDelayUs) || minDelayUs < 0 || minDelayUs > maxDelayUs) {
      throw new RangeError('room playout requires 1..1000000 ticks/s and 0..250000 us minimum delay');
    }
    this.options = {...options};
    this.tracks.clear();
  }
  drop(): void {
    this.tracks.clear();
    if (this.timer !== undefined) { this.link.clock.clear(this.timer); this.timer = undefined; }
  }
  flush(): void {
    if (!this.owed || !this.join || this.self === undefined || this.sub.wireId === undefined || !this.link.ready()) return;
    if (this.link.backlog() >= this.link.pacing.threshold) {
      this.timer ??= this.link.clock.set(() => { this.timer = undefined; this.flush(); }, this.link.pacing.checkMs);
      return;
    }
    this.owed = false;
    this.link.write({tag: 'Set', values: [this.sub.handle, this.stored!]});
  }
  set(state: unknown): void {
    if (!this.sub.active) return;
    const raw = state === undefined ? undefined : this.codec.state.encode(state);
    const max = this.codec.stateMax;
    if (raw && raw.length > max) throw new RangeError(`room state is ${raw.length} bytes; the room allows ${max}`);
    this.stored = raw ? {tag: 'Some', value: raw} : {tag: 'None'};
    this.owed = true;
    this.flush();
  }
  send(message: unknown, to?: PeerId): void {
    if (!this.sub.active) return;
    const raw = this.codec.message.encode(message), max = this.codec.messageMax;
    if (raw.length > max) throw new RangeError(`room message is ${raw.length} bytes; the room allows ${max}`);
    if (this.self === undefined || this.sub.wireId === undefined || !this.link.ready()
      || this.link.backlog() > this.link.pacing.threshold || !this.credit.take()) {
      this.handlers.onLost?.(1); return;
    }
    this.link.write({tag: 'Send', values: [this.sub.handle, to === undefined ? {tag: 'None'} : {tag: 'Some', value: to}, raw]});
  }
  // The room's handle: the subscription's, plus the membership.
  handle<T extends {unsubscribe(): void}>(base: T): T {
    const member = this;
    return Object.defineProperties(base, {
      self: {get: () => member.self},
      full: {get: () => member.full},
      incarnation: {get: () => member.incarnation},
      revision: {get: () => member.revision},
      playout: {value: (options: RoomPlayout<unknown>) => member.playout(options)},
      sample: {value: (peer: PeerId, nowUs: number) => member.tracks.get(peer)?.sample(nowUs)},
      peers: {value: () => member.peers},
      set: {value: (state: unknown) => member.set(state)},
      send: {value: (message: unknown, to?: PeerId) => member.send(message, to)},
      leave: {value: () => base.unsubscribe()},
    });
  }
}
