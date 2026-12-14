/**
 * @import {Codec} from './protocol/codec.js'
 */
/**
 * @import {CallCredit, Done, QueueReply} from './protocol/frame.js'
 */
import { Frame } from './protocol/frame.js';
import { empty } from './fifo.js';
/**
 * @typedef {Extract<Frame, {tag: 'Batch'}>} Batch
 */
/**
 * @typedef {Extract<Frame, {tag: 'Credit'}>} CreditFrame
 */
/**
 * @typedef {{tag: 'Returned'; value: Uint8Array}} ReturnedOutcome
 */
/**
 * @typedef {'Decided' | 'OnceDecided'} DecidedTag
 */
/**
 * @typedef {{send_id: bigint; handle: bigint; epoch: bigint; position: bigint; result: {tag: DecidedTag; value: ReturnedOutcome}}} PooledQueueReply
 */
/**
 * @typedef {{stream: {t: bigint; n: bigint}; p: bigint; outcome: ReturnedOutcome}} PooledDone
 */
/**
 * @typedef {{tag: 'Some'; value: CallCredit}} PooledCreditOption
 */
/**
 * @typedef {{ readonly frame: Batch; readonly credit: PooledCreditOption }} BatchSlot
 */
// Reusable wire-frame shells strictly bounded to a single Incoming drain turn.
// Every reply payload (`Uint8Array`) and `Returned` outcome is freshly allocated and owned.
class FramePool {
    /**
     * @type {BatchSlot[]}
     */
    batches = [];
    batchUsed = 0;
    /**
     * @type {PooledQueueReply[]}
     */
    ordered = [];
    orderedUsed = 0;
    /**
     * @type {PooledDone[]}
     */
    done = [];
    doneUsed = 0;
    /**
     * @type {CreditFrame[]}
     */
    credits = [];
    creditUsed = 0;
    /**
     * @returns {BatchSlot}
     */
    takeBatch() {
        if (this.batchUsed < this.batches.length) {
            const slot = this.batches[this.batchUsed++];
            empty(slot.frame.values[4]);
            empty(slot.frame.values[6]);
            return slot;
        }
        /**
         * @type {PooledCreditOption}
         */
        const credit = { tag: 'Some', value: { calls: 0n, byte_count: 0n, share_calls: 0, share_bytes: 0n } };
        /**
         * @type {Batch}
         */
        const frame = { tag: 'Batch', values: [0n, holderServer, 0n, emptyList, [], emptyList, [], noCredit, noCredit] };
        /**
         * @type {BatchSlot}
         */
        const slot = { frame, credit };
        this.batches.push(slot);
        this.batchUsed++;
        return slot;
    }
    /**
     * @param {bigint} sendId
     * @param {bigint} handle
     * @param {bigint} epoch
     * @param {bigint} position
     * @param {DecidedTag} tag
     * @param {ReturnedOutcome} outcome
     * @returns {QueueReply}
     */
    takeOrdered(sendId, handle, epoch, position, tag, outcome) {
        if (this.orderedUsed < this.ordered.length) {
            const row = this.ordered[this.orderedUsed++];
            row.send_id = sendId;
            row.handle = handle;
            row.epoch = epoch;
            row.position = position;
            row.result.tag = tag;
            row.result.value = outcome;
            return row;
        }
        /**
         * @type {PooledQueueReply}
         */
        const row = { send_id: sendId, handle, epoch, position, result: { tag, value: outcome } };
        this.ordered.push(row);
        this.orderedUsed++;
        return row;
    }
    /**
     * @param {bigint} t
     * @param {bigint} n
     * @param {bigint} p
     * @param {ReturnedOutcome} outcome
     * @returns {Done}
     */
    takeDone(t, n, p, outcome) {
        if (this.doneUsed < this.done.length) {
            const row = this.done[this.doneUsed++];
            row.stream.t = t;
            row.stream.n = n;
            row.p = p;
            row.outcome = outcome;
            return row;
        }
        /**
         * @type {PooledDone}
         */
        const row = { stream: { t, n }, p, outcome };
        this.done.push(row);
        this.doneUsed++;
        return row;
    }
    /**
     * @param {bigint} epoch
     * @param {bigint} calls
     * @param {bigint} byteCount
     * @param {number} shareCalls
     * @param {bigint} shareBytes
     * @returns {CreditFrame}
     */
    takeCredit(epoch, calls, byteCount, shareCalls, shareBytes) {
        if (this.creditUsed < this.credits.length) {
            const frame = this.credits[this.creditUsed++];
            frame.values[0] = epoch;
            const grant = frame.values[1];
            grant.calls = calls;
            grant.byte_count = byteCount;
            grant.share_calls = shareCalls;
            grant.share_bytes = shareBytes;
            return frame;
        }
        /**
         * @type {CreditFrame}
         */
        const frame = { tag: 'Credit', values: [epoch, { calls, byte_count: byteCount, share_calls: shareCalls, share_bytes: shareBytes }] };
        this.credits.push(frame);
        this.creditUsed++;
        return frame;
    }
    /**
     * @returns {void}
     */
    release() {
        for (let i = 0; i < this.batchUsed; i++) {
            const { values } = this.batches[i].frame;
            empty(values[4]);
            empty(values[6]);
        }
        for (let i = 0; i < this.orderedUsed; i++)
            this.ordered[i].result.value = emptyOutcome;
        for (let i = 0; i < this.doneUsed; i++)
            this.done[i].outcome = emptyOutcome;
        this.batchUsed = this.orderedUsed = this.doneUsed = this.creditUsed = 0;
    }
}
/**
 * @typedef {{attempt: number; data: unknown[]; bytes: bigint; bytesNum: number; pool: FramePool; drain(): void | Promise<void>}} Incoming
 */
/**
 * @typedef {{ schedule: (drain: () => void | Promise<void>) => void; frame: (frame: Frame) => void | Promise<void>; credit?: (epoch: bigint, calls: bigint, byteCount: bigint, shareCalls: number, shareBytes: bigint) => boolean; settle: (frames: readonly Batch[]) => void | Promise<void>; invalid: () => void | Promise<void>; capacity: (bytes: bigint) => void }} Receive
 */
const holderServer = { tag: (/**
     * @type {const}
     */
    ('Holder')) };
const readerServer = { tag: (/**
     * @type {const}
     */
    ('Reader')) };
const noCredit = { tag: (/**
     * @type {const}
     */
    ('None')) };
/**
 * @type {never[]}
 */
const emptyList = [];
/**
 * @type {ReturnedOutcome}
 */
const emptyOutcome = { tag: 'Returned', value: new Uint8Array(0) };
/**
 * @type {readonly DecidedTag[]}
 */
const decidedTags = ['Decided', 'OnceDecided'];
/**
 * @param {Uint8Array} b
 * @param {number} at
 * @returns {number}
 */
function readU32(b, at) {
    return (b[at] | (b[at + 1] << 8) | (b[at + 2] << 16) | (b[at + 3] << 24)) >>> 0;
}
const smallBigInts = [0n, 1n, 2n, 3n, 4n, 5n, 6n, 7n];
/**
 * @param {Uint8Array} b
 * @param {number} at
 * @returns {bigint}
 */
function readU64(b, at) {
    const lo = (b[at] | (b[at + 1] << 8) | (b[at + 2] << 16) | (b[at + 3] << 24)) >>> 0;
    const hi = (b[at + 4] | (b[at + 5] << 8) | (b[at + 6] << 16) | (b[at + 7] << 24)) >>> 0;
    return hi === 0 ? (lo < 8 ? smallBigInts[lo] : BigInt(lo)) : (BigInt(hi) << 32n) | BigInt(lo);
}
/**
 * @param {Uint8Array} bytes
 * @param {number} start
 * @param {number} length
 * @returns {Uint8Array}
 */
function copyPayload(bytes, start, length) {
    const out = new Uint8Array(length);
    // A byte loop costs about what a copy through a subarray view does up to here, without the view.
    if (length <= 64) {
        for (let i = 0; i < length; i++)
            out[i] = bytes[start + i];
    }
    else {
        out.set(bytes.subarray(start, start + length));
    }
    return out;
}
/**
 * @param {Uint8Array} bytes
 * @param {FramePool} pool
 * @returns {Batch | undefined}
 */
function decodeReplyBatch(bytes, pool) {
    // Batch with only Returned replies, each Decided or OnceDecided.
    if (bytes.byteLength < 48 || bytes[0] !== 6)
        return;
    const by = readU32(bytes, 12);
    if (readU32(bytes, 0) !== 6 || by > 1 || readU32(bytes, 24) !== 0)
        return;
    const legacy = readU32(bytes, 28);
    if (!legacy && readU32(bytes, 32) !== 0)
        return;
    const limit = bytes.byteLength - (legacy ? 16 : 8);
    const count = legacy || readU32(bytes, 36), header = legacy ? 32 : 44;
    let at = legacy ? 32 : 40;
    if (!count || count > (limit - at) / header)
        return;
    /**
     * @type {number}
     */
    let scan;
    if (count === 1 && !legacy) {
        const result = readU32(bytes, 72);
        if (result > 1 || readU32(bytes, 76) !== 0)
            return;
        const length = readU32(bytes, 80);
        scan = 84 + length;
        if (scan > limit)
            return;
        const creditTag = readU32(bytes, scan);
        const roundAt = creditTag === 0 ? scan + 4 : scan + 32;
        if (creditTag > 1 || roundAt + 4 !== bytes.byteLength || readU32(bytes, roundAt) !== 0)
            return;
        const slot = pool.takeBatch(), { values } = slot.frame;
        /**
         * @type {ReturnedOutcome}
         */
        const outcome = { tag: 'Returned', value: copyPayload(bytes, 84, length) };
        values[6].push(pool.takeOrdered(readU64(bytes, 40), readU64(bytes, 48), readU64(bytes, 56), readU64(bytes, 64), decidedTags[result], outcome));
        values[0] = readU64(bytes, 4);
        values[1] = by === 0 ? holderServer : readerServer;
        values[2] = readU64(bytes, 16);
        if (creditTag === 0)
            values[7] = noCredit;
        else {
            const grant = slot.credit.value;
            grant.calls = readU64(bytes, scan + 4);
            grant.byte_count = readU64(bytes, scan + 12);
            grant.share_calls = readU32(bytes, scan + 20);
            grant.share_bytes = readU64(bytes, scan + 24);
            values[7] = slot.credit;
        }
        return slot.frame;
    }
    // Validate the full reply span before acquiring pooled shells or copying payloads.
    scan = at;
    for (let i = 0; i < count; i++) {
        if (scan > limit - header || readU32(bytes, scan + header - 8) !== 0)
            return;
        if (!legacy && readU32(bytes, scan + 32) > 1)
            return;
        const length = readU32(bytes, scan + header - 4), next = scan + header + length;
        if (next > limit)
            return;
        scan = next;
    }
    if (legacy) {
        if (readU32(bytes, scan) !== 0 || readU32(bytes, scan + 4) !== 0)
            return;
        scan += 8;
    }
    const creditTag = readU32(bytes, scan);
    const roundAt = creditTag === 0 ? scan + 4 : scan + 32;
    if (creditTag > 1 || roundAt + 4 !== bytes.byteLength || readU32(bytes, roundAt) !== 0)
        return;
    const slot = pool.takeBatch();
    const { values } = slot.frame;
    const done = values[4], ordered = values[6];
    for (let i = 0; i < count; i++) {
        const length = readU32(bytes, at + header - 4);
        // A user-supplied result decoder can inspect or transfer its entire backing buffer.
        // Parse in place, then isolate only the payload that crosses that boundary.
        /**
         * @type {ReturnedOutcome}
         */
        const outcome = { tag: 'Returned', value: copyPayload(bytes, at + header, length) };
        if (legacy)
            done.push(pool.takeDone(readU64(bytes, at), readU64(bytes, at + 8), readU64(bytes, at + 16), outcome));
        else
            ordered.push(pool.takeOrdered(readU64(bytes, at), readU64(bytes, at + 8), readU64(bytes, at + 16), readU64(bytes, at + 24), decidedTags[readU32(bytes, at + 32)], outcome));
        at += header + length;
    }
    values[0] = readU64(bytes, 4);
    values[1] = by === 0 ? holderServer : readerServer;
    values[2] = readU64(bytes, 16);
    if (creditTag === 0)
        values[7] = noCredit;
    else {
        const grant = slot.credit.value;
        grant.calls = readU64(bytes, scan + 4);
        grant.byte_count = readU64(bytes, scan + 12);
        grant.share_calls = readU32(bytes, scan + 20);
        grant.share_bytes = readU64(bytes, scan + 24);
        values[7] = slot.credit;
    }
    return slot.frame;
}
/**
 * @param {Uint8Array} bytes
 * @param {FramePool} pool
 * @returns {CreditFrame | undefined}
 */
function decodeCredit(bytes, pool) {
    if (bytes.byteLength !== 40 || bytes[0] !== 13)
        return;
    if (readU32(bytes, 0) !== 13)
        return;
    return pool.takeCredit(readU64(bytes, 4), readU64(bytes, 12), readU64(bytes, 20), readU32(bytes, 28), readU64(bytes, 32));
}
/**
 * @param {Batch} frame
 * @returns {boolean}
 */
function isAdjacentBatch(frame) {
    const values = frame.values;
    if (values[3].length !== 0 || values[5].length !== 0 || values[8].tag !== 'None')
        return false;
    const ordered = values[6];
    if (ordered.length > 0) {
        if (values[4].length !== 0)
            return false;
        for (let i = 0; i < ordered.length; i++) {
            const result = ordered[i].result;
            if ((result.tag !== 'Decided' && result.tag !== 'OnceDecided') || (result.value.tag !== 'Returned' && result.value.tag !== 'Failed'))
                return false;
        }
        return true;
    }
    const done = values[4];
    if (done.length === 0)
        return false;
    for (let i = 0; i < done.length; i++) {
        const tag = done[i].outcome.tag;
        if (tag !== 'Returned' && tag !== 'Failed')
            return false;
    }
    return true;
}
const maxSafeLimit = BigInt(Number.MAX_SAFE_INTEGER);
// A host command seals the current read-ahead group.
export class Inbox {
    /**
     * @type {(Incoming) | undefined}
     */
    tail;
    buffered = 0n;
    bufferedNum = 0;
    /**
     * @type {(number) | undefined}
     */
    endedAttempt;
    /**
     * @type {(FramePool) | undefined}
     */
    activePool;
    /**
     * @returns {void}
     */
    seal() { this.tail = undefined; }
    /**
     * @param {number} attempt
     * @param {Codec<Frame>} codec
     * @param {bigint} limit
     * @param {Receive} receive
     * @returns {({data}: {data: unknown}) => void}
     */
    receiver(attempt, codec, limit, receive) {
        /**
         * @type {Incoming | undefined}
         */
        let spare;
        const fastLimit = limit <= maxSafeLimit ? Number(limit) : -1;
        const group = (/**
         * @returns {Incoming}
         */
        () => {
            /**
             * @type {unknown[]}
             */
            const data = [];
            /**
             * @type {Batch[]}
             */
            const adjacent = [];
            const pool = new FramePool();
            const finish = () => {
                if (fastLimit >= 0)
                    this.bufferedNum -= batch.bytesNum;
                else
                    this.buffered -= batch.bytes;
                empty(data);
                empty(adjacent);
                pool.release();
                if (this.activePool === pool)
                    this.activePool = undefined;
                spare = batch;
            };
            /**
             * @type {Incoming}
             */
            const batch = { attempt, data, bytes: 0n, bytesNum: 0, pool, drain: () => {
                    if (this.tail === batch)
                        this.seal();
                    if (this.endedAttempt === attempt) {
                        finish();
                        return;
                    }
                    this.activePool = pool;
                    try {
                        const drained = this.drain(data, adjacent, codec, receive, 0, pool);
                        if (drained !== undefined && drained instanceof Promise)
                            return drained.finally(finish);
                        finish();
                    }
                    catch (error) {
                        finish();
                        throw error;
                    }
                } };
            return batch;
        });
        return ({ data }) => {
            if (this.endedAttempt === attempt)
                return;
            const length = data instanceof ArrayBuffer || data instanceof Uint8Array ? data.byteLength : 0;
            const byteCount = length > 0 ? length : 1;
            if (fastLimit >= 0) {
                const required = this.bufferedNum + byteCount;
                if (required > fastLimit) {
                    this.endedAttempt = attempt;
                    this.seal();
                    receive.capacity(BigInt(required));
                    return;
                }
                this.bufferedNum = required;
                if (this.tail?.attempt === attempt) {
                    this.tail.data.push(data);
                    this.tail.bytesNum += byteCount;
                    return;
                }
                const batch = spare ?? group();
                spare = undefined;
                batch.bytesNum = byteCount;
                batch.data.push(data);
                receive.schedule(batch.drain);
                this.tail = batch;
                return;
            }
            const bytes = BigInt(byteCount);
            const required = this.buffered + bytes;
            if (required > limit) {
                this.endedAttempt = attempt;
                this.seal();
                receive.capacity(required);
                return;
            }
            this.buffered = required;
            if (this.tail?.attempt === attempt) {
                this.tail.data.push(data);
                this.tail.bytes += bytes;
                return;
            }
            const batch = spare ?? group();
            spare = undefined;
            batch.bytes = bytes;
            batch.data.push(data);
            receive.schedule(batch.drain);
            this.tail = batch;
        };
    }
    /**
     * @param {unknown[]} messages
     * @param {Batch[]} adjacent
     * @param {Codec<Frame>} codec
     * @param {Receive} receive
     * @returns {void | Promise<void>}
     */
    drain(messages, adjacent, codec, receive, start = 0, pool = (/**
     * @type {FramePool}
     */
    (this.activePool))) {
        const native = codec === Frame;
        const creditFast = native ? receive.credit : undefined;
        for (let i = start; i < messages.length; i++) {
            const message = messages[i];
            /**
             * @type {Uint8Array}
             */
            let bytes;
            if (message instanceof ArrayBuffer)
                bytes = new Uint8Array(message);
            else if (message instanceof Uint8Array)
                bytes = message;
            else {
                if (adjacent.length) {
                    const settled = receive.settle(adjacent);
                    if (settled !== undefined && settled instanceof Promise)
                        return settled.then(() => receive.invalid());
                }
                return receive.invalid();
            }
            if (native) {
                const reply = decodeReplyBatch(bytes, pool);
                if (reply !== undefined) {
                    if (adjacent.length && (reply.values[6].length > 0) !== (adjacent[0].values[6].length > 0)) {
                        const settled = receive.settle(adjacent);
                        if (settled !== undefined && settled instanceof Promise) {
                            return settled.then(() => {
                                empty(adjacent);
                                adjacent.push(reply);
                                return this.drain(messages, adjacent, codec, receive, i + 1, pool);
                            });
                        }
                        empty(adjacent);
                    }
                    adjacent.push(reply);
                    continue;
                }
                if (creditFast && bytes.byteLength === 40 && bytes[0] === 13 && readU32(bytes, 0) === 13) {
                    if (adjacent.length) {
                        const settled = receive.settle(adjacent);
                        if (settled !== undefined && settled instanceof Promise) {
                            return settled.then(() => {
                                empty(adjacent);
                                if (!creditFast(readU64(bytes, 4), readU64(bytes, 12), readU64(bytes, 20), readU32(bytes, 28), readU64(bytes, 32))) {
                                    const handled = receive.frame((/**
                                     * @type {{ tag: "Credit"; values: [bigint, CallCredit]; }}
                                     */
                                    (decodeCredit(bytes, pool))));
                                    if (handled !== undefined && handled instanceof Promise) {
                                        return handled.then(() => this.drain(messages, adjacent, codec, receive, i + 1, pool));
                                    }
                                }
                                return this.drain(messages, adjacent, codec, receive, i + 1, pool);
                            });
                        }
                        empty(adjacent);
                    }
                    if (creditFast(readU64(bytes, 4), readU64(bytes, 12), readU64(bytes, 20), readU32(bytes, 28), readU64(bytes, 32)))
                        continue;
                }
            }
            /**
             * @type {Frame}
             */
            let frame;
            try {
                frame = (native ? decodeCredit(bytes, pool) : undefined) ?? codec.decode(bytes);
            }
            catch {
                if (adjacent.length) {
                    const settled = receive.settle(adjacent);
                    if (settled !== undefined && settled instanceof Promise)
                        return settled.then(() => receive.invalid());
                }
                return receive.invalid();
            }
            if (frame.tag === 'Batch' && isAdjacentBatch(frame)) {
                if (adjacent.length && (frame.values[6].length > 0) !== (adjacent[0].values[6].length > 0)) {
                    const settled = receive.settle(adjacent);
                    if (settled !== undefined && settled instanceof Promise) {
                        return settled.then(() => {
                            empty(adjacent);
                            adjacent.push(frame);
                            return this.drain(messages, adjacent, codec, receive, i + 1, pool);
                        });
                    }
                    empty(adjacent);
                }
                adjacent.push(frame);
            }
            else {
                if (adjacent.length) {
                    const settled = receive.settle(adjacent);
                    if (settled !== undefined && settled instanceof Promise) {
                        return settled.then(() => {
                            empty(adjacent);
                            const handled = receive.frame(frame);
                            return handled !== undefined && handled instanceof Promise
                                ? handled.then(() => this.drain(messages, adjacent, codec, receive, i + 1, pool))
                                : this.drain(messages, adjacent, codec, receive, i + 1, pool);
                        });
                    }
                    empty(adjacent);
                }
                const handled = receive.frame(frame);
                if (handled !== undefined && handled instanceof Promise)
                    return handled.then(() => this.drain(messages, adjacent, codec, receive, i + 1, pool));
            }
        }
        if (adjacent.length)
            return receive.settle(adjacent);
    }
}
