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
/**
 * @param {() => void} callback
 * @param {(message: string) => void} [diagnostic]
 * @returns {void}
 */
export function eventCallback(callback, diagnostic) {
    try {
        callback();
    }
    catch (error) {
        try {
            diagnostic?.(String(error));
        }
        catch { }
    }
}
