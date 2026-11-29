import type {Client, Options} from '../client/live.js';
import type {bind} from './entries.js';

/** Decode auth.Challenge.challenge before passing it to navigator.credentials. */
export function passkeyChallenge(text: string): Uint8Array<ArrayBuffer>;

export interface ScopedToken {
  authorization: string;
  expiresAtMs: number;
}

interface PlaceHooks {
  settings?: Options['settings'];
  onState?: Options['onState'];
  onRecovered?: Options['onRecovered'];
  onCallTiming?: Options['onCallTiming'];
  onPublication?: Options['onPublication'];
}

export type PlaceOptions = PlaceHooks & (
  | {profile?: 'production'; refreshToken: () => Promise<ScopedToken>}
  | {profile: 'dev'} & (
      | {credential?: Options['credential']; refreshToken?: never}
      | {refreshToken: () => Promise<ScopedToken>; credential?: never}
    )
);

export function openPlace(path: string | URL, options: PlaceOptions): Promise<
  ReturnType<typeof bind> & {
    http: PlaceHttp;
    observe: Client['observe'];
    whenReady: Client['whenReady'];
    close(): Promise<void>;
  }
>;
