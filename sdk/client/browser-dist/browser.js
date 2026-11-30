export const defaultClock = {
    now: () => Date.now(), random: () => Math.random(),
    set: (fn, ms) => setTimeout(fn, ms), clear: id => clearTimeout(id),
};
const immediate = globalThis.setImmediate;
const turnQueue = [];
let turnPort;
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
