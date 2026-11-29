export const defaultClock = {
    now: () => Date.now(), random: () => Math.random(),
    set: (fn, ms) => setTimeout(fn, ms), clear: id => clearTimeout(id),
};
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
