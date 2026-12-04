/**
 * @template P
 * @typedef {{ readonly version: bigint; readonly order: number; readonly payload: P }} Occurrence
 */
/**
 * @typedef {{ readonly after: bigint | undefined }} EventGap
 */
/**
 * @template P
 * @typedef {(bytes: Uint8Array) => P} DecodePayload
 */
/**
 * @typedef {{ decode: DecodePayload<unknown> }} EventFeed
 */
// A listener's failure never interrupts delivery. It surfaces as the host's uncaught error.
/**
 * @param {() => void} callback
 * @returns {void}
 */
export function eventCallback(callback) {
    try {
        callback();
    }
    catch (error) {
        queueMicrotask(() => { throw error; });
    }
}
