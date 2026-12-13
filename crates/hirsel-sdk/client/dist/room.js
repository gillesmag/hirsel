/**
 * @import {Clock} from './browser.js'
 */
/**
 * @import {Caller} from './persistence.js'
 */
/**
 * @import {Subscription} from './image.js'
 */
/**
 * @import {Frame, Part, RoomFullReason, Row as SlotRow} from './protocol/frame.js'
 */
/**
 * @import {Option} from './protocol/codec.js'
 */
/**
 * @import {RoundTrip} from './round-trip.js'
 */
/**
 * @typedef {number} PeerId
 */
/**
 * @template T
 * @typedef {{ encode(value: T): Uint8Array; decode(bytes: Uint8Array): T }} ValueCodec
 */
/**
 * @template S
 * @template M
 * @typedef {{ state: ValueCodec<S>; message: ValueCodec<M>; peers: number; spokes: number; stateMax: number; messageMax: number }} RoomCodec
 */
/**
 * @template S
 * @typedef {{ readonly caller: Caller; readonly state: S | undefined }} RoomPeer
 */
/**
 * @template S
 * @typedef {{ tick(state: S): number | bigint; rate: number; minDelayUs: number }} RoomPlayout
 */
/**
 * @template S
 * @typedef {{ readonly before: S; readonly after: S; readonly fraction: number; readonly pastUs: number; readonly stale: boolean }} RoomSample
 */
const history = 64;
const maxDelayUs = 250_000;
/**
 * @template S
 * @typedef {{tick: number; mediaUs: number; state: S}} Timed
 */
// The playout delay covers one publication interval plus the arrival jitter: the buffer span
// counts the newest state's duration on top of the arrival-delay quantile it targets.
// Jitter is the nearest-rank 95th percentile transit above the least, rounded up to the end of
// its millisecond; the interval is the lower median gap between retained states' media times.
/**
 * @param {readonly number[]} transits
 * @param {readonly Timed<unknown>[]} states
 * @param {number} minDelayUs
 * @returns {number}
 */
function delayUs(transits, states, minDelayUs) {
    const sorted = [...transits].sort((a, b) => a - b);
    const spread = sorted[Math.ceil(sorted.length * 0.95) - 1] - sorted[0];
    const gaps = states.slice(1).map((s, i) => s.mediaUs - states[i].mediaUs).sort((a, b) => a - b);
    const interval = gaps.length ? gaps[Math.ceil(gaps.length / 2) - 1] : 0;
    return Math.min(maxDelayUs, Math.max(minDelayUs, (Math.floor(spread / 1000) + 1) * 1000 + interval));
}
// One encoded value and its single decode, shared by peers() and the playout.
/**
 * @template S
 */
export class Encoded {
    raw;
    decode;
    /**
     * @type {(S) | undefined}
     */
    value;
    /**
     * @param {Uint8Array | undefined} raw
     * @param {(bytes: Uint8Array) => S} decode
     */
    constructor(raw, decode) {
        this.raw = raw;
        this.decode = decode;
    }
    /**
     * @returns {boolean}
     */
    get decoded() { return this.raw === undefined; }
    /**
     * @returns {S}
     */
    get() {
        if (this.raw) {
            this.value = this.decode(this.raw);
            this.raw = undefined;
        }
        return (/**
         * @type {S}
         */
        (this.value));
    }
}
/**
 * @template S
 * @implements {RoomPeer<S>}
 */
class Peer {
    caller;
    encoded;
    /**
     * @param {Caller} caller
     * @param {Encoded<S>} [encoded]
     */
    constructor(caller, encoded) {
        this.caller = caller;
        this.encoded = encoded;
    }
    /**
     * @returns {boolean}
     */
    get stated() { return this.encoded !== undefined; }
    /**
     * @returns {S | undefined}
     */
    get state() { return this.encoded?.get(); }
}
/**
 * @template S
 */
class PeerPlayout {
    /**
     * @type {Timed<S>[]}
     */
    states = [];
    /**
     * @type {number[]}
     */
    transits = [];
    originUs = 0;
    /**
     * @type {({now: number; media: number}) | undefined}
     */
    cursor;
    // The newest state not yet sampled. State is latest-wins, so one it replaced is never decoded.
    /**
     * @type {({encoded: Encoded<S>; arrivalUs: number}) | undefined}
     */
    pending;
    // Throws when the pending state does not decode or its tick is not a u32; it stays pending.
    /**
     * @param {RoomPlayout<S>} arg0
     * @returns {void}
     */
    take({ tick, rate, minDelayUs }) {
        if (!this.pending)
            return;
        const state = this.pending.encoded.get(), at = Number(tick(state));
        if (!Number.isInteger(at) || at < 0 || at > 0xffff_ffff)
            throw new RangeError('room playout tick must be a u32');
        this.observe(at, state, this.pending.arrivalUs, rate, minDelayUs);
        this.pending = undefined;
    }
    /**
     * @param {number} tick
     * @param {S} state
     * @param {number} arrivalUs
     * @param {number} rate
     * @param {number} minDelayUs
     * @returns {void}
     */
    observe(tick, state, arrivalUs, rate, minDelayUs) {
        if (this.states.length && tick < this.states[0].tick) {
            this.states = [];
            this.transits = [];
            this.cursor = undefined;
        }
        const mediaUs = Math.floor(tick * 1_000_000 / rate);
        const point = { tick, mediaUs, state };
        const i = this.states.findIndex(s => s.tick >= tick);
        if (i >= 0) {
            if (this.states[i].tick === tick)
                this.states[i] = point;
            else
                this.states.splice(i, 0, point);
            if (this.states.length > history)
                this.states.shift();
            return;
        }
        this.states.push(point);
        if (this.states.length > history)
            this.states.shift();
        this.transits.push(arrivalUs - mediaUs);
        if (this.transits.length > history)
            this.transits.shift();
        this.originUs = Math.min(...this.transits) + delayUs(this.transits, this.states, minDelayUs);
    }
    // The clock runs on through a dry spell, so a gap never adds its length to the delay.
    /**
     * @param {number} nowUs
     * @returns {RoomSample<S>}
     */
    sample(nowUs) {
        const now = Math.max(nowUs, this.cursor?.now ?? nowUs);
        let at = now - this.originUs;
        if (this.cursor) {
            const elapsed = now - this.cursor.now;
            const step = Math.floor(elapsed / 10);
            const nominal = this.cursor.media + elapsed;
            at = Math.max(nominal - step, Math.min(at, nominal + step));
        }
        this.cursor = { now, media: at };
        const newest = this.states[this.states.length - 1];
        if (at > newest.mediaUs) {
            const pastUs = at - newest.mediaUs;
            return { before: newest.state, after: newest.state, fraction: 0, pastUs, stale: pastUs > maxDelayUs };
        }
        let previous = this.states[0];
        for (const next of this.states) {
            if (at <= previous.mediaUs)
                break;
            if (at < next.mediaUs)
                return { before: previous.state, after: next.state,
                    fraction: (at - previous.mediaUs) / (next.mediaUs - previous.mediaUs), pastUs: 0, stale: false };
            previous = next;
        }
        return { before: previous.state, after: previous.state, fraction: 0, pastUs: 0, stale: false };
    }
}
// The playout of a set of peers from their encoded states. A Room keeps one behind
// `room.sample`. A thread that does not own the link keeps its own and feeds it the
// `onPeerState` values posted to it.
/**
 * @template S
 */
export class RoomPlayouts {
    decode;
    tracks = (/**
     * @type {Map<number, PeerPlayout<S>>}
     */
    (new Map()));
    /**
     * @type {RoomPlayout<S>}
     */
    options;
    /**
     * @param {(bytes: Uint8Array) => S} decode
     * @param {RoomPlayout<S>} options
     */
    constructor(decode, options) {
        this.decode = decode;
        const { rate, minDelayUs } = options;
        if (!Number.isInteger(rate) || rate < 1 || rate > 1_000_000 ||
            !Number.isInteger(minDelayUs) || minDelayUs < 0 || minDelayUs > maxDelayUs) {
            throw new RangeError('room playout requires 1..1000000 ticks/s and 0..250000 us minimum delay');
        }
        this.options = { ...options };
    }
    // Keeps `encoded` as the peer's newest state and decodes nothing; `sample` decodes it once.
    // A state replaced before any sample is never decoded and never observed. The bytes are
    // retained, not copied. undefined is a cleared state and ends the peer's playout.
    /**
     * @param {PeerId} peer
     * @param {Uint8Array | undefined} encoded
     * @param {number} arrivalUs
     * @returns {void}
     */
    observe(peer, encoded, arrivalUs) {
        if (encoded)
            this.share(peer, new Encoded(encoded, this.decode), arrivalUs);
        else
            this.tracks.delete(peer);
    }
    /**
     * @param {PeerId} peer
     * @param {Encoded<S>} encoded
     * @param {number} arrivalUs
     * @returns {void}
     */
    share(peer, encoded, arrivalUs) {
        let track = this.tracks.get(peer);
        if (!track)
            this.tracks.set(peer, track = new PeerPlayout());
        // A replaced state the application already read costs no decode, so it is still observed.
        // One with a tick outside u32 is skipped here; it throws only from a sample.
        if (track.pending?.encoded.decoded)
            try {
                track.take(this.options);
            }
            catch { /* skipped */ }
        track.pending = { encoded, arrivalUs };
    }
    /**
     * @param {PeerId} peer
     * @param {number} nowUs
     * @returns {RoomSample<S> | undefined}
     */
    sample(peer, nowUs) {
        const track = this.tracks.get(peer);
        if (!track)
            return;
        track.take(this.options);
        return track.sample(nowUs);
    }
    /**
     * @param {PeerId} peer
     * @returns {void}
     */
    delete(peer) { this.tracks.delete(peer); }
    /**
     * @returns {void}
     */
    clear() { this.tracks.clear(); }
}
/**
 * @typedef {{ readonly incarnation: string; readonly revision: bigint | undefined; readonly renewed: boolean; readonly selfChanged: boolean; readonly joined: readonly PeerId[]; readonly left: readonly PeerId[]; readonly set: readonly PeerId[] }} RoomPeersChange
 */
/**
 * @template S
 * @template M
 * @typedef {{ onPeers?: (peers: ReadonlyMap<PeerId, RoomPeer<S>>, change: RoomPeersChange) => void; onSeat?: (self: PeerId | undefined, previous: PeerId | undefined) => void; onPeerState?: (peer: PeerId, encoded: Uint8Array | undefined, arrivalUs: number) => void; onMessage?: (from: PeerId, message: M, direct: boolean) => void; onGap?: (dropped: number) => void; onLost?: (dropped: number) => void; onFull?: (reason: RoomFullReason) => void }} RoomHandlers
 */
/**
 * @template S
 * @template M
 * @template [V=Uint8Array]
 * @template {object} [Slots=Record<number, SlotRow>]
 * @template {Record<keyof Slots, unknown>} [Keys=Record<keyof Slots, Uint8Array>]
 * @typedef {Subscription<V, Slots, Keys> & { readonly self: PeerId | undefined; readonly full: boolean; readonly incarnation: string | undefined; readonly revision: bigint | undefined; readonly roundTrip: RoundTrip | undefined; playout(options: RoomPlayout<S>): void; sample(peer: PeerId, nowUs: number): RoomSample<S> | undefined; peers(): ReadonlyMap<PeerId, RoomPeer<S>>; set(state: S | undefined): void; send(message: M, to?: PeerId): void; leave(): void }} LiveRoom
 */
// A session's room send credit (RUNNER-SPEC §4 "Send credit"): the `Send` frames it may
// write, and those it has written. Both begin again with each session.
export class SendCredit {
    total = 0n;
    sent = 0n;
    /**
     * @param {bigint} total
     * @returns {void}
     */
    raise(total) { if (total > this.total)
        this.total = total; }
    /**
     * @returns {boolean}
     */
    take() {
        if (this.sent >= this.total)
            return false;
        this.sent += 1n;
        return true;
    }
    /**
     * @returns {void}
     */
    reset() { this.total = this.sent = 0n; }
}
/**
 * @typedef {{ ready(): boolean; backlog(): number; pacing: RoomPacing; write(frame: Frame): void; clock: Pick<Clock, 'set' | 'clear' | 'monotonicUs'>; roundTrip(): RoundTrip | undefined }} LiveLink
 */
/**
 * @typedef {[from: number, message: unknown, direct: boolean][]} Messages
 */
// The 16 incarnation bytes, in order, from the two little-endian words that carry them.
/**
 * @param {[bigint, bigint]} arg0
 * @returns {string}
 */
export function incarnationHex([low, high]) {
    let hex = '';
    for (const word of [low, high])
        for (let i = 0n; i < 64n; i += 8n)
            hex += ((word >> i) & 0xffn).toString(16).padStart(2, '0');
    return hex;
}
/**
 * @typedef {{ readonly checkMs: number; readonly threshold: number }} RoomPacing
 */
export class RoomMember {
    codec;
    handlers;
    link;
    sub;
    credit;
    /**
     * @type {(number) | undefined}
     */
    self;
    full = false;
    /**
     * @type {(string) | undefined}
     */
    incarnation;
    /**
     * @type {(bigint) | undefined}
     */
    revision;
    peers = (/**
     * @type {Map<number, RoomPeer<unknown>>}
     */
    (new Map()));
    /**
     * @type {(RoomPlayouts<unknown>) | undefined}
     */
    tracks;
    decodeState = (/**
     * @param {Uint8Array} bytes
     * @returns {unknown}
     */
    (bytes) => this.codec.state.decode(bytes));
    // Peers a new membership's image has not yet shown; absent at its snapshot means left.
    /**
     * @type {(Set<number>) | undefined}
     */
    unconfirmed;
    // The newest set() value, and whether this membership has not been sent it.
    /**
     * @type {(Option<Uint8Array>) | undefined}
     */
    stored;
    owed = false;
    // Only a Join membership may set a state; a Spoke's or Watch's Set is dropped by the server.
    join = false;
    /**
     * @type {(unknown) | undefined}
     */
    timer;
    /**
     * @param {RoomCodec<unknown, unknown>} codec
     * @param {RoomHandlers<unknown, unknown>} handlers
     * @param {LiveLink} link
     * @param {{readonly wireId?: number; readonly handle: number; readonly active: boolean}} sub
     * @param {SendCredit} credit
     */
    constructor(codec, handlers, link, sub, credit) {
        this.codec = codec;
        this.handlers = handlers;
        this.link = link;
        this.sub = sub;
        this.credit = credit;
    }
    // Throws when a message does not decode; nothing is applied then. States stay encoded.
    /**
     * @param {Part} part
     * @returns {Messages}
     */
    messages(part) {
        if (part.tag === 'Waiting')
            return [];
        const update = part.tag === 'Complete' ? part.values[2] : part.values[1];
        return update.msgs.map(([from, direct, raw]) => [from, this.codec.message.decode(raw), direct]);
    }
    // Joined, then states, then messages, then left (one Part, in order). A Part from
    // another incarnation replaces the roster. A `Complete` Part on the same incarnation
    // starts a new membership's image: a peer it shows continues, and one it has not shown
    // by the Part with `snapshot` set has left.
    /**
     * @param {Part} part
     * @param {Messages} msgs
     * @returns {void}
     */
    apply(part, msgs) {
        const seatBefore = this.self;
        if (part.tag === 'Waiting') {
            this.tracks?.clear();
            this.full = true;
            this.self = undefined;
            if (!this.sub.active)
                return;
            const selfChanged = seatBefore !== this.self;
            if (selfChanged) {
                this.handlers.onSeat?.(this.self, seatBefore);
                this.handlers.onPeers?.(this.peers, { incarnation: (/**
                     * @type {string}
                     */
                    (this.incarnation)), revision: this.revision, renewed: false, selfChanged, joined: [], left: [], set: [] });
            }
            this.handlers.onFull?.(part.values[1]);
            return;
        }
        /**
         * @type {number[]}
         */
        const joined = [];
        const set = (/**
         * @type {Set<number>}
         */
        (new Set()));
        /**
         * @type {number[]}
         */
        const left = [];
        let renewed = false;
        const before = this.revision;
        const update = part.tag === 'Complete' ? part.values[2] : part.values[1];
        if (part.tag === 'Complete') {
            const you = part.values[1];
            this.self = you.tag === 'Some' ? you.value : undefined;
            this.full = false;
            if (you.tag === 'Some')
                this.owed = this.stored !== undefined;
        }
        const incarnation = incarnationHex(update.incarnation);
        if (incarnation !== this.incarnation) {
            renewed = true;
            left.push(...this.peers.keys());
            this.peers.clear();
            this.unconfirmed = undefined;
            this.incarnation = incarnation;
            this.revision = undefined;
        }
        else if (part.tag === 'Complete') {
            this.unconfirmed = new Set(this.peers.keys());
            this.revision = undefined;
        }
        if (renewed)
            this.tracks?.clear();
        const arrivalUs = (this.tracks || this.handlers.onPeerState) && update.states.length
            ? (this.link.clock.monotonicUs?.() ?? Math.floor(performance.now() * 1000)) : 0;
        for (const [peer, caller] of update.joined) {
            // A continued peer is shown again with its current state, so the old one is dropped.
            this.tracks?.delete(peer);
            const known = this.peers.get(peer);
            this.unconfirmed?.delete(peer);
            this.peers.set(peer, new Peer(caller));
            if (!known)
                joined.push(peer);
            else if (((/**
             * @type {Peer<unknown>}
             */
            (known))).stated)
                set.add(peer);
        }
        for (const [peer, raw] of update.states) {
            const known = this.peers.get(peer);
            if (!known)
                continue;
            const encoded = raw.tag === 'Some' ? new Encoded(raw.value, this.decodeState) : undefined;
            this.peers.set(peer, new Peer(known.caller, encoded));
            set.add(peer);
            if (encoded)
                this.tracks?.share(peer, encoded, arrivalUs);
            else
                this.tracks?.delete(peer);
            if (this.sub.active)
                this.handlers.onPeerState?.(peer, raw.tag === 'Some' ? raw.value : undefined, arrivalUs);
        }
        if (update.gap > 0 && this.sub.active)
            this.handlers.onGap?.(update.gap);
        for (const [from, message, direct] of msgs) {
            if (!this.sub.active)
                return;
            this.handlers.onMessage?.(from, message, direct);
        }
        for (const peer of update.left)
            if (this.peers.delete(peer)) {
                left.push(peer);
                set.delete(peer);
            }
        if (update.snapshot) {
            for (const peer of this.unconfirmed ?? []) {
                this.peers.delete(peer);
                left.push(peer);
                set.delete(peer);
            }
            this.unconfirmed = undefined;
            this.revision = update.revision;
        }
        for (const peer of left)
            if (!this.peers.has(peer))
                this.tracks?.delete(peer);
        if (!this.sub.active)
            return;
        const selfChanged = seatBefore !== this.self;
        if (selfChanged)
            this.handlers.onSeat?.(this.self, seatBefore);
        if (selfChanged || renewed || joined.length || set.size || left.length || this.revision !== before) {
            this.handlers.onPeers?.(this.peers, { incarnation: (/**
                 * @type {string}
                 */
                (this.incarnation)), revision: this.revision, renewed, selfChanged, joined, left, set: [...set] });
        }
        if (update.lost > 0)
            this.handlers.onLost?.(update.lost);
        this.flush();
    }
    // A lost membership drops its roster. The latest local state can be sent again
    // when a new membership is admitted.
    /**
     * @returns {void}
     */
    end() { this.clearMembership()?.(); }
    // The committed Grant value: a stored state is sent once a Join membership holds a seat.
    /**
     * @param {boolean} join
     * @returns {void}
     */
    regrant(join) {
        this.join = join;
        this.flush();
    }
    /**
     * @returns {(() => void) | undefined}
     */
    clearMembership() {
        const seatBefore = this.self;
        this.self = undefined;
        this.full = false;
        this.peers.clear();
        this.unconfirmed = undefined;
        this.incarnation = undefined;
        this.revision = undefined;
        this.owed = this.stored !== undefined;
        this.drop();
        const handler = this.handlers.onSeat;
        if (seatBefore !== undefined && handler)
            return () => handler.call(this.handlers, undefined, seatBefore);
    }
    /**
     * @param {RoomPlayout<unknown>} options
     * @returns {void}
     */
    playout(options) {
        this.tracks = new RoomPlayouts(this.decodeState, options);
    }
    /**
     * @returns {void}
     */
    drop() {
        this.tracks?.clear();
        if (this.timer !== undefined) {
            this.link.clock.clear(this.timer);
            this.timer = undefined;
        }
    }
    /**
     * @returns {void}
     */
    flush() {
        if (!this.owed || !this.join || this.self === undefined || this.sub.wireId === undefined || !this.link.ready())
            return;
        if (this.link.backlog() >= this.link.pacing.threshold) {
            this.timer ??= this.link.clock.set(() => { this.timer = undefined; this.flush(); }, this.link.pacing.checkMs);
            return;
        }
        this.owed = false;
        this.link.write({ tag: 'Set', values: [this.sub.handle, (/**
                 * @type {Option<Uint8Array<ArrayBufferLike>>}
                 */
                (this.stored))] });
    }
    /**
     * @param {unknown} state
     * @returns {void}
     */
    set(state) {
        if (!this.sub.active)
            return;
        const raw = state === undefined ? undefined : this.codec.state.encode(state);
        const max = this.codec.stateMax;
        if (raw && raw.length > max)
            throw new RangeError(`room state is ${raw.length} bytes; the room allows ${max}`);
        this.stored = raw ? { tag: 'Some', value: raw } : { tag: 'None' };
        this.owed = true;
        this.flush();
    }
    /**
     * @param {unknown} message
     * @param {PeerId} [to]
     * @returns {void}
     */
    send(message, to) {
        if (!this.sub.active)
            return;
        const raw = this.codec.message.encode(message), max = this.codec.messageMax;
        if (raw.length > max)
            throw new RangeError(`room message is ${raw.length} bytes; the room allows ${max}`);
        if (this.self === undefined || this.sub.wireId === undefined || !this.link.ready()
            || this.link.backlog() > this.link.pacing.threshold || !this.credit.take()) {
            this.handlers.onLost?.(1);
            return;
        }
        this.link.write({ tag: 'Send', values: [this.sub.handle, to === undefined ? { tag: 'None' } : { tag: 'Some', value: to }, raw] });
    }
    // The room's handle: the subscription's, plus the membership.
    /**
     * @template {{unsubscribe(): void}} T
     * @param {T} base
     * @returns {T}
     */
    handle(base) {
        const member = this;
        return Object.defineProperties(base, {
            self: { get: () => member.self },
            full: { get: () => member.full },
            incarnation: { get: () => member.incarnation },
            revision: { get: () => member.revision },
            roundTrip: { get: () => member.link.roundTrip() },
            playout: { value: (/**
                 * @param {RoomPlayout<unknown>} options
                 */
                (options) => member.playout(options)) },
            sample: { value: (/**
                 * @param {PeerId} peer
                 * @param {number} nowUs
                 */
                (peer, nowUs) => member.tracks?.sample(peer, nowUs)) },
            peers: { value: () => member.peers },
            set: { value: (/**
                 * @param {unknown} state
                 */
                (state) => member.set(state)) },
            send: { value: (/**
                 * @param {unknown} message
                 * @param {PeerId} [to]
                 */
                (message, to) => member.send(message, to)) },
            leave: { value: () => base.unsubscribe() },
        });
    }
}
