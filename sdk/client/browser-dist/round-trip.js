/**
 * @import {Clock} from './browser.js'
 */
/**
 * @import {Codec} from './protocol/codec.js'
 */
/**
 * @import {Frame} from './protocol/frame.js'
 */
/**
 * @typedef {{ readonly srttUs: number; readonly rttvarUs: number; readonly minUs: number; readonly samples: number }} RoundTrip
 */
// Integer arithmetic, the same in runner.wire_client: the variation moves first, against the
// smoothed value before this sample (RFC 6298 section 2.3).
/**
 * @param {RoundTrip | undefined} previous
 * @param {number} sampleUs
 * @returns {RoundTrip}
 */
export function observeRoundTrip(previous, sampleUs) {
    if (!previous)
        return { srttUs: sampleUs, rttvarUs: Math.floor(sampleUs / 2), minUs: sampleUs, samples: 1 };
    return {
        rttvarUs: Math.floor((3 * previous.rttvarUs + Math.abs(previous.srttUs - sampleUs)) / 4),
        srttUs: Math.floor((7 * previous.srttUs + sampleUs) / 8),
        minUs: Math.min(previous.minUs, sampleUs),
        samples: previous.samples + 1,
    };
}
// The first probes come quickly so a new session has an estimate within a second.
const settleSamples = 8, settleMs = 100, steadyMs = 1000;
// One socket's probe: one Ping outstanding at a time, each answered by a Pong with its nonce.
export class LinkProbe {
    clock;
    codec;
    write;
    /**
     * @type {(RoundTrip) | undefined}
     */
    estimate;
    nonce = 0n;
    /**
     * @type {(number) | undefined}
     */
    sentUs;
    /**
     * @type {(unknown) | undefined}
     */
    timer;
    /**
     * @param {Clock} clock
     * @param {Codec<Frame>} codec
     * @param {(bytes: Uint8Array) => void} write
     */
    constructor(clock, codec, write) {
        this.clock = clock;
        this.codec = codec;
        this.write = write;
    }
    /**
     * @returns {number}
     */
    nowUs() { return this.clock.monotonicUs?.() ?? Math.floor(performance.now() * 1000); }
    /**
     * @returns {void}
     */
    start() {
        this.stop();
        this.estimate = undefined;
        this.send();
    }
    /**
     * @returns {void}
     */
    stop() {
        if (this.timer !== undefined)
            this.clock.clear(this.timer);
        this.timer = undefined;
        this.sentUs = undefined;
    }
    /**
     * @returns {void}
     */
    send() {
        this.timer = undefined;
        this.nonce++;
        this.sentUs = this.nowUs();
        try {
            this.write(this.codec.encode({ tag: 'Ping', value: this.nonce }));
        }
        catch {
            this.sentUs = undefined;
        }
    }
    // True when `data` is this probe's business: a Pong, which no other reader sees. The
    // arrival is read here, on the socket's own event, ahead of the client's queued work.
    /**
     * @param {unknown} data
     * @returns {boolean}
     */
    receive(data) {
        const bytes = data instanceof ArrayBuffer ? new Uint8Array(data) : data;
        if (!(bytes instanceof Uint8Array) || bytes.byteLength !== 12)
            return false;
        const nowUs = this.nowUs();
        /**
         * @type {Frame}
         */
        let frame;
        try {
            frame = this.codec.decode(bytes);
        }
        catch {
            return false;
        }
        if (frame.tag !== 'Pong')
            return false;
        if (this.sentUs === undefined || frame.value !== this.nonce)
            return true;
        this.estimate = observeRoundTrip(this.estimate, Math.max(0, nowUs - this.sentUs));
        this.sentUs = undefined;
        this.timer = this.clock.set(() => this.send(), this.estimate.samples < settleSamples ? settleMs : steadyMs);
        return true;
    }
}
