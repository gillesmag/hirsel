export interface Occurrence<P> {
  readonly version: bigint;
  readonly order: number;
  readonly payload: P;
}

export interface EventGap { readonly after: bigint | undefined }

export type DecodePayload<P> = (bytes: Uint8Array) => P;
export interface EventFeed { decode: DecodePayload<unknown> }

// A listener's failure never interrupts delivery. It surfaces as the host's uncaught error.
export function eventCallback(callback: () => void): void {
  try { callback(); }
  catch (error) { queueMicrotask(() => { throw error; }); }
}
