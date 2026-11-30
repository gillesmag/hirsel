// The 16 incarnation bytes, in order, from the two little-endian words that carry them.
export function incarnationHex([low, high]) {
    let hex = '';
    for (const word of [low, high])
        for (let i = 0n; i < 64n; i += 8n)
            hex += ((word >> i) & 0xffn).toString(16).padStart(2, '0');
    return hex;
}
export class RoomMember {
    codec;
    handlers;
    link;
    sub;
    self;
    full = false;
    incarnation;
    revision;
    peers = new Map();
    // Peers a new membership's image has not yet shown; absent at its snapshot means left.
    unconfirmed;
    // The newest set() value, and whether this membership has not been sent it.
    stored;
    owed = false;
    timer;
    constructor(codec, handlers, link, sub) {
        this.codec = codec;
        this.handlers = handlers;
        this.link = link;
        this.sub = sub;
    }
    // Throws when a state or message does not decode; nothing is applied then.
    decode(part) {
        return [part.states.map(([peer, raw]) => [peer, raw.tag === 'Some' ? this.codec.state.decode(raw.value) : undefined]),
            part.msgs.map(([from, direct, raw]) => [from, this.codec.message.decode(raw), direct])];
    }
    // Joined, then states, then messages, then left (one Part, in order). A Part from
    // another incarnation replaces the roster. A `Complete` Part on the same incarnation
    // starts a new membership's image: a peer it shows continues, and one it has not shown
    // by the Part with `snapshot` set has left.
    apply(part, [states, msgs]) {
        const joined = [], set = new Set(), left = [];
        let renewed = false;
        const before = this.revision, seatBefore = this.self;
        const full = part.kind.tag === 'Delta' && part.kind.value;
        if (part.kind.tag === 'Complete') {
            const you = part.kind.value;
            this.self = you.tag === 'Some' ? you.value : undefined;
            this.full = false;
            if (you.tag === 'Some')
                this.owed = this.stored !== undefined;
        }
        if (!full) {
            const incarnation = incarnationHex(part.incarnation);
            if (incarnation !== this.incarnation) {
                renewed = true;
                left.push(...this.peers.keys());
                this.peers.clear();
                this.unconfirmed = undefined;
                this.incarnation = incarnation;
                this.revision = undefined;
            }
            else if (part.kind.tag === 'Complete') {
                this.unconfirmed = new Set(this.peers.keys());
                this.revision = undefined;
            }
        }
        for (const [peer, caller] of part.joined) {
            // A continued peer is shown again with its current state, so the old one is dropped.
            const known = this.peers.get(peer);
            this.unconfirmed?.delete(peer);
            this.peers.set(peer, { caller, state: undefined });
            if (!known)
                joined.push(peer);
            else if (known.state !== undefined)
                set.add(peer);
        }
        for (const [peer, state] of states) {
            const known = this.peers.get(peer);
            if (known) {
                this.peers.set(peer, { caller: known.caller, state });
                set.add(peer);
            }
        }
        if (part.gap > 0 && this.sub.active)
            this.handlers.onGap?.(part.gap);
        for (const [from, message, direct] of msgs) {
            if (!this.sub.active)
                return;
            this.handlers.onMessage?.(from, message, direct);
        }
        for (const peer of part.left)
            if (this.peers.delete(peer)) {
                left.push(peer);
                set.delete(peer);
            }
        if (part.snapshot && !full) {
            for (const peer of this.unconfirmed ?? []) {
                this.peers.delete(peer);
                left.push(peer);
                set.delete(peer);
            }
            this.unconfirmed = undefined;
            this.revision = part.revision;
        }
        if (full) {
            this.full = true;
            this.self = undefined;
        }
        if (!this.sub.active)
            return;
        const selfChanged = seatBefore !== this.self;
        if (selfChanged)
            this.handlers.onSeat?.(this.self, seatBefore);
        if (selfChanged || renewed || joined.length || set.size || left.length || this.revision !== before) {
            this.handlers.onPeers?.(this.peers, { incarnation: this.incarnation, revision: this.revision, renewed, selfChanged, joined, left, set: [...set] });
        }
        if (part.lost > 0)
            this.handlers.onLost?.(part.lost);
        if (full)
            this.handlers.onFull?.();
        this.flush();
    }
    // A lost membership drops its roster. The latest local state can be sent again
    // when a new membership is admitted.
    end() { this.clearMembership()?.(); }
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
    drop() {
        if (this.timer !== undefined) {
            this.link.clock.clear(this.timer);
            this.timer = undefined;
        }
    }
    flush() {
        if (!this.owed || this.self === undefined || this.sub.wireId === undefined || !this.link.ready())
            return;
        if (this.link.backlog() >= this.link.pacing.threshold) {
            this.timer ??= this.link.clock.set(() => { this.timer = undefined; this.flush(); }, this.link.pacing.checkMs);
            return;
        }
        this.owed = false;
        this.link.write({ tag: 'Set', values: [this.sub.handle, this.stored] });
    }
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
    send(message, to) {
        if (!this.sub.active)
            return;
        const raw = this.codec.message.encode(message), max = this.codec.messageMax;
        if (raw.length > max)
            throw new RangeError(`room message is ${raw.length} bytes; the room allows ${max}`);
        if (this.self === undefined || this.sub.wireId === undefined || !this.link.ready() || this.link.backlog() > this.link.pacing.threshold) {
            this.handlers.onLost?.(1);
            return;
        }
        this.link.write({ tag: 'Send', values: [this.sub.handle, to === undefined ? { tag: 'None' } : { tag: 'Some', value: to }, raw] });
    }
    // The room's handle: the subscription's, plus the membership.
    handle(base) {
        const member = this;
        return Object.defineProperties(base, {
            self: { get: () => member.self },
            full: { get: () => member.full },
            incarnation: { get: () => member.incarnation },
            revision: { get: () => member.revision },
            peers: { value: () => member.peers },
            set: { value: (state) => member.set(state) },
            send: { value: (message, to) => member.send(message, to) },
            leave: { value: () => base.unsubscribe() },
        });
    }
}
