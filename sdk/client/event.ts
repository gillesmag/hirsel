export interface Occurrence<P> {
  readonly version: bigint;
  readonly order: number;
  readonly payload: P;
}

export interface EventGap { readonly after: bigint | undefined }

export type DecodePayload<P> = (bytes: Uint8Array) => P;
export interface EventFeed { decode: DecodePayload<unknown> }

export function eventCallback(callback: () => void, diagnostic?: (message: string) => void): void {
  try { callback(); }
  catch (error) {
    try { diagnostic?.(String(error)); } catch {}
  }
}
