import type {Client, Options} from '../client/live.js';
import type {bind} from './entries.js';

/** Decode auth.Challenge.challenge before passing it to navigator.credentials. */
export function passkeyChallenge(text: string): Uint8Array<ArrayBuffer>;

export type PlaceOptions = Partial<Omit<Options, 'credential'>> & (
  | {profile?: 'production'; credential: NonNullable<Options['credential']> | 'anonymous'}
  | {profile: 'dev'; credential?: Options['credential']}
);

export function openPlace(path: string | URL, options: PlaceOptions): Promise<
  ReturnType<typeof bind> & {
    http: PlaceHttp;
    readonly lastCloseCode: Client['lastCloseCode'];
    readonly discardedStorage: Client['discardedStorage'];
    observe: Client['observe'];
    observeState: Client['observeState'];
    whenOpen: Client['whenOpen'];
    whenReady: Client['whenReady'];
    pending: Client['pending'];
    acknowledge: Client['acknowledge'];
    close(): Promise<void>;
  }
>;
