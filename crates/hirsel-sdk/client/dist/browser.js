import { empty } from './fifo.js';
/**
 * @typedef {{ binaryType: string; readonly bufferedAmount?: number; onopen: ((event?: unknown) => void) | null; onmessage: ((event: {data: unknown}) => void) | null; onclose: ((event: {code: number; reason?: string}) => void) | null; onerror: ((event?: unknown) => void) | null; send(data: Uint8Array): void; close(code?: number, reason?: string): void }} Socket
 */
/**
 * @param {string} url
 * @param {string[]} protocols
 * @returns {Socket}
 */
export function openBrowserSocket(url, protocols) {
    return (/**
     * @type {Socket}
     */
    ((/**
     * @type {unknown}
     */
    (new WebSocket(url, protocols)))));
}
/**
 * @typedef {{ monotonicUs?(): number; now(): number; random(): number; set(fn: () => void, ms: number): unknown; clear(id: unknown): void }} Clock
 */
/**
 * @type {Clock}
 */
export const defaultClock = {
    now: () => Date.now(), random: () => Math.random(),
    set: (fn, ms) => setTimeout(fn, ms), clear: id => clearTimeout((/**
     * @type {ReturnType<typeof setTimeout>}
     */
    (id))),
};
const immediate = ((/**
 * @type {{setImmediate?: (fn: () => void) => void}}
 */
(globalThis))).setImmediate;
/**
 * @type {Array<() => void>}
 */
let turnQueue = [];
/**
 * @type {Array<() => void>}
 */
let spareTurnQueue = [];
/**
 * @type {MessagePort | undefined}
 */
let turnPort;
/**
 * @returns {void}
 */
function scheduleTurn() {
    if (immediate) {
        immediate(runTurn);
        return;
    }
    if (!turnPort) {
        const { port1, port2 } = new MessageChannel();
        port1.onmessage = runTurn;
        turnPort = port2;
    }
    turnPort.postMessage(0);
}
// The callbacks queued in one turn run together in the next, in queue order: one host task per turn.
/**
 * @returns {void}
 */
function runTurn() {
    const run = turnQueue;
    turnQueue = spareTurnQueue;
    let i = 0;
    try {
        for (; i < run.length; i++)
            run[i]();
    }
    finally {
        // A callback that throws does not cancel the ones queued after it.
        if (++i < run.length) {
            if (turnQueue.length === 0)
                scheduleTurn();
            turnQueue.unshift(...run.slice(i));
        }
        empty(run);
        spareTurnQueue = run;
    }
}
/**
 * @param {() => void} fn
 * @returns {void}
 */
export function afterTurn(fn) {
    if (turnQueue.length === 0)
        scheduleTurn();
    turnQueue.push(fn);
}
/**
 * @param {() => void} wake
 * @returns {(() => void) | undefined}
 */
export function listenForBrowserWake(wake) {
    if (typeof window === 'undefined' || typeof document === 'undefined')
        return;
    const page = document;
    const browser = window;
    const onVisibility = () => { if (page.visibilityState === 'visible')
        wake(); };
    browser.addEventListener('online', wake);
    page.addEventListener('visibilitychange', onVisibility);
    return () => {
        browser.removeEventListener('online', wake);
        page.removeEventListener('visibilitychange', onVisibility);
    };
}
