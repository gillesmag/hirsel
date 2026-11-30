/**
 * @import {CallCredit, CallItem, Frame, LocalItem, WindowWant} from './protocol/frame.js'
 */
export const callsMax = 256;
export const callHeader = 12;
export const callItemBytes = (/**
 * @param {Uint8Array} arg
 */
(arg) => 36 + arg.byteLength);
export const localItemBytes = (/**
 * @param {Uint8Array} arg
 */
(arg) => 20 + arg.byteLength);
/**
 * @param {readonly CallItem[]} calls
 * @param {readonly LocalItem[]} local
 * @returns {number}
 */
export function callBytes(calls, local) {
    let bytes = 0;
    for (const item of calls)
        bytes += callItemBytes(item.arg);
    for (const item of local)
        bytes += localItemBytes(item.arg);
    return bytes;
}
// The Call envelope has two counted lists, each with a fixed prefix per item.
/**
 * @param {readonly CallItem[]} calls
 * @param {readonly LocalItem[]} local
 * @returns {Uint8Array}
 */
export function encodeCall(calls, local) {
    const bytes = new Uint8Array(callHeader + callBytes(calls, local)), view = new DataView(bytes.buffer);
    view.setUint32(0, 1, true);
    view.setUint32(4, calls.length, true);
    let at = 8;
    for (const { stream, p, slot, deadline_ms, arg } of calls) {
        view.setBigUint64(at, stream.t, true);
        view.setBigUint64(at + 8, stream.n, true);
        view.setBigUint64(at + 16, p, true);
        view.setUint32(at + 24, slot, true);
        view.setUint32(at + 28, deadline_ms, true);
        view.setUint32(at + 32, arg.byteLength, true);
        bytes.set(arg, at + 36);
        at += callItemBytes(arg);
    }
    view.setUint32(at, local.length, true);
    at += 4;
    for (const { id, slot, deadline_ms, arg } of local) {
        view.setBigUint64(at, id, true);
        view.setUint32(at + 8, slot, true);
        view.setUint32(at + 12, deadline_ms, true);
        view.setUint32(at + 16, arg.byteLength, true);
        bytes.set(arg, at + 20);
        at += localItemBytes(arg);
    }
    return bytes;
}
export class SendWindow {
    epoch;
    grant;
    frameMax;
    want;
    spentCalls = 0n;
    spentBytes = 0n;
    /**
     * @param {bigint} epoch
     * @param {CallCredit} grant
     * @param {number} frameMax
     * @param {WindowWant | undefined} want
     */
    constructor(epoch, grant, frameMax, want) {
        this.epoch = epoch;
        this.grant = grant;
        this.frameMax = frameMax;
        this.want = want;
    }
    /**
     * @param {bigint} epoch
     * @param {CallCredit} grant
     * @returns {boolean}
     */
    apply(epoch, grant) {
        if (epoch !== this.epoch || grant.calls < this.grant.calls || grant.byte_count < this.grant.byte_count)
            return false;
        this.grant = grant;
        return true;
    }
    /**
     * @returns {void}
     */
    refused() { this.want = undefined; }
    /**
     * @returns {{calls: bigint; bytes: bigint}}
     */
    available() {
        return { calls: this.grant.calls - this.spentCalls, bytes: this.grant.byte_count - this.spentBytes };
    }
    /**
     * @param {number} calls
     * @param {number} bytes
     * @returns {void}
     */
    spend(calls, bytes) {
        const room = this.available();
        if (BigInt(calls) > room.calls || BigInt(bytes) > room.bytes || bytes + callHeader > this.frameMax)
            throw new RangeError('Call credit exceeded');
        this.spentCalls += BigInt(calls);
        this.spentBytes += BigInt(bytes);
    }
    /**
     * @param {WindowWant} want
     * @returns {Extract<Frame, {tag: 'Window'}> | undefined}
     */
    request(want) {
        const changed = want.calls !== this.want?.calls || want.byte_count !== this.want?.byte_count || want.head_bytes !== this.want?.head_bytes;
        const room = this.available();
        const keepCalls = BigInt(Math.min(want.calls, this.grant.share_calls));
        const keepBytes = want.byte_count < this.grant.share_bytes ? want.byte_count : this.grant.share_bytes;
        const calls = room.calls > keepCalls ? room.calls - keepCalls : 0n;
        const bytes = room.bytes > keepBytes ? room.bytes - keepBytes : 0n;
        if (!changed && calls === 0n && bytes === 0n)
            return;
        this.spentCalls += calls;
        this.spentBytes += bytes;
        this.want = want;
        return { tag: 'Window', values: [this.epoch, want, this.spentCalls, this.spentBytes] };
    }
}
