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
const turnQueue = [];
/**
 * @type {MessagePort | undefined}
 */
let turnPort;
/**
 * @param {() => void} fn
 * @returns {void}
 */
export function afterTurn(fn) {
    if (immediate) {
        immediate(fn);
        return;
    }
    if (!turnPort) {
        const { port1, port2 } = new MessageChannel();
        port1.onmessage = () => {
            for (const run of turnQueue.splice(0))
                run();
        };
        turnPort = port2;
    }
    if (turnQueue.length === 0)
        turnPort.postMessage(0);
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
