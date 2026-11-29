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
