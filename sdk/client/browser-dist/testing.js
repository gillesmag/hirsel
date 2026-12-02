/**
 * @import {Clock, Socket} from './browser.js'
 */
import { defaultClock, openBrowserSocket } from './browser.js';
/**
 * @import {Options} from './client-api.js'
 */
import { eventCallback } from './event.js';
/**
 * @typedef {NonNullable<Options['socket']>} SocketFactory
 */
/**
 * @template T
 * @typedef {number | ((data: T) => number)} Delay
 */
/**
 * @typedef {Pick<Clock, 'set' | 'clear'>} Timers
 */
/**
 * @typedef {{ sendMs?: Delay<Uint8Array>; receiveMs?: Delay<unknown>; createSocket?: SocketFactory; clock?: Timers }} DelayingSocketOptions
 */
/**
 * @template T
 * @param {Delay<T>} delay
 * @param {T} data
 * @returns {number}
 */
function delayMs(delay, data) {
    const ms = typeof delay === 'function' ? delay(data) : delay;
    if (!Number.isInteger(ms) || ms < 0 || ms > 2 ** 31 - 1) {
        throw new RangeError('Socket delay must be a nonnegative integer in milliseconds that fits a timer');
    }
    return ms;
}
/**
 * @typedef {{ run: () => void; ready: boolean; timer: unknown }} Held
 */
class DelayQueue {
    clock;
    pending = (/**
     * @type {Set<Held>}
     */
    (new Set()));
    /**
     * @param {Timers} clock
     */
    constructor(clock) {
        this.clock = clock;
    }
    /**
     * @param {number} ms
     * @param {() => void} run
     * @returns {void}
     */
    push(ms, run) {
        /**
         * @type {Held}
         */
        const item = { run, ready: ms === 0, timer: undefined };
        this.pending.add(item);
        if (item.ready)
            this.drain();
        else
            item.timer = this.clock.set(() => {
                item.ready = true;
                this.drain();
            }, ms);
    }
    /**
     * @returns {void}
     */
    clear() {
        for (const item of this.pending)
            if (!item.ready)
                this.clock.clear(item.timer);
        this.pending.clear();
    }
    /**
     * @returns {void}
     */
    drain() {
        for (const item of this.pending) {
            if (!item.ready)
                break;
            this.pending.delete(item);
            item.run();
        }
    }
}
/** Makes a test socket factory for Client.open or openPlace. */
/**
 * @param {DelayingSocketOptions} [options]
 * @returns {SocketFactory}
 */
export function delayingSocketForTest(options = {}) {
    const { sendMs = 0, receiveMs = 0, createSocket = openBrowserSocket, clock = defaultClock } = options;
    return (url, protocols) => {
        const socket = createSocket(url, protocols);
        const sends = new DelayQueue(clock);
        const receives = new DelayQueue(clock);
        let sending = true;
        let heldBytes = 0;
        const stopSends = () => {
            sending = false;
            sends.clear();
            heldBytes = 0;
        };
        /**
         * @type {Socket}
         */
        const delayed = {
            get binaryType() { return socket.binaryType; },
            set binaryType(value) { socket.binaryType = value; },
            get bufferedAmount() { return heldBytes + (socket.bufferedAmount ?? 0); },
            onopen: null, onmessage: null, onclose: null, onerror: null,
            send(data) {
                if (!sending)
                    return;
                const ms = delayMs(sendMs, data);
                const copy = new Uint8Array(data);
                heldBytes += copy.byteLength;
                sends.push(ms, () => { heldBytes -= copy.byteLength; socket.send(copy); });
            },
            close(code, reason) {
                stopSends();
                receives.clear();
                socket.close(code, reason);
            },
        };
        socket.onopen = event => delayed.onopen?.(event);
        socket.onerror = event => delayed.onerror?.(event);
        socket.onmessage = event => receives.push(delayMs(receiveMs, event.data), () => eventCallback(() => delayed.onmessage?.(event)));
        socket.onclose = event => {
            stopSends();
            receives.push(0, () => delayed.onclose?.(event));
        };
        return delayed;
    };
}
