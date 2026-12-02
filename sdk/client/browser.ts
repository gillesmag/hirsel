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
export function openBrowserSocket(url: string, protocols: string[]): Socket {
  return new WebSocket(url, protocols) as unknown as Socket;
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

const immediate = (globalThis as {setImmediate?: (fn: () => void) => void}).setImmediate;
const turnQueue: Array<() => void> = [];
let turnPort: MessagePort | undefined;

export function afterTurn(fn: () => void): void {
  if (immediate) { immediate(fn); return; }
  if (!turnPort) {
    const {port1, port2} = new MessageChannel();
    port1.onmessage = () => {
      for (const run of turnQueue.splice(0)) run();
    };
    turnPort = port2;
  }
  if (turnQueue.length === 0) turnPort.postMessage(0);
  turnQueue.push(fn);
}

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
