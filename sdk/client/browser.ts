export interface Socket {
  binaryType: string;
  // Bytes queued and not yet sent; rooms read it to coalesce Set and drop Send.
  readonly bufferedAmount?: number;
  onopen: ((event?: unknown) => void) | null;
  onmessage: ((event: {data: unknown}) => void) | null;
  onclose: ((event: {code: number; reason?: string}) => void) | null;
  onerror: ((event?: unknown) => void) | null;
  send(data: Uint8Array): void; close(code?: number, reason?: string): void;
}
export interface Clock {
  monotonicUs?(): number;
  now(): number; random(): number;
  set(fn: () => void, ms: number): unknown; clear(id: unknown): void;
}

export const defaultClock: Clock = {
  now: () => Date.now(), random: () => Math.random(),
  set: (fn, ms) => setTimeout(fn, ms), clear: id => clearTimeout(id as ReturnType<typeof setTimeout>),
};

export function listenForBrowserWake(wake: () => void): (() => void) | undefined {
  if (typeof window === 'undefined' || typeof document === 'undefined') return;
  const page = document;
  const browser = window;
  const onVisibility = () => { if (page.visibilityState === 'visible') wake(); };
  browser.addEventListener('online', wake);
  page.addEventListener('visibilitychange', onVisibility);
  return () => {
    browser.removeEventListener('online', wake);
    page.removeEventListener('visibilitychange', onVisibility);
  };
}
