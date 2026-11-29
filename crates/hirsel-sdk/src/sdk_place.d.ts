import type {Client, Options} from './client/live.js';
import type {bind} from './entries.js';

/** Decode auth.Challenge.challenge before passing it to navigator.credentials. */
export function passkeyChallenge(text: string): Uint8Array<ArrayBuffer>;

export interface ScopedToken {
  authorization: string;
  expiresAtMs: number;
}

export interface PlaceOptions {
  settings?: Options['settings'];
  refreshToken?: () => Promise<ScopedToken>;
  onState?: Options['onState'];
  onRecovered?: Options['onRecovered'];
  onCallTiming?: Options['onCallTiming'];
  onPublication?: Options['onPublication'];
}

export function openPlace(path: string | URL, options?: PlaceOptions): Promise<
  Pick<ReturnType<typeof bind>, 'call' | 'subscribe' | 'subscribeDecoded'> & {
    http: PlaceHttp;
    observe: Client['observe'];
    whenReady: Client['whenReady'];
    close(): Promise<void>;
  }
>;
