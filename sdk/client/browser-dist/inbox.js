/**
 * @import {Codec} from './protocol/codec.js'
 */
/**
 * @import {Done} from './protocol/frame.js'
 */
import { Frame } from './protocol/frame.js';
/**
 * @typedef {{attempt: number; data: unknown[]; bytes: bigint}} Incoming
 */
/**
 * @typedef {Extract<Frame, {tag: 'Batch'}>} Batch
 */
/**
 * @typedef {{ schedule: (drain: () => Promise<void>) => void; frame: (frame: Frame) => Promise<void>; settle: (frames: readonly Batch[]) => Promise<void>; invalid: () => Promise<void>; capacity: (bytes: bigint) => void }} Receive
 */
/**
 * @param {Uint8Array} bytes
 * @returns {Batch | undefined}
 */
function decodeReplyBatch(bytes) {
    // Batch with no subscription groups, all stored replies Returned, and no local replies.
    if (bytes.byteLength < 36 || bytes[0] !== 6)
        return;
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const by = view.getUint32(12, true);
    if (view.getUint32(0, true) !== 6 || by > 1 || view.getUint32(24, true) !== 0)
        return;
    const count = view.getUint32(28, true), end = bytes.byteLength - 4;
    if (!count || count > (end - 32) / 32 || view.getUint32(end, true) !== 0)
        return;
    /**
     * @type {Done[]}
     */
    const done = [];
    let at = 32;
    for (let i = 0; i < count; i++) {
        if (at > end - 32 || view.getUint32(at + 24, true) !== 0)
            return;
        const length = view.getUint32(at + 28, true), next = at + 32 + length;
        if (next > end)
            return;
        const stream = { t: view.getBigUint64(at, true), n: view.getBigUint64(at + 8, true) };
        const value = new Uint8Array(bytes.buffer.slice(bytes.byteOffset + at + 32, bytes.byteOffset + next));
        done.push({ stream, p: view.getBigUint64(at + 16, true),
            outcome: { tag: 'Returned', value } });
        at = next;
    }
    if (at === end)
        return { tag: 'Batch', values: [view.getBigUint64(4, true),
                { tag: by === 0 ? 'Holder' : 'Reader' }, view.getBigUint64(16, true), [], done, []] };
}
// A host command seals the current read-ahead group.
export class Inbox {
    /**
     * @type {(Incoming) | undefined}
     */
    tail;
    buffered = 0n;
    /**
     * @type {(number) | undefined}
     */
    endedAttempt;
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
        return ({ data }) => {
            if (this.endedAttempt === attempt)
                return;
            const length = data instanceof ArrayBuffer || data instanceof Uint8Array ? data.byteLength : 0;
            const bytes = BigInt(Math.max(1, length));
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
            /**
             * @type {Incoming}
             */
            const batch = { attempt, data: [data], bytes };
            receive.schedule(async () => {
                if (this.tail === batch)
                    this.seal();
                try {
                    if (this.endedAttempt !== attempt)
                        await this.drain(batch.data, codec, receive);
                }
                finally {
                    this.buffered -= batch.bytes;
                }
            });
            this.tail = batch;
        };
    }
    /**
     * @param {unknown[]} messages
     * @param {Codec<Frame>} codec
     * @param {Receive} receive
     * @returns {Promise<void>}
     */
    async drain(messages, codec, receive) {
        /**
         * @type {Batch[]}
         */
        let adjacent = [];
        const flush = async () => {
            if (adjacent.length > 0)
                await receive.settle(adjacent);
            adjacent = [];
        };
        for (const message of messages) {
            /**
             * @type {Frame}
             */
            let frame;
            try {
                if (!(message instanceof ArrayBuffer) && !(message instanceof Uint8Array))
                    throw new Error('binary Frame required');
                const bytes = message instanceof Uint8Array ? message : new Uint8Array(message);
                frame = (codec === Frame ? decodeReplyBatch(bytes) : undefined) ?? codec.decode(bytes);
            }
            catch {
                await flush();
                await receive.invalid();
                return;
            }
            if (frame.tag === 'Batch' && frame.values[3].length === 0 && frame.values[5].length === 0 &&
                frame.values[4].length > 0 && frame.values[4].every(({ outcome }) => outcome.tag === 'Returned' || outcome.tag === 'Failed')) {
                adjacent.push(frame);
            }
            else {
                await flush();
                await receive.frame(frame);
            }
        }
        await flush();
    }
}
